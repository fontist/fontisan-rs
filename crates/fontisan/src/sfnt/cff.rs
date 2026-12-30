//! CFF (version 1) DICT model as the Ruby `Fontisan::Tables::Cff` parser reads
//! it: Header, Name/Top DICT/String/Global Subr INDEXes and the Top DICTs,
//! with `private_dict(index)` returning the Private DICT the Top DICT's
//! operator 18 names.
//!
//! Error messages are Ruby's (`Failed to parse CFF table: <message>`); the
//! Private DICT lookup rescues every failure to `None`, like the reference
//! check.
use super::error::{Error, ErrorClass};
use super::font::Font;

/// A DICT operand: integer or real.
#[derive(Clone, Copy, Debug)]
pub enum CffNumber {
    Int(i64),
    Real(f64),
}

impl CffNumber {
    pub fn is_zero(self) -> bool {
        match self {
            Self::Int(i) => i == 0,
            Self::Real(r) => r == 0.0,
        }
    }
    pub(crate) fn as_f64(self) -> f64 {
        match self {
            Self::Int(i) => i as f64,
            Self::Real(r) => r,
        }
    }
    pub(crate) fn as_i64(self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(i),
            Self::Real(r)
                if r.is_finite()
                    && r.fract() == 0.0
                    && r >= i64::MIN as f64
                    && r < i64::MAX as f64 =>
            {
                Some(r as i64)
            }
            Self::Real(_) => None,
        }
    }
    /// Ruby's `value.to_s` for a DICT operand (used in verifier messages).
    pub(crate) fn ruby_to_s(self) -> String {
        match self {
            Self::Int(i) => i.to_string(),
            Self::Real(r) => ruby_float_to_s(r),
        }
    }
    fn from_f64(v: f64) -> Self {
        if v.is_finite() && v.fract() == 0.0 && v >= i64::MIN as f64 && v < i64::MAX as f64 {
            Self::Int(v as i64)
        } else {
            Self::Real(v)
        }
    }
}

/// One operator's operand stack: a scalar (one operand) or an array
/// (zero or several operands), as Ruby's `Cff::Dict#parse!` stores it.
#[derive(Clone, Debug)]
pub enum CffValue {
    Scalar(CffNumber),
    Array(Vec<CffNumber>),
}

impl CffValue {
    pub fn scalar(&self) -> Option<CffNumber> {
        match self {
            Self::Scalar(n) => Some(*n),
            Self::Array(_) => None,
        }
    }
    pub fn array(&self) -> Option<&[CffNumber]> {
        match self {
            Self::Array(a) => Some(a),
            Self::Scalar(_) => None,
        }
    }
    /// Ruby's `value.inspect` for DICT operands (used in verifier messages).
    pub(crate) fn ruby_inspect(&self) -> String {
        match self {
            Self::Scalar(n) => n.ruby_to_s(),
            Self::Array(a) => format!(
                "[{}]",
                a.iter()
                    .map(|n| n.ruby_to_s())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

pub(crate) fn ruby_float_to_s(r: f64) -> String {
    if r.is_finite() && r.fract() == 0.0 && r.abs() < 1e16 {
        format!("{r:.1}")
    } else {
        r.to_string()
    }
}

/// A parsed DICT: `(operator, value)` pairs in program order.
#[derive(Clone, Debug, Default)]
pub struct CffDict(Vec<(u16, CffValue)>);

impl CffDict {
    /// Hash semantics: the last assignment of an operator wins.
    pub fn get(&self, op: u16) -> Option<&CffValue> {
        self.0.iter().rev().find(|(o, _)| *o == op).map(|(_, v)| v)
    }

    /// The DICT's `(operator, value)` pairs in parse order (duplicates kept).
    pub fn entries(&self) -> &[(u16, CffValue)] {
        &self.0
    }

    /// Ruby Hash insertion order with the last value winning per operator.
    pub fn unique_entries(&self) -> Vec<(u16, CffValue)> {
        let mut out: Vec<(u16, CffValue)> = Vec::new();
        for (op, value) in &self.0 {
            match out.iter_mut().find(|(o, _)| o == op) {
                Some(slot) => slot.1 = value.clone(),
                None => out.push((*op, value.clone())),
            }
        }
        out
    }

    pub(crate) fn from_entries(entries: Vec<(u16, CffValue)>) -> Self {
        Self(entries)
    }

    /// Build a DICT from CFF2 parser `(operator, operands)` pairs, mapping
    /// integral operators back to the CFF1/CFF2 escape encoding (12xx).
    pub(crate) fn from_cff2_ops(ops: Vec<(u32, Vec<f64>)>) -> Self {
        let converted = ops
            .into_iter()
            .filter_map(|(op, operands)| {
                let op = u16::try_from(op).ok()?;
                let numbers: Vec<CffNumber> =
                    operands.into_iter().map(CffNumber::from_f64).collect();
                let value = if numbers.len() == 1 {
                    CffValue::Scalar(numbers[0])
                } else {
                    CffValue::Array(numbers)
                };
                Some((op, value))
            })
            .collect();
        Self(converted)
    }
}

/// A parsed CFF table.
#[derive(Clone, Debug)]
pub struct Cff {
    data: Vec<u8>,
    names: Vec<Vec<u8>>,
    strings: Vec<Vec<u8>>,
    top_dicts: Vec<CffDict>,
    gsubrs: Vec<Vec<u8>>,
    gsubr_raw: Vec<u8>,
}

struct Io<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Io<'a> {
    /// `StringIO#read(n)`; `None` when fewer than n bytes remain.
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n == 0 {
            return Some(&[]);
        }
        let end = self.pos.checked_add(n)?;
        if self.pos >= self.data.len() || end > self.data.len() {
            self.pos = self.data.len().max(self.pos);
            return None;
        }
        let s = &self.data[self.pos..end];
        self.pos = end;
        Some(s)
    }
}

const EOF_INDEX: &str = "Unexpected end of INDEX data";

/// `Cff::Index.new(io, start_offset:)`: returns the item slices.
fn index<'a>(io: &mut Io<'a>, start: usize) -> Result<Vec<&'a [u8]>, String> {
    io.pos = start;
    let count = {
        let b = io.take(2).ok_or(EOF_INDEX)?;
        usize::from(u16::from_be_bytes([b[0], b[1]]))
    };
    if count == 0 {
        return Ok(Vec::new());
    }
    let off_size = usize::from(io.take(1).ok_or(EOF_INDEX)?[0]);
    if !(1..=4).contains(&off_size) {
        return Err(format!("Invalid INDEX offSize: {off_size} (must be 1-4)"));
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for _ in 0..=count {
        let b = io.take(off_size).ok_or(EOF_INDEX)?;
        offsets.push(b.iter().fold(0usize, |s, &x| (s << 8) | usize::from(x)));
    }
    if offsets[0] != 1 {
        return Err(format!(
            "Invalid INDEX: first offset must be 1, got {}",
            offsets[0]
        ));
    }
    if offsets.windows(2).any(|w| w[1] < w[0]) {
        return Err("Invalid INDEX: offsets are not in ascending order".into());
    }
    let data = io.take(offsets[count] - 1).ok_or(EOF_INDEX)?;
    Ok(offsets
        .windows(2)
        .map(|w| &data[w[0] - 1..w[1] - 1])
        .collect())
}

/// `Cff::Dict#parse!` (operand stack cleared after every operator).
fn dict(data: &[u8]) -> Result<CffDict, String> {
    const EOF: &str = "Unexpected end of DICT";
    let mut out = Vec::new();
    let mut stack: Vec<CffNumber> = Vec::new();
    let mut i = 0;
    let byte = |i: &mut usize| -> Result<u8, String> {
        let b = *data.get(*i).ok_or(EOF)?;
        *i += 1;
        Ok(b)
    };
    while i < data.len() {
        let b = data[i];
        i += 1;
        if b <= 21 || b == 12 {
            let op = if b == 12 {
                0x0C00 | u16::from(byte(&mut i)?)
            } else {
                u16::from(b)
            };
            let value = if stack.len() == 1 {
                CffValue::Scalar(stack[0])
            } else {
                CffValue::Array(stack.clone())
            };
            out.push((op, value));
            stack.clear();
            continue;
        }
        let n = match b {
            28 => {
                let hi = byte(&mut i)?;
                let lo = byte(&mut i)?;
                CffNumber::Int(i64::from(i16::from_be_bytes([hi, lo])))
            }
            29 => {
                let mut w = [0u8; 4];
                for x in &mut w {
                    *x = byte(&mut i)?;
                }
                CffNumber::Int(i64::from(i32::from_be_bytes(w)))
            }
            30 => CffNumber::Real(real(data, &mut i)?),
            32..=246 => CffNumber::Int(i64::from(b) - 139),
            247..=250 => {
                CffNumber::Int((i64::from(b) - 247) * 256 + i64::from(byte(&mut i)?) + 108)
            }
            251..=254 => {
                CffNumber::Int(-(i64::from(b) - 251) * 256 - i64::from(byte(&mut i)?) - 108)
            }
            _ => return Err(format!("Invalid DICT operand byte: {b}")),
        };
        stack.push(n);
    }
    Ok(CffDict(out))
}

/// Nibble-coded real, then Ruby's lenient `String#to_f`.
fn real(data: &[u8], i: &mut usize) -> Result<f64, String> {
    let mut s = String::new();
    loop {
        let b = *data.get(*i).ok_or("Unexpected end of DICT")?;
        *i += 1;
        let (hi, lo) = (b >> 4, b & 0x0F);
        for nib in [hi, lo] {
            if nib == 0xF {
                return Ok(to_f(&s));
            }
            match nib {
                0..=9 => s.push(char::from(b'0' + nib)),
                0xa => s.push('.'),
                0xb => s.push('e'),
                0xc => s.push_str("e-"),
                0xe => s.push('-'),
                _ => {}
            }
        }
    }
}

/// `String#to_f`: the longest valid numeric prefix, else 0.0.
fn to_f(s: &str) -> f64 {
    let b = s.as_bytes();
    let mut j = 0;
    if j < b.len() && b[j] == b'-' {
        j += 1;
    }
    let int_start = j;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    if j == int_start {
        return 0.0;
    }
    if j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
        j += 1;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
    }
    if j < b.len() && b[j] == b'e' {
        let mut k = j + 1;
        if k < b.len() && b[k] == b'-' {
            k += 1;
        }
        let ds = k;
        while k < b.len() && b[k].is_ascii_digit() {
            k += 1;
        }
        if k > ds {
            j = k;
        }
    }
    s[..j].parse().unwrap_or(0.0)
}

impl Cff {
    /// `Cff.read(data)` / `Cff#parse!`: the Top DICTs, with the error message
    /// Ruby wraps (`Failed to parse CFF table: <message>`).
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let failed = |m: String| {
            Error::new(
                ErrorClass::CorruptedTable,
                format!("Failed to parse CFF table: {m}"),
            )
        };
        let mut io = Io { data, pos: 0 };
        let h = io
            .take(4)
            .ok_or_else(|| failed("End of file reached".into()))?;
        let (major, minor, hdr_size, off_size) = (h[0], h[1], h[2], h[3]);
        if !([1, 2].contains(&major) && minor == 0 && hdr_size >= 4 && (1..=4).contains(&off_size))
        {
            return Err(failed(format!(
                "Invalid CFF header: version={major}.{minor}, hdr_size={hdr_size}, off_size={off_size}"
            )));
        }
        let mut pos = if hdr_size > 4 {
            usize::from(hdr_size)
        } else {
            4
        };
        // INDEX.new seeks to its start; after parsing, StringIO sits at the end of its data.
        fn next<'a>(io: &mut Io<'a>, pos: &mut usize) -> Result<Vec<&'a [u8]>, String> {
            let items = index(io, *pos)?;
            *pos = io.pos;
            Ok(items)
        }
        let names = next(&mut io, &mut pos).map_err(failed)?;
        if names.is_empty() {
            return Err(failed("CFF table must contain at least one font".into()));
        }
        let tops = next(&mut io, &mut pos).map_err(failed)?;
        if tops.len() != names.len() {
            return Err(failed(format!(
                "Top DICT count ({}) must match Name count ({})",
                tops.len(),
                names.len()
            )));
        }
        let strings = next(&mut io, &mut pos).map_err(failed)?; // String INDEX
        let gsubr_start = pos;
        let gsubrs = next(&mut io, &mut pos).map_err(failed)?; // Global Subr INDEX
        let gsubr_raw = data
            .get(gsubr_start..pos.min(data.len()))
            .unwrap_or(&[])
            .to_vec();
        let top_dicts = tops
            .into_iter()
            .map(|t| dict(t).map_err(failed))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            data: data.to_vec(),
            names: names.into_iter().map(<[u8]>::to_vec).collect(),
            strings: strings.into_iter().map(<[u8]>::to_vec).collect(),
            top_dicts,
            gsubrs: gsubrs.into_iter().map(<[u8]>::to_vec).collect(),
            gsubr_raw,
        })
    }

    /// The Top DICTs in table order.
    pub fn top_dicts(&self) -> &[CffDict] {
        &self.top_dicts
    }

    /// The font names (Name INDEX).
    pub fn names(&self) -> &[Vec<u8>] {
        &self.names
    }

    /// Whether Top DICT `top_index` carries the ROS operator (a CID-keyed
    /// CFF font).
    pub fn is_cid(&self, top_index: usize) -> bool {
        self.top_dicts
            .get(top_index)
            .is_some_and(|top| top.get(0x0C1E).is_some())
    }

    /// The CharStrings INDEX count at +offset+, or None when out of bounds.
    fn index_count(&self, offset: usize) -> Option<usize> {
        let b = self.data.get(offset..offset + 2)?;
        Some(usize::from(u16::from_be_bytes([b[0], b[1]])))
    }

    /// The CFF standard string (SID 0-390) or a String INDEX entry.
    fn string_for_sid(&self, sid: u16) -> Option<String> {
        let sid = usize::from(sid);
        if let Some(name) = crate::sfnt::standard_strings::STANDARD.get(sid) {
            return Some((*name).to_string());
        }
        let bytes = self.strings.get(sid - 391)?;
        String::from_utf8(bytes.clone()).ok()
    }

    /// The glyph names from the Charset of Top DICT `top_index`, one entry per
    /// glyph (None where the charset has no name for the glyph), following
    /// skrifa's `GlyphNames` selection: None when the charset or charstrings
    /// operators are missing, the font is CID-keyed, or the charset is
    /// malformed.
    pub fn charset_glyph_names(&self, top_index: usize) -> Option<Vec<Option<String>>> {
        let top = self.top_dicts.get(top_index)?;
        if top.get(0x0C1E).is_some() {
            return None;
        }
        let int_value = |op: u16| match top.get(op) {
            Some(CffValue::Scalar(CffNumber::Int(i))) if *i >= 0 => Some(*i as usize),
            _ => None,
        };
        let charset_offset = int_value(15)?;
        let charstrings_offset = int_value(17)?;
        let num_glyphs = self.index_count(charstrings_offset)?;
        let sids = self.charset_sids(charset_offset, num_glyphs)?;
        Some(
            sids.into_iter()
                .map(|sid| sid.and_then(|sid| self.string_for_sid(sid)))
                .collect(),
        )
    }

    fn charset_sids(&self, offset: usize, num_glyphs: usize) -> Option<Vec<Option<u16>>> {
        let mut sids: Vec<Option<u16>> = vec![None; num_glyphs];
        if num_glyphs == 0 {
            return Some(sids);
        }
        if offset <= 2 {
            let predefined: &[u16] = match offset {
                0 => {
                    return {
                        for (gid, slot) in sids.iter_mut().enumerate().take(229) {
                            *slot = Some(gid as u16);
                        }
                        Some(sids)
                    };
                }
                1 => &EXPERT_CHARSET,
                _ => &EXPERT_SUBSET_CHARSET,
            };
            for (gid, slot) in sids.iter_mut().enumerate() {
                *slot = predefined.get(gid).copied();
            }
            return Some(sids);
        }
        let d = self.data.get(offset..)?;
        let format = *d.first()?;
        sids[0] = Some(0);
        let mut gid = 1usize;
        match format {
            0 => {
                while gid < num_glyphs {
                    let at = 1 + (gid - 1) * 2;
                    let b = d.get(at..at + 2);
                    if let Some(b) = b {
                        sids[gid] = Some(u16::from_be_bytes([b[0], b[1]]));
                    }
                    gid += 1;
                }
            }
            1 => {
                let mut pos = 1usize;
                while gid < num_glyphs {
                    let Some(b) = d.get(pos..pos + 3) else {
                        break;
                    };
                    let first = u16::from_be_bytes([b[0], b[1]]);
                    let n_left = usize::from(b[2]);
                    pos += 3;
                    for i in 0..=n_left {
                        if gid >= num_glyphs {
                            break;
                        }
                        sids[gid] = Some(first.wrapping_add(i as u16));
                        gid += 1;
                    }
                }
            }
            2 => {
                let mut pos = 1usize;
                while gid < num_glyphs {
                    let Some(b) = d.get(pos..pos + 5) else {
                        break;
                    };
                    let first = u16::from_be_bytes([b[0], b[1]]);
                    let n_left = usize::from(u16::from_be_bytes([b[2], b[3]]));
                    pos += 5;
                    for i in 0..=n_left {
                        if gid >= num_glyphs {
                            break;
                        }
                        sids[gid] = Some(first.wrapping_add(i as u16));
                        gid += 1;
                    }
                }
            }
            _ => return None,
        }
        Some(sids)
    }

    /// The CharStrings INDEX count (number of glyphs) for Top DICT
    /// `top_index` (operator 17); `None` when the offset is missing or out of
    /// bounds.
    pub fn num_glyphs(&self, top_index: usize) -> Option<usize> {
        let top = self.top_dicts.get(top_index)?;
        let offset = match top.get(17)? {
            CffValue::Scalar(CffNumber::Int(i)) => *i,
            CffValue::Scalar(CffNumber::Real(r)) => *r as i64,
            _ => return None,
        };
        if offset < 0 {
            return None;
        }
        let at = usize::try_from(offset).ok()?;
        let b = self.data.get(at..at + 2)?;
        Some(usize::from(u16::from_be_bytes([b[0], b[1]])))
    }

    /// `Cff#private_dict(index)`; any failure (all rescued by the reference
    /// check) is `None`.
    pub fn private_dict(&self, top_index: usize) -> Option<CffDict> {
        let top = self.top_dicts.get(top_index)?;
        let (size, offset) = match top.get(18)? {
            CffValue::Scalar(_) => return None, // offset.negative? on nil raises
            CffValue::Array(a) => (*a.first()?, *a.get(1)?),
        };
        if size.as_f64() <= 0.0 || offset.as_f64() < 0.0 {
            return None;
        }
        let (offset, size) = (offset.as_f64() as usize, size.as_f64() as usize);
        if offset > self.data.len() {
            return None;
        }
        dict(&self.data[offset..offset.saturating_add(size).min(self.data.len())]).ok()
    }

    /// The raw CFF table bytes.
    pub fn raw_data(&self) -> &[u8] {
        &self.data
    }

    /// The Global Subr INDEX items.
    pub fn global_subr_index(&self) -> &[Vec<u8>] {
        &self.gsubrs
    }

    /// The raw Global Subr INDEX bytes (for preservation).
    pub fn global_subr_index_bytes(&self) -> &[u8] {
        &self.gsubr_raw
    }

    /// The CharStrings INDEX of Top DICT `top_index`, or `None` when the Top
    /// DICT has no CharStrings operator. Parse failures are
    /// `CorruptedTableError` with Ruby's `Failed to parse CharStrings INDEX`
    /// prefix.
    pub fn charstrings_index(&self, top_index: usize) -> Result<Option<Vec<&[u8]>>, Error> {
        let Some(top) = self.top_dicts.get(top_index) else {
            return Ok(None);
        };
        let Some(offset) = top.get(17) else {
            return Ok(None);
        };
        let offset = match offset {
            CffValue::Scalar(n) => n.as_i64().ok_or_else(|| {
                Error::new(
                    ErrorClass::CorruptedTable,
                    "Failed to parse CharStrings INDEX: no implicit conversion into Integer",
                )
            })?,
            CffValue::Array(_) => {
                return Err(Error::new(
                    ErrorClass::CorruptedTable,
                    "Failed to parse CharStrings INDEX: no implicit conversion of Array into Integer",
                ));
            }
        };
        let start = usize::try_from(offset).map_err(|_| {
            Error::new(
                ErrorClass::CorruptedTable,
                "Failed to parse CharStrings INDEX: negative seek",
            )
        })?;
        let mut io = Io {
            data: &self.data,
            pos: 0,
        };
        let items = index(&mut io, start).map_err(|m| {
            Error::new(
                ErrorClass::CorruptedTable,
                format!("Failed to parse CharStrings INDEX: {m}"),
            )
        })?;
        Ok(Some(items))
    }

    /// The FDArray (Font DICTs) of Top DICT `top_index`; empty when the font
    /// has no FDArray operator.
    pub fn font_dicts(&self, top_index: usize) -> Result<Vec<CffDict>, Error> {
        let Some(top) = self.top_dicts.get(top_index) else {
            return Ok(Vec::new());
        };
        let Some(offset) = top.get(0x0C24) else {
            return Ok(Vec::new());
        };
        let offset = offset.scalar().and_then(CffNumber::as_i64).ok_or_else(|| {
            Error::new(
                ErrorClass::CorruptedTable,
                "Failed to parse FDArray: no implicit conversion into Integer",
            )
        })?;
        let start = usize::try_from(offset).map_err(|_| {
            Error::new(
                ErrorClass::CorruptedTable,
                "Failed to parse FDArray: negative seek",
            )
        })?;
        let mut io = Io {
            data: &self.data,
            pos: 0,
        };
        let items = index(&mut io, start).map_err(|m| {
            Error::new(
                ErrorClass::CorruptedTable,
                format!("Failed to parse FDArray: {m}"),
            )
        })?;
        items
            .into_iter()
            .map(|bytes| {
                dict(bytes).map_err(|m| {
                    Error::new(
                        ErrorClass::CorruptedTable,
                        format!("Failed to parse FDArray: {m}"),
                    )
                })
            })
            .collect()
    }

    /// The FDSelect assignment per glyph, or `None` when the Top DICT has no
    /// FDSelect operator.
    pub fn fd_select(&self, top_index: usize) -> Result<Option<Vec<u16>>, Error> {
        let Some(top) = self.top_dicts.get(top_index) else {
            return Ok(None);
        };
        let Some(offset) = top.get(0x0C25) else {
            return Ok(None);
        };
        let offset = offset.scalar().and_then(CffNumber::as_i64).ok_or_else(|| {
            Error::new(
                ErrorClass::CorruptedTable,
                "Failed to parse FDSelect: no implicit conversion into Integer",
            )
        })?;
        let start = usize::try_from(offset).map_err(|_| {
            Error::new(
                ErrorClass::CorruptedTable,
                "Failed to parse FDSelect: negative seek",
            )
        })?;
        let count = match self.charstrings_index(top_index) {
            Ok(Some(items)) => items.len(),
            Ok(None) => 0,
            Err(e) => {
                return Err(Error::new(
                    ErrorClass::CorruptedTable,
                    format!("Failed to parse FDSelect: {}", e.message),
                ));
            }
        };
        parse_fd_select(&self.data, start, count).map(Some)
    }

    /// The Private DICT bytes named by a Private operator value (`[size,
    /// offset]`). `None` when the value is not a two-number array, the size is
    /// non-positive, the offset is negative, or the offset runs past the table.
    pub fn private_dict_bytes(&self, info: &CffValue) -> Option<&[u8]> {
        let (size, offset) = private_info(info)?;
        if size <= 0 || offset < 0 {
            return None;
        }
        let start = usize::try_from(offset).ok()?;
        let size = usize::try_from(size).ok()?;
        if start > self.data.len() {
            return None;
        }
        let end = start.saturating_add(size).min(self.data.len());
        Some(&self.data[start..end])
    }

    /// Parse a CFF1 Private DICT's bytes into its raw operator/value pairs.
    pub fn parse_private_dict(data: &[u8]) -> Result<CffPrivateDict, Error> {
        dict(data)
            .map(|ops| CffPrivateDict { ops })
            .map_err(|m| Error::new(ErrorClass::CorruptedTable, m))
    }

    /// Ruby `parse_private_source`: the Private DICT and Local Subr INDEX for
    /// a Private operator value. Returns `Ok(None)` when the value is not a
    /// valid `[size, offset]` pair, and an `Err` for a malformed Private DICT
    /// (or a non-integer `Subrs` value, which raises in Ruby).
    pub fn private_source<'a>(
        &'a self,
        info: Option<&CffValue>,
    ) -> Result<Option<CffPrivateSource<'a>>, Error> {
        let Some(info) = info else {
            return Ok(None);
        };
        let Some((size, offset)) = private_info(info) else {
            return Ok(None);
        };
        if size <= 0 || offset < 0 {
            return Ok(None);
        }
        let Some(start) = usize::try_from(offset).ok() else {
            return Ok(None);
        };
        let Ok(size) = usize::try_from(size) else {
            return Ok(None);
        };
        if start > self.data.len() {
            return Ok(None);
        }
        let end = start.saturating_add(size).min(self.data.len());
        let bytes = &self.data[start..end];
        let private = Cff::parse_private_dict(bytes)?;
        let mut local_subrs = None;
        if let Some(value) = private.get(19) {
            match value.scalar() {
                Some(CffNumber::Int(v)) if v > 0 => {
                    let abs = start.saturating_add(usize::try_from(v).unwrap_or(usize::MAX));
                    let mut io = Io {
                        data: &self.data,
                        pos: 0,
                    };
                    if let Ok(items) = index(&mut io, abs) {
                        local_subrs = Some(items);
                    }
                }
                Some(_) => {}
                None => {
                    return Err(Error::new(
                        ErrorClass::NoMethod,
                        "undefined method 'positive?' for an instance of Array",
                    ));
                }
            }
        }
        Ok(Some(CffPrivateSource {
            private,
            private_offset: start,
            local_subrs,
        }))
    }

    /// The raw Local Subr INDEX bytes for a Private DICT at `private_offset`
    /// with a `Subrs` offset, when it parses and is non-empty (Ruby's
    /// `local_bytes = ... if index.count.positive?`).
    pub fn local_subr_index_bytes(
        &self,
        private_offset: usize,
        subrs_offset: i64,
    ) -> Option<&[u8]> {
        if subrs_offset < 0 {
            return None;
        }
        let abs = private_offset.checked_add(usize::try_from(subrs_offset).ok()?)?;
        let mut io = Io {
            data: &self.data,
            pos: 0,
        };
        let items = index(&mut io, abs).ok()?;
        if items.is_empty() {
            return None;
        }
        self.data.get(abs..io.pos)
    }
}

/// A parsed CFF1 Private DICT (raw operator/value pairs).
#[derive(Clone, Debug, Default)]
pub struct CffPrivateDict {
    ops: CffDict,
}

impl CffPrivateDict {
    pub(crate) fn from_entries(entries: Vec<(u16, CffValue)>) -> Self {
        Self {
            ops: CffDict::from_entries(entries),
        }
    }

    pub fn get(&self, op: u16) -> Option<&CffValue> {
        self.ops.get(op)
    }

    pub fn entries(&self) -> &[(u16, CffValue)] {
        self.ops.entries()
    }

    pub fn unique_entries(&self) -> Vec<(u16, CffValue)> {
        self.ops.unique_entries()
    }
}

/// A Private DICT source and its Local Subr INDEX.
#[derive(Clone, Debug)]
pub struct CffPrivateSource<'a> {
    pub private: CffPrivateDict,
    pub private_offset: usize,
    pub local_subrs: Option<Vec<&'a [u8]>>,
}

fn private_info(info: &CffValue) -> Option<(i64, i64)> {
    let CffValue::Array(values) = info else {
        return None;
    };
    let [size, offset] = values.as_slice() else {
        return None;
    };
    let as_int = |n: &CffNumber| -> Option<i64> {
        match n {
            CffNumber::Int(i) => Some(*i),
            CffNumber::Real(r) => {
                if r.is_finite() && r.fract() == 0.0 {
                    Some(*r as i64)
                } else {
                    None
                }
            }
        }
    };
    Some((as_int(size)?, as_int(offset)?))
}

fn parse_fd_select(data: &[u8], offset: usize, num_glyphs: usize) -> Result<Vec<u16>, Error> {
    let wrap = |m: String| {
        Error::new(
            ErrorClass::CorruptedTable,
            format!("Failed to parse FDSelect: {m}"),
        )
    };
    let slice = |pos: usize, n: usize| -> Result<&[u8], Error> {
        pos.checked_add(n)
            .and_then(|end| data.get(pos..end))
            .ok_or_else(|| wrap("Unexpected end of FDSelect".to_string()))
    };
    let format = *data
        .get(offset)
        .ok_or_else(|| wrap("Unexpected end of FDSelect".to_string()))?;
    match format {
        0 => Ok(slice(offset + 1, num_glyphs)?
            .iter()
            .map(|&b| u16::from(b))
            .collect()),
        3 => {
            let mut pos = offset + 1;
            let count = usize::from(u16::from_be_bytes(slice(pos, 2)?.try_into().unwrap()));
            pos += 2;
            let mut ranges = Vec::with_capacity(count);
            for _ in 0..count {
                let bytes = slice(pos, 3)?;
                ranges.push((
                    usize::from(u16::from_be_bytes([bytes[0], bytes[1]])),
                    u16::from(bytes[2]),
                ));
                pos += 3;
            }
            let sentinel = usize::from(u16::from_be_bytes(slice(pos, 2)?.try_into().unwrap()));
            Ok(expand_ranges(num_glyphs, &ranges, sentinel))
        }
        4 => {
            let mut pos = offset + 1;
            let bytes = slice(pos, 4)?;
            let count = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
            pos += 4;
            let mut ranges = Vec::with_capacity(count);
            for _ in 0..count {
                let bytes = slice(pos, 6)?;
                ranges.push((
                    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize,
                    u16::from_be_bytes([bytes[4], bytes[5]]),
                ));
                pos += 6;
            }
            let bytes = slice(pos, 4)?;
            let sentinel = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
            Ok(expand_ranges(num_glyphs, &ranges, sentinel))
        }
        other => Err(wrap(format!("Invalid FDSelect format: {other}"))),
    }
}

fn expand_ranges(num_glyphs: usize, ranges: &[(usize, u16)], sentinel: usize) -> Vec<u16> {
    let mut out = vec![0u16; num_glyphs];
    for (i, &(first, fd)) in ranges.iter().enumerate() {
        if first >= num_glyphs {
            continue;
        }
        let limit = if i + 1 < ranges.len() {
            ranges[i + 1].0
        } else {
            sentinel
        };
        let stop = limit.min(num_glyphs);
        if stop > first {
            out[first..stop].fill(fd);
        }
    }
    out
}

impl Font<'_> {
    /// `font.table("CFF ")`: the typed CFF DICT model, `None` when the table
    /// is absent or unreadable.
    pub fn cff(&self) -> Result<Option<Cff>, Error> {
        match self.table_data("CFF ") {
            None => Ok(None),
            Some(data) => Cff::parse(data).map(Some),
        }
    }
}

const EXPERT_CHARSET: [u16; 166] = [
    0, 1, 229, 230, 231, 232, 233, 234, 235, 236, 237, 238, 13, 14, 15, 99, 239, 240, 241, 242,
    243, 244, 245, 246, 247, 248, 27, 28, 249, 250, 251, 252, 253, 254, 255, 256, 257, 258, 259,
    260, 261, 262, 263, 264, 265, 266, 109, 110, 267, 268, 269, 270, 271, 272, 273, 274, 275, 276,
    277, 278, 279, 280, 281, 282, 283, 284, 285, 286, 287, 288, 289, 290, 291, 292, 293, 294, 295,
    296, 297, 298, 299, 300, 301, 302, 303, 304, 305, 306, 307, 308, 309, 310, 311, 312, 313, 314,
    315, 316, 317, 318, 158, 155, 163, 319, 320, 321, 322, 323, 324, 325, 326, 150, 164, 169, 327,
    328, 329, 330, 331, 332, 333, 334, 335, 336, 337, 338, 339, 340, 341, 342, 343, 344, 345, 346,
    347, 348, 349, 350, 351, 352, 353, 354, 355, 356, 357, 358, 359, 360, 361, 362, 363, 364, 365,
    366, 367, 368, 369, 370, 371, 372, 373, 374, 375, 376, 377, 378,
];

const EXPERT_SUBSET_CHARSET: [u16; 87] = [
    0, 1, 231, 232, 235, 236, 237, 238, 13, 14, 15, 99, 239, 240, 241, 242, 243, 244, 245, 246,
    247, 248, 27, 28, 249, 250, 251, 253, 254, 255, 256, 257, 258, 259, 260, 261, 262, 263, 264,
    265, 266, 109, 110, 267, 268, 269, 270, 272, 300, 301, 302, 305, 314, 315, 158, 155, 163, 320,
    321, 322, 323, 324, 325, 326, 150, 164, 169, 327, 328, 329, 330, 331, 332, 333, 334, 335, 336,
    337, 338, 339, 340, 341, 342, 343, 344, 345, 346,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal valid CFF: header, Name INDEX (1 item "A"), Top DICT INDEX
    /// (one empty DICT), String INDEX (0), Global Subr INDEX (0).
    fn minimal() -> Vec<u8> {
        let mut d = vec![1, 0, 4, 4];
        // Name INDEX: count 1, offSize 1, offsets [1, 2], data "A"
        d.extend([0, 1, 1, 1, 2, b'A']);
        // Top DICT INDEX: count 1, offSize 1, offsets [1, 1] -> empty dict
        d.extend([0, 1, 1, 1, 1]);
        // String INDEX (count 0) and Global Subr INDEX (count 0)
        d.extend([0, 0, 0, 0]);
        d
    }

    #[test]
    fn parses_header_and_empty_top_dict() {
        let cff = Cff::parse(&minimal()).unwrap();
        assert_eq!(cff.top_dicts().len(), 1);
        assert!(cff.top_dicts()[0].get(18).is_none());
        assert!(cff.private_dict(0).is_none());
    }

    #[test]
    fn short_header_error_is_prefixed() {
        let e = Cff::parse(&[1, 0]).unwrap_err();
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(e.message, "Failed to parse CFF table: End of file reached");
        let e = Cff::parse(&[1, 1, 4, 4]).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse CFF table: Invalid CFF header: version=1.1, hdr_size=4, off_size=4"
        );
    }

    #[test]
    fn private_dict_follows_top_dict_operator_18() {
        // Top DICT operands [size=2, offset=22] then operator 18; the Private
        // DICT at offset 22 holds StdHW (op 10) = 5.
        let mut d = vec![1, 0, 4, 4];
        d.extend([0, 1, 1, 1, 2, b'A']); // Name INDEX
        d.extend([0, 1, 1, 1, 4]); // Top DICT INDEX count 1, offsets [1, 4]
        d.extend([2 + 139, 22 + 139, 18]); // operands 2, 22; operator 18
        d.extend([0, 0, 0, 0]); // String INDEX, Global Subr INDEX
        assert_eq!(d.len(), 22);
        d.extend([5 + 139, 10]); // Private DICT: StdHW = 5
        let cff = Cff::parse(&d).unwrap();
        let private = cff.private_dict(0).unwrap();
        assert!(matches!(
            private.get(10),
            Some(CffValue::Scalar(CffNumber::Int(5)))
        ));
        assert!(cff.private_dict(1).is_none());
    }
}
