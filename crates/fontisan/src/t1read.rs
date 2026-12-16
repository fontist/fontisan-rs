//! Type 1 (PFB/PFA) source reader: the Ruby `Fontisan::Type1` pipeline's
//! parse side, byte-faithful to `Type1Font` (including its regex-based
//! dictionary extraction, its charstring cipher and its CharString parser
//! quirks).
//!
//! The reader feeds the native Type 1 conversions and scan rows. `read` /
//! `audit` still reproduce the Ruby facade's measured `NoMethodError`
//! surfaces through the sentinel in `t1.rs`.

use crate::sfnt::{Error, ErrorClass};
use crate::type1_data::{AGL_NAME_TO_UNICODE, STANDARD_ENCODING};
use regex::bytes::Regex;

const EEXEC_KEY: u16 = 55_665;
const CHARSTRING_KEY: u16 = 4_330;
const CIPHER_MULT: u32 = 52_845;
const CIPHER_ADD: u32 = 22_719;
const CIPHER_MASK: u32 = 0xFFFF;
const PFB_ASCII: u16 = 0x8001;
const PFB_BINARY: u16 = 0x8002;
const PFB_EOF: u16 = 0x8003;
const EEXEC_MARKER: &[u8] = b"currentfile eexec";
const ZERO_MARKER: &[u8] = &[b'0'; 512];

fn facade(msg: impl Into<String>) -> Error {
    Error::new(ErrorClass::Facade, msg.into())
}

fn rx(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid type1 regex")
}

/// Ruby's `String#strip` on a binary string: whitespace and NUL at both ends.
fn rb_strip(mut b: &[u8]) -> &[u8] {
    fn strip_byte(c: u8) -> bool {
        matches!(c, 0 | b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
    }
    while b.first().is_some_and(|&c| strip_byte(c)) {
        b = &b[1..];
    }
    while b.last().is_some_and(|&c| strip_byte(c)) {
        b = &b[..b.len() - 1];
    }
    b
}

fn rb_lstrip(mut b: &[u8]) -> &[u8] {
    while b
        .first()
        .is_some_and(|&c| matches!(c, 0 | b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
    {
        b = &b[1..];
    }
    b
}

fn is_regex_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

fn remove_ws(b: &[u8]) -> Vec<u8> {
    b.iter().copied().filter(|&c| !is_regex_space(c)).collect()
}

fn hex_unpack(b: &[u8]) -> Vec<u8> {
    fn nibble(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => 0,
        }
    }
    let mut out = Vec::with_capacity(b.len().div_ceil(2));
    let mut i = 0;
    while i < b.len() {
        let hi = nibble(b[i]);
        let lo = if i + 1 < b.len() { nibble(b[i + 1]) } else { 0 };
        out.push((hi << 4) | (lo & 0x0F));
        i += 2;
    }
    out
}

fn hex_encode(b: &[u8]) -> Vec<u8> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(b.len() * 2);
    for &x in b {
        out.push(HEX[(x >> 4) as usize]);
        out.push(HEX[(x & 0x0F) as usize]);
    }
    out
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn contains_sub(hay: &[u8], needle: &[u8]) -> bool {
    find_sub(hay, needle).is_some()
}

/// Ruby's `String#to_i` (base 10): leading whitespace, optional sign, digits
/// (underscores between digits are accepted by Ruby).
pub(crate) fn ruby_to_i(b: &[u8]) -> i64 {
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let neg = if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
        let n = b[i] == b'-';
        i += 1;
        n
    } else {
        false
    };
    let mut v: i64 = 0;
    let mut prev_digit = false;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_digit() {
            v = v.saturating_mul(10).saturating_add(i64::from(c - b'0'));
            prev_digit = true;
            i += 1;
        } else if c == b'_' && prev_digit {
            prev_digit = false;
            i += 1;
        } else {
            break;
        }
    }
    if neg { -v } else { v }
}

/// Ruby's `String#to_f`: the longest leading numeric prefix, else 0.0.
fn ruby_to_f(b: &[u8]) -> f64 {
    let s = String::from_utf8_lossy(b);
    let t = s.trim_start();
    let bytes = t.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut digits = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits = true;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits = true;
        }
    }
    if digits && i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let save = i;
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            i = save;
        }
    }
    if !digits {
        return 0.0;
    }
    t[..i].parse::<f64>().unwrap_or(0.0)
}

fn to_i_vec(b: &[u8]) -> Vec<i64> {
    let s = String::from_utf8_lossy(b);
    s.split(|c: char| c.is_ascii_whitespace() || matches!(c, '\x0b' | '\x0c'))
        .filter(|part| !part.is_empty())
        .map(|part| ruby_to_i(part.as_bytes()))
        .collect()
}

fn decrypt(data: &[u8], key: u16) -> Vec<u8> {
    let mut r = u32::from(key);
    let mut out = Vec::with_capacity(data.len());
    for &cipher in data {
        let plain = (u32::from(cipher) ^ ((r >> 8) & 0xFF)) & 0xFF;
        out.push(plain as u8);
        r = ((u32::from(cipher) + r) * CIPHER_MULT + CIPHER_ADD) & CIPHER_MASK;
    }
    out
}

/// `Decryptor.charstring_decrypt`: decrypt then skip `len_iv` bytes.
pub(crate) fn charstring_decrypt(data: &[u8], len_iv: i64) -> Vec<u8> {
    if data.is_empty() {
        return Vec::new();
    }
    let decrypted = decrypt(data, CHARSTRING_KEY);
    if len_iv > 0 {
        if len_iv >= decrypted.len() as i64 {
            return Vec::new();
        }
        decrypted[len_iv as usize..].to_vec()
    } else {
        decrypted
    }
}

// ---- containers -----------------------------------------------------------

#[derive(Debug)]
pub(crate) struct PfbParts {
    pub ascii: Vec<u8>,
    pub binary: Vec<u8>,
}

/// `Type1::PFBParser#parse`: walk the segments, collecting ASCII and binary
/// chunks, with the parser's own error texts.
pub(crate) fn parse_pfb_parts(data: &[u8]) -> Result<PfbParts, Error> {
    if data.is_empty() {
        return Err(Error::new(ErrorClass::Argument, "Data cannot be empty"));
    }
    let mut ascii = Vec::new();
    let mut binary = Vec::new();
    let mut offset = 0usize;
    let mut chunk_index = 0usize;
    while offset < data.len() {
        if offset + 2 > data.len() {
            return Err(facade(format!(
                "Invalid PFB: incomplete chunk header at offset {offset}"
            )));
        }
        let marker = u16::from_be_bytes([data[offset], data[offset + 1]]);
        offset += 2;
        match marker {
            PFB_ASCII | PFB_BINARY => {
                let kind = if marker == PFB_ASCII {
                    "ASCII"
                } else {
                    "binary"
                };
                if offset + 4 > data.len() {
                    return Err(facade(format!(
                        "Invalid PFB: incomplete length for {kind} chunk {chunk_index}"
                    )));
                }
                let len = u32::from_le_bytes([
                    data[offset],
                    data[offset + 1],
                    data[offset + 2],
                    data[offset + 3],
                ]) as usize;
                offset += 4;
                if offset + len > data.len() {
                    return Err(facade(format!(
                        "Invalid PFB: {kind} chunk {chunk_index} length {len} exceeds remaining data"
                    )));
                }
                let chunk = &data[offset..offset + len];
                if marker == PFB_ASCII {
                    ascii.extend_from_slice(chunk);
                } else {
                    binary.extend_from_slice(chunk);
                }
                offset += len;
                chunk_index += 1;
            }
            PFB_EOF => break,
            _ => {
                return Err(facade(format!(
                    "Invalid PFB: unknown chunk marker 0x{:X} at offset {}",
                    marker,
                    offset - 2
                )));
            }
        }
    }
    Ok(PfbParts { ascii, binary })
}

#[derive(Debug)]
pub(crate) struct PfaParts {
    pub clear_text: Vec<u8>,
    pub encrypted_hex: Vec<u8>,
}

fn normalize_line_endings(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i] == b'\r' {
            out.push(b'\n');
            if i + 1 < data.len() && data[i + 1] == b'\n' {
                i += 1;
            }
        } else {
            out.push(data[i]);
        }
        i += 1;
    }
    out
}

fn skip_whitespace(b: &[u8], mut offset: usize) -> usize {
    while offset < b.len() && is_regex_space(b[offset]) {
        offset += 1;
    }
    offset
}

/// `Type1::PFAParser#parse`.
pub(crate) fn parse_pfa_parts(data: &[u8]) -> Result<PfaParts, Error> {
    if data.is_empty() {
        return Err(Error::new(ErrorClass::Argument, "Data cannot be empty"));
    }
    let data = normalize_line_endings(data);
    let Some(idx) = find_sub(&data, EEXEC_MARKER) else {
        return Ok(PfaParts {
            clear_text: data,
            encrypted_hex: Vec::new(),
        });
    };
    let clear_text = data[..idx + EEXEC_MARKER.len()].to_vec();
    let after = &data[idx + EEXEC_MARKER.len()..];
    let encrypted_start = skip_whitespace(after, 0);
    let encrypted_data = &after[encrypted_start..];
    let encrypted_hex = match find_sub(encrypted_data, ZERO_MARKER) {
        Some(zero) => rb_strip(&encrypted_data[..zero]).to_vec(),
        None => {
            // .t1 format: binary encrypted data without the zero marker.
            let binary = rb_lstrip(encrypted_data);
            hex_encode(binary)
        }
    };
    Ok(PfaParts {
        clear_text,
        encrypted_hex,
    })
}

fn pfb_file(data: &[u8]) -> bool {
    if data.len() < 2 {
        return false;
    }
    matches!(
        u16::from_be_bytes([data[0], data[1]]),
        PFB_ASCII | PFB_BINARY
    )
}

fn pfa_file(data: &[u8]) -> bool {
    if data.len() < 15 {
        return false;
    }
    contains_sub(data, b"%!PS-AdobeFont-1.0") || contains_sub(data, b"%!PS-Adobe-3.0 Resource-Font")
}

// ---- dictionaries ---------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(crate) struct FontDict {
    pub font_name: Option<String>,
    pub full_name: Option<String>,
    pub family_name: Option<String>,
    pub version: Option<String>,
    pub copyright: Option<String>,
    pub notice: Option<String>,
    pub weight: Option<String>,
    pub is_fixed_pitch: Option<bool>,
    pub underline_position: Option<i64>,
    pub underline_thickness: Option<i64>,
    pub italic_angle: Option<i64>,
    pub font_bbox: [i64; 4],
    pub font_matrix: Vec<f64>,
    pub paint_type: i64,
    pub font_type: i64,
}

fn capture_string(re: &Regex, data: &[u8]) -> Option<String> {
    re.captures(data)
        .and_then(|c| c.get(1))
        .map(|m| String::from_utf8_lossy(m.as_bytes()).into_owned())
}

fn capture_int(re: &Regex, data: &[u8]) -> Option<i64> {
    re.captures(data)
        .and_then(|c| c.get(1))
        .map(|m| ruby_to_i(m.as_bytes()))
}

fn parse_font_dictionary(data: &[u8]) -> FontDict {
    let mut d = FontDict {
        font_bbox: [0, 0, 0, 0],
        font_matrix: vec![0.001, 0.0, 0.0, 0.001, 0.0, 0.0],
        paint_type: 0,
        font_type: 1,
        ..FontDict::default()
    };
    d.font_name = capture_string(&rx(r"(?s-u)/FontName\s+/([A-Za-z0-9_-]{1,64})\s+def"), data);
    d.full_name = capture_string(
        &rx(r"(?s-u)/FullName\s+\(([^)]{1,128}?)\)\s+(?:readonly\s+)?def"),
        data,
    );
    d.family_name = capture_string(
        &rx(r"(?s-u)/FamilyName\s+\(([^)]{1,128}?)\)\s+(?:readonly\s+)?def"),
        data,
    );
    d.version = capture_string(
        &rx(r"(?s-u)/version\s+\(([^)]{1,128}?)\)\s+(?:readonly\s+)?def"),
        data,
    );
    d.copyright = capture_string(
        &rx(r"(?s-u)/Copyright\s+\(([^)]{1,128}?)\)\s+(?:readonly\s+)?def"),
        data,
    );
    d.notice = capture_string(
        &rx(r"(?s-u)/Notice\s+\(([^)]{1,128}?)\)\s+(?:readonly\s+)?def"),
        data,
    );
    d.weight = capture_string(
        &rx(r"(?s-u)/Weight\s+\(([^)]{1,128}?)\)\s+(?:readonly\s+)?def"),
        data,
    );
    d.is_fixed_pitch = rx(r"(?s-u)/isFixedPitch\s+(true|false)\s+def")
        .captures(data)
        .and_then(|c| c.get(1))
        .map(|m| m.as_bytes() == b"true");
    d.underline_position = capture_int(&rx(r"(?s-u)/UnderlinePosition\s+(-?\d+)\s+def"), data);
    d.underline_thickness = capture_int(&rx(r"(?s-u)/UnderlineThickness\s+(-?\d+)\s+def"), data);
    d.italic_angle = capture_int(&rx(r"(?s-u)/ItalicAngle\s+(-?\d+)\s+def"), data);

    let braces = rx(r"(?s-u)/FontBBox\s*\{([^\}]{1,100}?)\}\s+(?:readonly\s+)?def");
    let brackets = rx(r"(?s-u)/FontBBox\s*\[([^\]]{1,100}?)\]\s+(?:readonly\s+)?def");
    if let Some(c) = braces.captures(data).and_then(|c| c.get(1)) {
        let v = to_i_vec(c.as_bytes());
        if v.len() >= 4 {
            d.font_bbox = [v[0], v[1], v[2], v[3]];
        }
    } else if let Some(c) = brackets.captures(data).and_then(|c| c.get(1)) {
        let v = to_i_vec(c.as_bytes());
        if v.len() >= 4 {
            d.font_bbox = [v[0], v[1], v[2], v[3]];
        }
    }
    if let Some(c) = rx(r"(?s-u)/FontMatrix\s*\[([^\]]{1,100}?)\]\s+(?:readonly\s+)?def")
        .captures(data)
        .and_then(|c| c.get(1))
    {
        // Ruby's FontMatrix parse maps to_f over the raw tokens.
        let s = String::from_utf8_lossy(c.as_bytes());
        d.font_matrix = s
            .split(|ch: char| ch.is_ascii_whitespace())
            .filter(|t| !t.is_empty())
            .map(|t| ruby_to_f(t.as_bytes()))
            .collect();
    }
    if let Some(v) = capture_int(&rx(r"(?s-u)/PaintType\s+(\d+)\s+def"), data) {
        d.paint_type = v;
    }
    if let Some(v) = capture_int(&rx(r"(?s-u)/FontType\s+(\d+)\s+def"), data) {
        d.font_type = v;
    }
    d
}

#[derive(Clone, Debug)]
pub(crate) struct PrivateDict {
    pub blue_values: Vec<i64>,
    pub other_blues: Vec<i64>,
    pub family_blues: Vec<i64>,
    pub family_other_blues: Vec<i64>,
    pub blue_scale: f64,
    pub blue_shift: i64,
    pub blue_fuzz: i64,
    pub std_hw: Vec<f64>,
    pub std_vw: Vec<f64>,
    pub stem_snap_h: Vec<f64>,
    pub stem_snap_v: Vec<f64>,
    pub force_bold: bool,
    pub len_iv: i64,
}

impl Default for PrivateDict {
    fn default() -> Self {
        Self {
            blue_values: Vec::new(),
            other_blues: Vec::new(),
            family_blues: Vec::new(),
            family_other_blues: Vec::new(),
            blue_scale: 0.039625,
            blue_shift: 7,
            blue_fuzz: 1,
            std_hw: Vec::new(),
            std_vw: Vec::new(),
            stem_snap_h: Vec::new(),
            stem_snap_v: Vec::new(),
            force_bold: false,
            len_iv: 4,
        }
    }
}

fn parse_private_dict(data: &[u8]) -> PrivateDict {
    let mut p = PrivateDict::default();
    let whole = rx(r"(?s-u)/Private\s+\d+\s+dict\s+def\b(.*)end");
    let Some(cap) = whole.captures(data) else {
        return p;
    };
    let text = cap.get(1).map(|m| m.as_bytes()).unwrap_or(&[]);
    if let Some(c) = rx(r"(?s-u)/BlueValues\s*\[([^\]]+)\]\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.blue_values = to_i_vec(c.as_bytes());
    }
    if let Some(c) = rx(r"(?s-u)/OtherBlues\s*\[([^\]]+)\]\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.other_blues = to_i_vec(c.as_bytes());
    }
    if let Some(c) = rx(r"(?s-u)/FamilyBlues\s*\[([^\]]+)\]\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.family_blues = to_i_vec(c.as_bytes());
    }
    if let Some(c) = rx(r"(?s-u)/FamilyOtherBlues\s*\[([^\]]+)\]\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.family_other_blues = to_i_vec(c.as_bytes());
    }
    if let Some(c) = rx(r"(?s-u)/BlueScale\s+([0-9.-]+)\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.blue_scale = ruby_to_f(c.as_bytes());
    }
    if let Some(v) = capture_int(&rx(r"(?s-u)/BlueShift\s+(\d+)\s+def"), text) {
        p.blue_shift = v;
    }
    if let Some(v) = capture_int(&rx(r"(?s-u)/BlueFuzz\s+(\d+)\s+def"), text) {
        p.blue_fuzz = v;
    }
    if let Some(c) = rx(r"(?s-u)/StdHW\s*\[([^\]]+)\]\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.std_hw = to_i_vec(c.as_bytes())
            .into_iter()
            .map(|v| v as f64)
            .collect();
    }
    if let Some(c) = rx(r"(?s-u)/StdVW\s*\[([^\]]+)\]\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.std_vw = to_i_vec(c.as_bytes())
            .into_iter()
            .map(|v| v as f64)
            .collect();
    }
    if let Some(c) = rx(r"(?s-u)/StemSnapH\s*\[([^\]]+)\]\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.stem_snap_h = to_i_vec(c.as_bytes())
            .into_iter()
            .map(|v| v as f64)
            .collect();
    }
    if let Some(c) = rx(r"(?s-u)/StemSnapV\s*\[([^\]]+)\]\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.stem_snap_v = to_i_vec(c.as_bytes())
            .into_iter()
            .map(|v| v as f64)
            .collect();
    }
    if let Some(m) = rx(r"(?s-u)/ForceBold\s+(true|false)\s+def")
        .captures(text)
        .and_then(|c| c.get(1))
    {
        p.force_bold = m.as_bytes() == b"true";
    }
    if let Some(v) = capture_int(&rx(r"(?s-u)/lenIV\s+(\d+)\s+def"), text) {
        p.len_iv = v;
    }
    p
}

fn parse_charstrings(data: &[u8], private: &PrivateDict) -> Vec<(String, Vec<u8>)> {
    let start_re = rx(r"(?s-u)/CharStrings\s+\d+(?:\s+dup)?\s+dict\s+(?:dup\s+)?begin");
    let Some(prefix) = start_re.find(data) else {
        return Vec::new();
    };
    let start = prefix.end();
    let limit = data.len().min(start.saturating_add(100_003));
    let Some(rel) = find_sub(&data[start..limit], b"end") else {
        return Vec::new();
    };
    if rel > 100_000 {
        return Vec::new();
    }
    let inner = &data[start..start + rel];
    let entry = rx(r"(?s-u)/([^\s]+)\s+(\d+)\s+-\|(.*?)\|-");
    let mut raw: Vec<(String, Vec<u8>)> = Vec::new();
    for c in entry.captures_iter(inner) {
        let name = String::from_utf8_lossy(c.get(1).map(|m| m.as_bytes()).unwrap_or_default())
            .into_owned();
        let enc = rb_strip(c.get(3).map(|m| m.as_bytes()).unwrap_or_default()).to_vec();
        if let Some(pos) = raw.iter().position(|(n, _)| *n == name) {
            raw[pos].1 = enc;
        } else {
            raw.push((name, enc));
        }
    }
    raw.into_iter()
        .map(|(name, enc)| {
            let binary = if enc.iter().all(|&b| b < 0x80) {
                hex_unpack(&remove_ws(&enc))
            } else {
                enc
            };
            (name, charstring_decrypt(&binary, private.len_iv))
        })
        .collect()
}

// ---- Type 1 font ----------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct Type1Font {
    pub font: FontDict,
    pub private: PrivateDict,
    pub charstrings: Vec<(String, Vec<u8>)>,
}

impl Type1Font {
    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        let (clear_text, encrypted) = if pfb_file(data) {
            let parts = parse_pfb_parts(data)?;
            (parts.ascii, parts.binary)
        } else if pfa_file(data) {
            let parts = parse_pfa_parts(data)?;
            let binary = if parts.encrypted_hex.is_empty() {
                Vec::new()
            } else {
                hex_unpack(&remove_ws(&parts.encrypted_hex))
            };
            (parts.clear_text, binary)
        } else {
            return Err(facade(
                "Cannot detect Type 1 format: not a valid PFB or PFA file",
            ));
        };
        let mut decrypted = clear_text;
        if !encrypted.is_empty() {
            decrypted.extend_from_slice(&decrypt(&encrypted, EEXEC_KEY));
        }
        let font = parse_font_dictionary(&decrypted);
        let private = parse_private_dict(&decrypted);
        let charstrings = parse_charstrings(&decrypted, &private);
        Ok(Self {
            font,
            private,
            charstrings,
        })
    }

    pub(crate) fn glyph_names(&self) -> Vec<String> {
        self.charstrings.iter().map(|(n, _)| n.clone()).collect()
    }

    pub(crate) fn glyph(&self, name: &str) -> Option<&[u8]> {
        self.charstrings
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d.as_slice())
    }
}

/// `CharStrings#encoding`: the standard encoding map (code -> glyph name).
pub(crate) fn standard_encoding_name(code: i64) -> Option<&'static str> {
    if !(0..=255).contains(&code) {
        return None;
    }
    STANDARD_ENCODING
        .iter()
        .find(|(c, _)| i64::from(*c) == code)
        .map(|(_, name)| *name)
}

/// `AGL.unicode_for_glyph_name`: name -> codepoint, with the uni/u parser.
pub(crate) fn agl_unicode_for_name(name: &str) -> Option<u64> {
    if let Some((_, cp)) = AGL_NAME_TO_UNICODE.iter().find(|(n, _)| *n == name) {
        return Some(u64::from(*cp));
    }
    parse_uni_name(name)
}

fn parse_uni_name(name: &str) -> Option<u64> {
    let b = name.as_bytes();
    if b.len() == 7 && b.starts_with(b"uni") && b[3..].iter().all(u8::is_ascii_hexdigit) {
        return u64::from_str_radix(&name[3..], 16).ok();
    }
    if b.len() > 1 && b[0] == b'u' && b[1..].iter().all(u8::is_ascii_hexdigit) {
        return match u64::from_str_radix(&name[1..], 16) {
            Ok(v) => Some(v),
            Err(_) => Some(u64::MAX),
        };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pfb_walk_matches_ruby_messages() {
        let e = parse_pfb_parts(&[0x80, 0x01, 0xE6, 0x02, 0x00, 0x00]).unwrap_err();
        assert_eq!(
            e.message,
            "Invalid PFB: ASCII chunk 0 length 742 exceeds remaining data"
        );
        let e = parse_pfb_parts(&[0x80, 0x01, 0xE6]).unwrap_err();
        assert_eq!(
            e.message,
            "Invalid PFB: incomplete length for ASCII chunk 0"
        );
        let e = parse_pfb_parts(&[0x80, 0x01, 0x00, 0x00, 0x00, 0x00, 0x12]).unwrap_err();
        assert_eq!(
            e.message,
            "Invalid PFB: incomplete chunk header at offset 6"
        );
        let e = parse_pfb_parts(&[0x12, 0x34]).unwrap_err();
        assert_eq!(
            e.message,
            "Invalid PFB: unknown chunk marker 0x1234 at offset 0"
        );
        let e = parse_pfb_parts(&[0x80, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]).unwrap_err();
        assert_eq!(
            e.message,
            "Invalid PFB: incomplete chunk header at offset 6"
        );
    }

    #[test]
    fn hex_pack_matches_ruby() {
        assert_eq!(hex_unpack(b"4142"), b"AB");
        assert_eq!(hex_unpack(b"4"), b"@");
        assert_eq!(hex_unpack(b"4g"), b"@");
        assert_eq!(hex_unpack(b"414"), b"A@");
    }

    #[test]
    fn pfa_cleartext_and_hex_eexec_round_trip() {
        let mut pfa = b"%!PS-AdobeFont-1.0: Demo 1.0\r\ncurrentfile eexec\r\n 4142 43\r\n".to_vec();
        pfa.extend_from_slice(&[b'0'; 512]);
        pfa.extend_from_slice(b"\r\ncleartomark\r\n");
        let parts = parse_pfa_parts(&pfa).unwrap();
        assert_eq!(
            parts.clear_text,
            b"%!PS-AdobeFont-1.0: Demo 1.0\ncurrentfile eexec"
        );
        assert_eq!(parts.encrypted_hex, b"4142 43");
        assert_eq!(hex_unpack(&remove_ws(&parts.encrypted_hex)), b"ABC");
    }
}
