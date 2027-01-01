//! URL templates and entry IDs (W3C IFT §5.3.4).
//!
//! A template is a stream of opcodes: `0x01..=0x7F` copies that many UTF-8
//! literal bytes, `0x80` inserts the entry ID as base32hex, `0x81..=0x84`
//! insert the last..fourth-last character of that base32hex string (or `_`),
//! and `0x85` inserts the ID as URL-encoded padded base64url. Any other opcode
//! (including `0x00`) is invalid.

use super::IftError;

/// A patch map entry ID: an unsigned 32-bit integer or raw bytes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntryId {
    Numeric(u32),
    String(Vec<u8>),
}

impl EntryId {
    /// The big-endian bytes an ID contributes to base32hex/base64url: a numeric
    /// ID drops leading zero bytes (keeping at least one), a string ID is raw.
    pub fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Numeric(n) => {
                let b = n.to_be_bytes();
                let start = b.iter().take_while(|&&x| x == 0).count().min(3);
                b[start..].to_vec()
            }
            Self::String(s) => s.clone(),
        }
    }

    /// A stable textual rendering for inspection reports.
    pub fn describe(&self) -> String {
        match self {
            Self::Numeric(n) => n.to_string(),
            Self::String(s) => String::from_utf8_lossy(s).into_owned(),
        }
    }
}

const BASE32HEX: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base32hex (RFC 4648 §7) with padding omitted.
pub fn encode_base32hex(input: &[u8]) -> String {
    let mut out = String::new();
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in input {
        buf = (buf << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32HEX[((buf >> bits) & 0x1F) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32HEX[((buf << (5 - bits)) & 0x1F) as usize] as char);
    }
    out
}

/// Base64url with padding included, each `=` written as `%3D` (URL-encoded).
pub fn encode_base64url(input: &[u8]) -> String {
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let n = (b0 << 16) | (b1 << 8) | b2;
        let chars = [
            (n >> 18) & 0x3F,
            (n >> 12) & 0x3F,
            (n >> 6) & 0x3F,
            n & 0x3F,
        ];
        let keep = match chunk.len() {
            1 => 2,
            2 => 3,
            _ => 4,
        };
        for &c in &chars[..keep] {
            out.push(BASE64URL[c as usize] as char);
        }
        for _ in keep..4 {
            out.push_str("%3D");
        }
    }
    out
}

fn id32(id: &EntryId) -> String {
    encode_base32hex(&id.bytes())
}

fn id64(id: &EntryId) -> String {
    encode_base64url(&id.bytes())
}

/// The d1..d4 expansion variable: the `n`-th last character of id32, or `_`.
fn trailing_digit(id32: &str, n: usize) -> char {
    id32.len()
        .checked_sub(n)
        .and_then(|i| id32.as_bytes().get(i))
        .map_or('_', |&b| b as char)
}

/// Expand a URL template with `id` (W3C IFT "Expand URL Template").
pub fn expand(template: &[u8], id: &EntryId) -> Result<String, IftError> {
    let err = |msg: String| IftError::invalid(format!("URL template: {msg}"));
    let mut out: Vec<u8> = Vec::new();
    let mut cached_id32: Option<String> = None;
    let mut cached_id64: Option<String> = None;
    let mut at = 0usize;
    while at < template.len() {
        let op = template[at];
        at += 1;
        if op & 0x80 == 0 {
            let count = usize::from(op);
            if count == 0 {
                return Err(err("literal count 0 is invalid".into()));
            }
            let end = at
                .checked_add(count)
                .filter(|&e| e <= template.len())
                .ok_or_else(|| {
                    err(format!(
                        "literal copy of {count} bytes runs past the template"
                    ))
                })?;
            let literal = &template[at..end];
            std::str::from_utf8(literal)
                .map_err(|_| err("literal bytes are not valid UTF-8".into()))?;
            out.extend_from_slice(literal);
            at = end;
            continue;
        }
        match op {
            0x80 => {
                let s = cached_id32.get_or_insert_with(|| id32(id));
                out.extend_from_slice(s.as_bytes());
            }
            0x81..=0x84 => {
                let s = cached_id32.get_or_insert_with(|| id32(id));
                let n = usize::from(op - 0x80);
                out.push(trailing_digit(s, n) as u8);
            }
            0x85 => {
                let s = cached_id64.get_or_insert_with(|| id64(id));
                out.extend_from_slice(s.as_bytes());
            }
            other => {
                return Err(err(format!("unknown opcode {other}")));
            }
        }
    }
    String::from_utf8(out).map_err(|_| err("expanded URL is not valid UTF-8".into()))
}

/// Validate a URL template's structure (opcodes, literal lengths and UTF-8).
pub fn validate(template: &[u8]) -> Result<(), IftError> {
    expand(template, &EntryId::Numeric(0)).map(|_| ())
}

/// Builder for the template opcode stream.
#[derive(Clone, Debug, Default)]
pub struct UrlTemplateBuilder {
    bytes: Vec<u8>,
}

impl UrlTemplateBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a UTF-8 literal. The string is split into chunks of at most 127
    /// bytes at character boundaries (the longest a single literal opcode can
    /// carry).
    pub fn literal(mut self, text: &str) -> Result<Self, IftError> {
        let mut start = 0usize;
        while start < text.len() {
            let mut end = (start + 127).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let chunk = &text.as_bytes()[start..end];
            if chunk.is_empty() {
                return Err(IftError::invalid("URL template: literal chunk is empty"));
            }
            self.bytes.push(chunk.len() as u8);
            self.bytes.extend_from_slice(chunk);
            start = end;
        }
        Ok(self)
    }

    pub fn id32(mut self) -> Self {
        self.bytes.push(0x80);
        self
    }

    /// d1..=d4 (1 = last character of id32).
    pub fn digit(mut self, n: u8) -> Result<Self, IftError> {
        if !(1..=4).contains(&n) {
            return Err(IftError::arg(format!(
                "URL template digit must be 1..=4, got {n}"
            )));
        }
        self.bytes.push(0x80 + n);
        Ok(self)
    }

    pub fn id64(mut self) -> Self {
        self.bytes.push(0x85);
        self
    }

    pub fn build(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[test]
    fn expands_the_spec_examples() {
        let cases: Vec<(Vec<u8>, EntryId, &str)> = vec![
            (
                bytes(&[&[16], b"https://foo.bar/", &[128]]),
                EntryId::Numeric(123),
                "https://foo.bar/FC",
            ),
            (
                bytes(&[&[8], b"foo?bar=", &[128]]),
                EntryId::Numeric(123),
                "foo?bar=FC",
            ),
            (
                bytes(&[&[10], b"//foo.bar/", &[128]]),
                EntryId::Numeric(0),
                "//foo.bar/00",
            ),
            (
                bytes(&[&[5], b"/foo/", &[129, 1, b'/', 130, 1, b'/', 128]]),
                EntryId::Numeric(478),
                "/foo/0/F/07F0",
            ),
            (
                bytes(&[
                    &[5],
                    b"/foo/",
                    &[129, 1, b'/', 130, 1, b'/', 131, 1, b'/', 128],
                ]),
                EntryId::Numeric(123),
                "/foo/C/F/_/FC",
            ),
            (
                bytes(&[
                    &[4],
                    b"foo/",
                    &[129, 1, b'/', 130, 1, b'/', 131, 1, b'/', 128],
                ]),
                EntryId::String(b"baz".to_vec()),
                "foo/K/N/G/C9GNK",
            ),
            (
                bytes(&[
                    &[4],
                    b"foo/",
                    &[129, 1, b'/', 130, 1, b'/', 131, 1, b'/', 128],
                ]),
                EntryId::String(b"z".to_vec()),
                "foo/8/F/_/F8",
            ),
            (
                bytes(&[&[10], b"//foo.bar/", &[133]]),
                EntryId::Numeric(14_000_000),
                "//foo.bar/1Z-A",
            ),
            (
                bytes(&[&[10], b"//foo.bar/", &[133]]),
                EntryId::Numeric(0),
                "//foo.bar/AA%3D%3D",
            ),
            (
                bytes(&[&[10], b"//foo.bar/", &[133]]),
                EntryId::Numeric(17_000_000),
                "//foo.bar/AQNmQA%3D%3D",
            ),
            (
                bytes(&[&[10], b"//foo.bar/", &[133]]),
                EntryId::String(vec![0xC3, 0xA0, 0x62, 0x63]),
                "//foo.bar/w6BiYw%3D%3D",
            ),
        ];
        for (template, id, want) in cases {
            assert_eq!(expand(&template, &id).unwrap(), want, "{template:?} {id:?}");
        }
    }

    #[test]
    fn rejects_the_spec_failure_examples() {
        let bad: Vec<Vec<u8>> = vec![
            bytes(&[&[4], b"foo/", &[150]]),
            bytes(&[&[4], b"foo/", &[0, 128]]),
            bytes(&[&[10], b"foo/", &[128]]),
            bytes(&[&[4], b"foo", &[0x85, 128]]),
        ];
        for template in bad {
            assert!(
                expand(&template, &EntryId::Numeric(123)).is_err(),
                "{template:?}"
            );
        }
    }

    #[test]
    fn builder_matches_expansion_and_splits_long_literals() {
        let long = "a".repeat(200);
        let template = UrlTemplateBuilder::new()
            .literal(&long)
            .unwrap()
            .literal("/")
            .unwrap()
            .digit(1)
            .unwrap()
            .literal(".tk")
            .unwrap()
            .build();
        assert!(template.len() < 210);
        let out = expand(&template, &EntryId::Numeric(31)).unwrap();
        assert_eq!(out, format!("{long}/S.tk"));
        assert!(validate(&template).is_ok());
    }
}
