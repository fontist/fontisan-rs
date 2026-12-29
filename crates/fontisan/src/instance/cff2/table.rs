//! Port of `Tables::Cff2` table parsing (header, INDEX, FDSelect, Top DICT
//! and FDArray) used by the CFF2 static instancer.

use super::super::bytes::*;
use super::dict::{Num, Val, parse_top_dict};
use super::varstore::VarStore;

pub(crate) struct Index {
    pub items: Vec<(usize, usize)>,
    #[allow(dead_code)]
    pub end: usize,
}

/// `Cff2::Index.read(raw_data, offset)`.
pub(crate) fn read_index(data: &[u8], offset: i64) -> R<Index> {
    if offset < 0 {
        return Err(corrupted(format!(
            "unexpected EOF in CFF2 INDEX at offset {offset}"
        )));
    }
    let start = offset as usize;
    let eof = || corrupted(format!("unexpected EOF in CFF2 INDEX at offset {offset}"));
    let count_bytes = start
        .checked_add(4)
        .and_then(|end| data.get(start..end))
        .ok_or_else(eof)?;
    let count = u32::from_be_bytes([
        count_bytes[0],
        count_bytes[1],
        count_bytes[2],
        count_bytes[3],
    ]) as usize;
    if count == 0 {
        return Ok(Index {
            items: Vec::new(),
            end: start + 4,
        });
    }
    let off_size = usize::from(*data.get(start + 4).ok_or_else(eof)?);
    if !(1..=4).contains(&off_size) {
        return Err(corrupted(format!("invalid CFF2 offSize: {off_size}")));
    }
    let offsets_start = start + 5;
    let offsets_len = count
        .checked_add(1)
        .and_then(|n| n.checked_mul(off_size))
        .ok_or_else(eof)?;
    let data_start = offsets_start.checked_add(offsets_len).ok_or_else(eof)?;
    if data_start > data.len() {
        return Err(eof());
    }
    let offsets_bytes = &data[offsets_start..data_start];
    let read_at = |i: usize| -> usize {
        offsets_bytes[i * off_size..(i + 1) * off_size]
            .iter()
            .fold(0usize, |acc, &b| (acc << 8) | usize::from(b))
    };
    let first = read_at(0);
    if first != 1 {
        return Err(corrupted(format!(
            "CFF2 INDEX first offset must be 1, got {first}"
        )));
    }
    let mut offsets = Vec::with_capacity(count + 1);
    offsets.push(first);
    for i in 1..=count {
        let curr = read_at(i);
        if curr < offsets[i - 1] {
            return Err(corrupted("CFF2 INDEX offsets not ascending"));
        }
        offsets.push(curr);
    }
    let last = offsets[count];
    let data_size = last.checked_sub(1).ok_or_else(eof)?;
    let remaining = data.len() - data_start;
    if data_size > remaining {
        return Err(eof());
    }
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let a = data_start + offsets[i] - 1;
        let b = data_start + offsets[i + 1] - 1;
        items.push((a, b));
    }
    Ok(Index {
        items,
        end: data_start + data_size,
    })
}

/// `Cff2::FdSelect.read(raw_data, offset, num_glyphs)`.
pub(crate) fn parse_fd_select(data: &[u8], offset: i64, num_glyphs: usize) -> R<Vec<u16>> {
    if offset < 0 {
        return Err(corrupted("unsupported FDSelect format"));
    }
    let off = offset as usize;
    let format = *data
        .get(off)
        .ok_or_else(|| corrupted("Unexpected end of FDSelect"))?;
    let u16_at = |pos: usize| -> R<u16> {
        let b = pos
            .checked_add(2)
            .and_then(|e| data.get(pos..e))
            .ok_or_else(|| corrupted("Unexpected end of FDSelect"))?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    };
    let u32_at = |pos: usize| -> R<u32> {
        let b = pos
            .checked_add(4)
            .and_then(|e| data.get(pos..e))
            .ok_or_else(|| corrupted("Unexpected end of FDSelect"))?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    match format {
        0 => {
            let bytes = data
                .get(off + 1..off + 1 + num_glyphs)
                .unwrap_or(&data[(off + 1).min(data.len())..]);
            Ok(bytes.iter().map(|&b| u16::from(b)).collect())
        }
        3 => {
            let num_ranges = usize::from(u16_at(off + 1)?);
            let mut pos = off + 3;
            let mut ranges = Vec::with_capacity(num_ranges);
            for _ in 0..num_ranges {
                let first = usize::from(u16_at(pos)?);
                let fd = *data
                    .get(pos + 2)
                    .ok_or_else(|| corrupted("Unexpected end of FDSelect"))?;
                ranges.push((first, fd));
                pos += 3;
            }
            let sentinel = usize::from(u16_at(pos)?);
            Ok(fill_assignments(num_glyphs, &ranges, sentinel, |fd| {
                u16::from(fd)
            }))
        }
        4 => {
            let num_ranges = u32_at(off + 1)? as usize;
            let mut pos = off + 5;
            let mut ranges = Vec::with_capacity(num_ranges.min(data.len() / 6 + 1));
            for _ in 0..num_ranges {
                let first = u32_at(pos)? as usize;
                let fd = u16_at(pos + 4)?;
                ranges.push((first, fd));
                pos += 6;
            }
            let sentinel = u32_at(pos)? as usize;
            Ok(fill_assignments(num_glyphs, &ranges, sentinel, |fd| fd))
        }
        other => Err(corrupted(format!("unsupported FDSelect format: {other}"))),
    }
}

fn fill_assignments<T: Copy>(
    num_glyphs: usize,
    ranges: &[(usize, T)],
    sentinel: usize,
    to_u16: impl Fn(T) -> u16,
) -> Vec<u16> {
    let mut assignments = vec![0u16; num_glyphs];
    let fill = |assignments: &mut Vec<u16>, start: usize, len: usize, fd: u16| {
        if start >= assignments.len() {
            return;
        }
        let end = start.saturating_add(len).min(assignments.len());
        for slot in &mut assignments[start..end] {
            *slot = fd;
        }
    };
    for pair in ranges.windows(2) {
        let (first, fd) = pair[0];
        let next_first = pair[1].0;
        fill(
            &mut assignments,
            first,
            next_first.saturating_sub(first),
            to_u16(fd),
        );
    }
    if let Some(&(last_first, last_fd)) = ranges.last() {
        fill(
            &mut assignments,
            last_first,
            sentinel.saturating_sub(last_first),
            to_u16(last_fd),
        );
    }
    assignments
}

pub(crate) struct Cff2Table {
    pub data: Vec<u8>,
    pub top_dict: Vec<(u32, Val)>,
    pub global_subrs: Vec<Vec<u8>>,
    pub var_store: Option<VarStore>,
    pub charstrings: Vec<Vec<u8>>,
    pub font_dicts: Vec<Vec<(u32, Val)>>,
    pub fd_select: Option<Vec<u16>>,
}

pub(crate) fn top_value<'a>(dict: &'a [(u32, Val)], key: u32) -> Option<&'a Val> {
    dict.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
}

fn top_offset(value: &Val) -> R<i64> {
    match value {
        Val::One(n) => Ok(match n {
            Num::Int(v) => *v,
            Num::Real(v) => *v as i64,
        }),
        Val::Many(_) => Err(corrupted("Invalid CFF2 DICT offset")),
    }
}

impl Cff2Table {
    pub fn parse(data: &[u8]) -> R<Self> {
        if data.is_empty() {
            return Err(corrupted("Failed to parse CFF2 table: empty data"));
        }
        if data.len() < 5 {
            return Err(corrupted(format!(
                "Failed to parse CFF2 header: need 5 bytes, got {}",
                data.len()
            )));
        }
        let major = data[0];
        let minor = data[1];
        let header_size = usize::from(data[2]);
        let top_len = usize::from(u16::from_be_bytes([data[3], data[4]]));
        if major != 2 || minor != 0 {
            return Err(corrupted(format!("Invalid CFF2 version: {major}.{minor}")));
        }
        if header_size < 5 {
            return Err(corrupted(format!(
                "Invalid CFF2 header size: {header_size}"
            )));
        }
        let top_end = header_size
            .checked_add(top_len)
            .filter(|&end| end <= data.len())
            .ok_or_else(|| corrupted("CFF2 Top DICT runs past the table"))?;
        let top_bytes = &data[header_size..top_end];
        let top_dict = parse_top_dict(top_bytes, None)
            .map_err(|e| corrupted(format!("Failed to parse CFF2 Top DICT: {}", e.message)))?;

        let global_index = read_index(data, top_end as i64)?;
        let global_subrs = global_index
            .items
            .iter()
            .map(|&(s, e)| data[s..e].to_vec())
            .collect();

        let var_store = match top_value(&top_dict, 24) {
            Some(value) => {
                let offset = top_offset(value)?;
                Some(VarStore::read(data, offset).map_err(|e| {
                    corrupted(format!(
                        "Failed to parse CFF2 variation store: {}",
                        e.message
                    ))
                })?)
            }
            None => None,
        };

        let charstrings = match top_value(&top_dict, 17) {
            Some(value) => {
                let offset = top_offset(value)?;
                let ix = read_index(data, offset).map_err(|e| {
                    corrupted(format!("Failed to parse CharStrings INDEX: {}", e.message))
                })?;
                ix.items.iter().map(|&(s, e)| data[s..e].to_vec()).collect()
            }
            None => Vec::new(),
        };

        let font_dicts = match top_value(&top_dict, 1236) {
            Some(value) => {
                let offset = top_offset(value)?;
                let ix = read_index(data, offset)
                    .map_err(|e| corrupted(format!("Failed to parse FDArray: {}", e.message)))?;
                let mut fds = Vec::with_capacity(ix.items.len());
                for &(s, e) in &ix.items {
                    let fd = parse_top_dict(&data[s..e], var_store.as_ref()).map_err(|er| {
                        corrupted(format!("Failed to parse FDArray: {}", er.message))
                    })?;
                    fds.push(fd);
                }
                fds
            }
            None => Vec::new(),
        };

        let fd_select =
            match top_value(&top_dict, 1237) {
                Some(value) => {
                    let offset = top_offset(value)?;
                    let count = charstrings.len();
                    Some(parse_fd_select(data, offset, count).map_err(|e| {
                        corrupted(format!("Failed to parse FDSelect: {}", e.message))
                    })?)
                }
                None => None,
            };

        Ok(Self {
            data: data.to_vec(),
            top_dict,
            global_subrs,
            var_store,
            charstrings,
            font_dicts,
            fd_select,
        })
    }

    /// `font_dicts[fd][18]` when it is a two-operand `[size, offset]` array.
    pub fn private_info(&self, fd: usize) -> Option<(i64, i64)> {
        let dict = self.font_dicts.get(fd)?;
        let info = top_value(dict, 18)?;
        match info {
            Val::Many(v) if v.len() == 2 => {
                let size = match v[0] {
                    Num::Int(i) => i,
                    Num::Real(f) => f as i64,
                };
                let offset = match v[1] {
                    Num::Int(i) => i,
                    Num::Real(f) => f as i64,
                };
                Some((size, offset))
            }
            _ => None,
        }
    }

    /// Ruby `raw_data.byteslice(offset, size)`.
    pub fn byteslice(&self, offset: i64, size: i64) -> Option<Vec<u8>> {
        if offset < 0 || offset as usize > self.data.len() {
            return None;
        }
        let start = offset as usize;
        let end = start
            .saturating_add(size.max(0) as usize)
            .min(self.data.len());
        Some(self.data[start..end].to_vec())
    }
}
