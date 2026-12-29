//! CFF (version 1) CharStrings, walked the way Ruby's `Tables::Cff` does:
//! header, Name/Top DICT/String/Global Subr INDEXes, then Top DICT operator 17.
use crate::sfnt::error::{Error, ErrorClass};

fn corrupted(msg: impl Into<String>) -> Error {
    Error::new(ErrorClass::CorruptedTable, msg)
}

/// A parsed INDEX: per-object `(start, end)` ranges into the table and the
/// position just past the INDEX.
pub(super) struct Index {
    pub items: Vec<(usize, usize)>,
    pub end: usize,
}

const END: &str = "Unexpected end of INDEX data";

fn take(data: &[u8], pos: usize, n: usize) -> Result<&[u8], Error> {
    if n == 0 {
        return Ok(&[]);
    }
    data.get(pos..)
        .and_then(|r| r.get(..n))
        .ok_or_else(|| corrupted(END))
}

pub(super) fn index(data: &[u8], start: usize) -> Result<Index, Error> {
    let count = usize::from(u16::from_be_bytes(
        take(data, start, 2)?.try_into().unwrap(),
    ));
    if count == 0 {
        return Ok(Index {
            items: vec![],
            end: start + 2,
        });
    }
    let off_size = usize::from(take(data, start + 2, 1)?[0]);
    if !(1..=4).contains(&off_size) {
        return Err(corrupted(format!(
            "Invalid INDEX offSize: {off_size} (must be 1-4)"
        )));
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..=count {
        let b = take(data, start + 3 + i * off_size, off_size)?;
        offsets.push(b.iter().fold(0usize, |a, &x| (a << 8) | usize::from(x)));
    }
    if offsets[0] != 1 {
        return Err(corrupted(format!(
            "Invalid INDEX: first offset must be 1, got {}",
            offsets[0]
        )));
    }
    if offsets.windows(2).any(|w| w[1] < w[0]) {
        return Err(corrupted(
            "Invalid INDEX: offsets are not in ascending order",
        ));
    }
    let data_start = start + 3 + (count + 1) * off_size;
    let data_size = offsets[count] - 1;
    take(data, data_start, data_size)?;
    Ok(Index {
        items: offsets
            .windows(2)
            .map(|w| (data_start + w[0] - 1, data_start + w[1] - 1))
            .collect(),
        end: data_start + data_size,
    })
}

/// Every `(operator, operand stack)` pair in a CFF1 DICT, in program order.
fn dict_ops(dict: &[u8]) -> Result<Vec<(u32, Vec<i64>)>, Error> {
    let mut stack: Vec<i64> = vec![];
    let mut i = 0;
    let mut found = Vec::new();
    while i < dict.len() {
        let b = dict[i];
        i += 1;
        if b <= 21 {
            let op = if b == 12 {
                // Ruby reads the escape's second byte with read_byte (EOF raises).
                let b2 = *dict
                    .get(i)
                    .ok_or_else(|| corrupted("Unexpected end of DICT"))?;
                i += 1;
                1200 + u32::from(b2)
            } else {
                u32::from(b)
            };
            found.push((op, std::mem::take(&mut stack)));
            continue;
        }
        let need = |n: usize| {
            dict.get(i..i + n)
                .ok_or_else(|| corrupted("Unexpected end of DICT"))
        };
        let v = match b {
            28 => {
                let s = need(2)?;
                i += 2;
                i64::from(i16::from_be_bytes([s[0], s[1]]))
            }
            29 => {
                let s = need(4)?;
                i += 4;
                i64::from(i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
            }
            30 => {
                // Real: nibbles until an 0xF nibble; the value is irrelevant here.
                loop {
                    let n = *dict
                        .get(i)
                        .ok_or_else(|| corrupted("Unexpected end of DICT"))?;
                    i += 1;
                    if n >> 4 == 0xF || n & 0xF == 0xF {
                        break;
                    }
                }
                0
            }
            32..=246 => i64::from(b) - 139,
            247..=250 => {
                let s = need(1)?;
                i += 1;
                (i64::from(b) - 247) * 256 + i64::from(s[0]) + 108
            }
            251..=254 => {
                let s = need(1)?;
                i += 1;
                -(i64::from(b) - 251) * 256 - i64::from(s[0]) - 108
            }
            _ => return Err(corrupted(format!("Invalid DICT operand byte: {b}"))),
        };
        stack.push(v);
    }
    Ok(found)
}

/// One Font DICT's Private DICT bytes and local Subr INDEX entries.
#[derive(Clone, Debug, Default)]
pub(crate) struct FontSource<'a> {
    pub private: Option<&'a [u8]>,
    pub subrs: Vec<&'a [u8]>,
}

/// Everything Type 2 interpretation needs beyond the charstring bytes.
#[derive(Clone, Debug, Default)]
pub struct CffState<'a> {
    /// The Global Subr INDEX entries, in order.
    pub gsubrs: Vec<&'a [u8]>,
    /// The face's Private DICT bytes, when the Top DICT names one.
    pub private: Option<&'a [u8]>,
    /// The Private DICT's local Subr INDEX entries, in order.
    pub subrs: Vec<&'a [u8]>,
    /// Per-Font DICT sources (CID-keyed CFF and CFF2 FDArray).
    pub(crate) font_sources: Vec<FontSource<'a>>,
    /// FD index per glyph (empty: every glyph uses Font DICT 0).
    pub(crate) fd_select: Vec<u16>,
    /// CFF2 charstring semantics (vsindex/blend operators).
    pub(crate) cff2: bool,
    /// CFF2 VariationStore (region list and region indexes).
    pub(crate) var_store: Option<super::cff2::VarStore>,
}

impl<'a> CffState<'a> {
    /// The Private DICT and local Subr INDEX applying to `glyph_id`.
    pub(crate) fn source_for(&'a self, glyph_id: usize) -> (Option<&'a [u8]>, &'a [&'a [u8]]) {
        if !self.font_sources.is_empty() {
            let fd = self.fd_select.get(glyph_id).copied().unwrap_or(0) as usize;
            return match self.font_sources.get(fd) {
                Some(source) => (source.private, &source.subrs),
                None => (None, &[]),
            };
        }
        (self.private, &self.subrs)
    }
}

/// Parses the Private DICT at `(off, len)` and the local Subr INDEX it names.
fn private_source<'a>(data: &'a [u8], off: i64, len: i64) -> Result<FontSource<'a>, Error> {
    let start = usize::try_from(off)
        .map_err(|_| corrupted("Failed to parse Private DICT: negative seek"))?;
    let size = usize::try_from(len)
        .map_err(|_| corrupted("Failed to parse Private DICT: negative length"))?;
    let bytes = take(data, start, size)?;
    let ops = dict_ops(bytes)?;
    let mut source = FontSource {
        private: Some(bytes),
        subrs: Vec::new(),
    };
    if let Some((_, subrs)) = ops.iter().find(|(op, _)| *op == 19) {
        let Some(subrs) = subrs.last().copied() else {
            return Err(corrupted("Private DICT Subrs has no offset"));
        };
        let at = start
            + usize::try_from(subrs)
                .map_err(|_| corrupted("Failed to parse local Subrs INDEX: negative offset"))?;
        let ix = index(data, at)
            .map_err(|e| corrupted(format!("Failed to parse local Subrs INDEX: {}", e.message)))?;
        source.subrs = ix.items.iter().map(|&(s, e)| &data[s..e]).collect();
    }
    Ok(source)
}

fn dict_private(ops: &[(u32, Vec<i64>)]) -> Option<(i64, i64)> {
    // The Private operator carries [length, offset] (TN 5177 5.15): the
    // second operand is the offset the Subrs offset reads against.
    ops.iter()
        .find(|(op, _)| *op == 18)
        .and_then(|(_, operands)| match operands.as_slice() {
            [length, offset] => Some((*offset, *length)),
            [only] => Some((*only, *only)),
            _ => None,
        })
}

fn dict_operand(ops: &[(u32, Vec<i64>)], op: u32) -> Option<i64> {
    ops.iter()
        .find(|(candidate, _)| *candidate == op)
        .and_then(|(_, operands)| operands.last().copied())
}

fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

pub(super) fn fd_select(data: &[u8], offset: usize, num_glyphs: usize) -> Result<Vec<u16>, Error> {
    let slice = |pos: usize, n: usize| -> Result<&[u8], Error> {
        pos.checked_add(n)
            .and_then(|end| data.get(pos..end))
            .ok_or_else(|| corrupted("Unexpected end of FDSelect"))
    };
    let format = *data
        .get(offset)
        .ok_or_else(|| corrupted("Unexpected end of FDSelect"))?;
    match format {
        0 => Ok(slice(offset + 1, num_glyphs)?
            .iter()
            .map(|&b| u16::from(b))
            .collect()),
        3 => {
            let mut pos = offset + 1;
            let count = usize::from(be16(slice(pos, 2)?));
            pos += 2;
            let mut ranges = Vec::with_capacity(count);
            for _ in 0..count {
                let bytes = slice(pos, 3)?;
                ranges.push((usize::from(be16(bytes)), u16::from(bytes[2])));
                pos += 3;
            }
            let sentinel = usize::from(be16(slice(pos, 2)?));
            Ok(expand_ranges(num_glyphs, &ranges, sentinel))
        }
        4 => {
            let mut pos = offset + 1;
            let count = u32::from_be_bytes(slice(pos, 4)?.try_into().unwrap()) as usize;
            pos += 4;
            let mut ranges = Vec::with_capacity(count);
            for _ in 0..count {
                let bytes = slice(pos, 6)?;
                ranges.push((
                    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize,
                    be16(&bytes[4..6]),
                ));
                pos += 6;
            }
            let bytes = slice(pos, 4)?;
            let sentinel = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
            Ok(expand_ranges(num_glyphs, &ranges, sentinel))
        }
        other => Err(corrupted(format!("Invalid FDSelect format: {other}"))),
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

/// Walks the whole CFF: the charstrings plus the Type 2 interpretation state.
pub(crate) fn parse_all(data: &[u8]) -> Result<(Vec<&[u8]>, CffState<'_>), Error> {
    let h = take(data, 0, 4)
        .map_err(|_| corrupted("Failed to parse CFF table: Unexpected end of data"))?;
    let (major, minor, hdr_size, off_size) = (h[0], h[1], h[2], h[3]);
    if !(major == 1 || major == 2) || minor != 0 || hdr_size < 4 || !(1..=4).contains(&off_size) {
        return Err(corrupted(format!(
            "Invalid CFF header: version={major}.{minor}, hdr_size={hdr_size}, off_size={off_size}"
        )));
    }
    let names = index(data, usize::from(hdr_size))?;
    if names.items.is_empty() {
        return Err(corrupted("CFF table must contain at least one font"));
    }
    let tops = index(data, names.end)?;
    if tops.items.len() != names.items.len() {
        return Err(corrupted(format!(
            "Top DICT count ({}) must match Name count ({})",
            tops.items.len(),
            names.items.len()
        )));
    }
    let strings = index(data, tops.end)?;
    let gsubrs = index(data, strings.end)?;
    // Ruby parses every Top DICT eagerly; any bad operand fails the whole table.
    let mut cs = None;
    let mut private = None;
    let mut fd_array = None;
    let mut fd_select_offset = None;
    for (n, &(s, e)) in tops.items.iter().enumerate() {
        let ops = dict_ops(&data[s..e])?;
        if n == 0 {
            cs = dict_operand(&ops, 17);
            private = dict_private(&ops);
            fd_array = dict_operand(&ops, 1236);
            fd_select_offset = dict_operand(&ops, 1237);
        }
    }
    let mut state = CffState {
        gsubrs: gsubrs.items.iter().map(|&(s, e)| &data[s..e]).collect(),
        ..CffState::default()
    };
    let Some(off) = cs else {
        return Ok((Vec::new(), state));
    };
    let wrap = |e: Error| corrupted(format!("Failed to parse CharStrings INDEX: {}", e.message));
    let off = usize::try_from(off)
        .map_err(|_| corrupted("Failed to parse CharStrings INDEX: negative seek"))?;
    let ix = index(data, off).map_err(wrap)?;
    let glyphs: Vec<&[u8]> = ix.items.iter().map(|&(s, e)| &data[s..e]).collect();

    if let Some(fd_offset) = fd_array {
        let fd_offset = usize::try_from(fd_offset)
            .map_err(|_| corrupted("Failed to parse FDArray: negative seek"))?;
        let fd_index = index(data, fd_offset)
            .map_err(|e| corrupted(format!("Failed to parse FDArray: {}", e.message)))?;
        for &(s, e) in &fd_index.items {
            let ops = dict_ops(&data[s..e])?;
            let source = match dict_private(&ops) {
                Some((off, len)) => private_source(data, off, len)?,
                None => FontSource::default(),
            };
            state.font_sources.push(source);
        }
    } else if let Some((off, len)) = private {
        let source = private_source(data, off, len)?;
        state.private = source.private;
        state.subrs = source.subrs;
    }
    if let Some(select_offset) = fd_select_offset {
        let select_offset = usize::try_from(select_offset)
            .map_err(|_| corrupted("Failed to parse FDSelect: negative seek"))?;
        state.fd_select = fd_select(data, select_offset, glyphs.len())?;
    }
    Ok((glyphs, state))
}

/// Ruby's CFF-facing message: every walk failure names the table.
pub(crate) fn wrapped(error: Error) -> Error {
    if error.class == ErrorClass::CorruptedTable && !error.message.starts_with("Failed to parse") {
        corrupted(format!("Failed to parse CFF table: {}", error.message))
    } else {
        error
    }
}

/// The CharStrings INDEX entries, walked exactly like Ruby's `Tables::Cff`.
pub(crate) fn glyphs(data: &[u8]) -> Result<Vec<&[u8]>, Error> {
    parse_all(data).map(|(glyphs, _)| glyphs).map_err(wrapped)
}
