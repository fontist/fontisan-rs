//! `Variation::Subsetting::DeltaSetIndexMap`.

use super::super::SubsetError;
use super::glyph_order::GlyphOrder;
use super::{corrupted, push_u16, push_u32, slice, subsetting, u16_at, u32_at};

#[derive(Clone, Debug)]
pub(crate) struct DeltaSetIndexMap {
    #[allow(dead_code)]
    pub format: u8,
    #[allow(dead_code)]
    pub entry_format: u8,
    #[allow(dead_code)]
    pub map_count: usize,
    pub entries: Vec<(usize, usize)>,
}

const MAX_INNER_BITS: usize = 16;
const MAX_ENTRY_BYTES: usize = 4;

fn bit_length(v: usize) -> usize {
    if v == 0 {
        0
    } else {
        usize::BITS as usize - v.leading_zeros() as usize
    }
}

impl DeltaSetIndexMap {
    pub fn read(data: &[u8], offset: usize) -> Result<Self, SubsetError> {
        if offset + 4 > data.len() {
            return Err(corrupted("DeltaSetIndexMap", "map header truncated"));
        }
        let format = data[offset];
        let entry_format = data[offset + 1];
        let count_size = if format == 0 { 2 } else { 4 };
        if offset + 2 + count_size > data.len() {
            return Err(corrupted("DeltaSetIndexMap", "map count truncated"));
        }
        let map_count = if count_size == 2 {
            usize::from(u16_at(data, offset + 2).unwrap())
        } else {
            u32_at(data, offset + 2).unwrap() as usize
        };
        let entry_size = usize::from((entry_format & 0x30) >> 4) + 1;
        let inner_bits = usize::from(entry_format & 0x0F) + 1;
        let data_offset = offset + 2 + count_size;
        if data_offset + map_count * entry_size > data.len() {
            return Err(corrupted("DeltaSetIndexMap", "map entries truncated"));
        }
        let mut entries = Vec::with_capacity(map_count);
        for i in 0..map_count {
            let raw = slice(data, data_offset + i * entry_size, entry_size);
            let value = raw.iter().fold(0u32, |acc, &b| (acc << 8) | u32::from(b));
            let inner = (value & ((1u32 << inner_bits) - 1)) as usize;
            let outer = (value >> inner_bits) as usize;
            entries.push((outer, inner));
        }
        Ok(Self {
            format,
            entry_format,
            map_count,
            entries,
        })
    }

    pub fn build(entries: &[(usize, usize)]) -> Result<Vec<u8>, SubsetError> {
        let max_inner = entries.iter().map(|e| e.1).max().unwrap_or(0);
        let max_outer = entries.iter().map(|e| e.0).max().unwrap_or(0);
        if max_inner >= (1 << MAX_INNER_BITS) {
            return Err(subsetting(format!(
                "DeltaSetIndexMap index out of range (outer {max_outer}, inner {max_inner})"
            )));
        }
        let inner_bits = bit_length(max_inner).max(1);
        let outer_bits = bit_length(max_outer);
        let total_bits = inner_bits + outer_bits;
        let entry_size = total_bits.div_ceil(8).max(1);
        if entry_size > MAX_ENTRY_BYTES {
            return Err(subsetting(format!(
                "DeltaSetIndexMap entry needs {entry_size} bytes"
            )));
        }
        let entry_format = ((entry_size - 1) << 4) | (inner_bits - 1);
        let format = if entries.len() <= 0xFFFF { 0u8 } else { 1u8 };
        let mut out = Vec::new();
        out.push(format);
        out.push(entry_format as u8);
        if format == 0 {
            push_u16(&mut out, entries.len() as u16);
        } else {
            push_u32(&mut out, entries.len() as u32);
        }
        let inner_mask = (1usize << inner_bits) - 1;
        for &(outer, inner) in entries {
            let mut value = (outer << inner_bits) | (inner & inner_mask);
            let mut bytes = vec![0u8; entry_size];
            for slot in bytes.iter_mut().rev() {
                *slot = (value & 0xFF) as u8;
                value >>= 8;
            }
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }

    pub fn lookup(&self, glyph_id: usize) -> (usize, usize) {
        if self.entries.is_empty() {
            return (0, 0);
        }
        let index = glyph_id.min(self.entries.len() - 1);
        self.entries[index]
    }

    pub fn project(&self, glyph_order: &GlyphOrder) -> Vec<(usize, usize)> {
        glyph_order
            .old_gids
            .iter()
            .map(|old_gid| match old_gid {
                None => (0, 0),
                Some(old) => self.lookup(*old as usize),
            })
            .collect()
    }
}
