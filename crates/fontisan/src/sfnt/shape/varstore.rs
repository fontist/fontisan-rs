//! Item Variation Store evaluation for variation-aware GPOS ValueRecords and
//! Anchor format 3 device tables.
//!
//! Scope: format 1 stores, with the packed `wordDeltaCount` layout (the low 15
//! bits give the number of "word" deltas; the high bit selects 32-bit long
//! words). Region evaluation reproduces the OpenType tent function on F2DOT14
//! normalized coordinates, matching HarfBuzz's scalar and f32 accumulation.

/// Parsed `ItemVariationStore` borrowing the GDEF bytes it points into.
pub(super) struct VarStore<'a> {
    axis_count: usize,
    region_count: usize,
    /// The region records: `region_count x axis_count x (start, peak, end)` i16s.
    regions: &'a [u8],
    datas: Vec<VarData<'a>>,
}

struct VarData<'a> {
    item_count: usize,
    word_count: usize,
    long_words: bool,
    /// `region_index_count` u16 region indices.
    region_indices: &'a [u8],
    /// `item_count x row_size` delta bytes.
    rows: &'a [u8],
    row_size: usize,
}

impl<'a> VarStore<'a> {
    /// Parse the store at `offset` (from the start of `gdef`). `None` when the
    /// store is absent, malformed, or any of its data subtables runs past the
    /// end of the GDEF bytes.
    pub(super) fn parse(gdef: &'a [u8], offset: usize) -> Option<Self> {
        let store = gdef.get(offset..)?;
        if u16_at(store, 0)? != 1 {
            return None;
        }
        let region_list_offset = u32_at(store, 2)? as usize;
        let data_count = usize::from(u16_at(store, 6)?);
        // The offset array must fit before we allocate anything proportional
        // to the declared count.
        let offsets_bytes = store.get(8..8 + data_count.checked_mul(4)?)?;
        let region_list = store.get(region_list_offset..)?;
        let axis_count = usize::from(u16_at(region_list, 0)?);
        let region_count = usize::from(u16_at(region_list, 2)?);
        let regions_len = region_count.checked_mul(axis_count)?.checked_mul(6)?;
        let regions = region_list.get(4..4 + regions_len)?;
        let mut datas = Vec::with_capacity(data_count);
        for chunk in offsets_bytes.chunks_exact(4) {
            let off = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize;
            datas.push(parse_var_data(store.get(off..)?)?);
        }
        Some(Self {
            axis_count,
            region_count,
            regions,
            datas,
        })
    }

    /// The evaluated delta for `(outer, inner)` at `coords` (F2DOT14 ints).
    /// Out-of-range indices, empty region lists and short rows yield `0.0`.
    pub(super) fn delta(&self, outer: u16, inner: u16, coords: &[i32]) -> f32 {
        let Some(d) = self.datas.get(usize::from(outer)) else {
            return 0.0;
        };
        let inner = usize::from(inner);
        if inner >= d.item_count || d.row_size == 0 {
            return 0.0;
        }
        let count = d.region_indices.len() / 2;
        if count == 0 {
            return 0.0;
        }
        let start = inner * d.row_size;
        let Some(row) = d.rows.get(start..start + d.row_size) else {
            return 0.0;
        };
        let mut delta = 0.0f32;
        let mut pos = 0usize;
        // Per HB VarData::_get_delta: short rows store `word_count` i16 deltas
        // then i8 deltas; long rows store `word_count` i32 deltas then i16s.
        let word_end = d.word_count;
        let mut i = 0usize;
        if d.long_words {
            for k in 0..word_end.min(count) {
                let Some(bytes) = row.get(pos..pos + 4) else {
                    break;
                };
                let value = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                pos += 4;
                let scalar = self.region_scalar(d, k, coords);
                if scalar != 0.0 {
                    delta += scalar * value as f32;
                }
                i = k + 1;
            }
            for k in i..count {
                let Some(bytes) = row.get(pos..pos + 2) else {
                    break;
                };
                let value = i16::from_be_bytes([bytes[0], bytes[1]]) as i32;
                pos += 2;
                let scalar = self.region_scalar(d, k, coords);
                if scalar != 0.0 {
                    delta += scalar * value as f32;
                }
            }
        } else {
            for k in 0..word_end.min(count) {
                let Some(bytes) = row.get(pos..pos + 2) else {
                    break;
                };
                let value = i16::from_be_bytes([bytes[0], bytes[1]]) as i32;
                pos += 2;
                let scalar = self.region_scalar(d, k, coords);
                if scalar != 0.0 {
                    delta += scalar * value as f32;
                }
                i = k + 1;
            }
            for k in i..count {
                let Some(&byte) = row.get(pos) else {
                    break;
                };
                let value = byte as i8 as i32;
                pos += 1;
                let scalar = self.region_scalar(d, k, coords);
                if scalar != 0.0 {
                    delta += scalar * value as f32;
                }
            }
        }
        delta
    }

    fn region_scalar(&self, data: &VarData<'a>, k: usize, coords: &[i32]) -> f32 {
        let Some(bytes) = data.region_indices.get(k * 2..k * 2 + 2) else {
            return 0.0;
        };
        let region_index = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
        self.region(region_index, coords)
    }

    fn region(&self, region_index: usize, coords: &[i32]) -> f32 {
        if region_index >= self.region_count {
            return 0.0;
        }
        let stride = self.axis_count * 6;
        let base = region_index * stride;
        let mut value = 1.0f32;
        for axis in 0..self.axis_count {
            let at = base + axis * 6;
            let Some(rec) = self.regions.get(at..at + 6) else {
                return 0.0;
            };
            let start = i16::from_be_bytes([rec[0], rec[1]]) as i32;
            let peak = i16::from_be_bytes([rec[2], rec[3]]) as i32;
            let end = i16::from_be_bytes([rec[4], rec[5]]) as i32;
            let coord = coords.get(axis).copied().unwrap_or(0);
            let factor = axis_factor(start, peak, end, coord);
            if factor == 0.0 {
                return 0.0;
            }
            value *= factor;
        }
        value
    }
}

/// One VariationRegionAxis tent evaluation (HarfBuzz `VarRegionAxis::evaluate`).
fn axis_factor(start: i32, peak: i32, end: i32, coord: i32) -> f32 {
    if peak == 0 || coord == peak {
        return 1.0;
    }
    if coord == 0 {
        return 0.0;
    }
    if start > peak || peak > end || (start < 0 && end > 0) {
        // Invalid tent: treated as always-on by the specification.
        return 1.0;
    }
    if coord <= start || end <= coord {
        return 0.0;
    }
    if coord < peak {
        (coord - start) as f32 / (peak - start) as f32
    } else {
        (end - coord) as f32 / (end - peak) as f32
    }
}

fn parse_var_data<'a>(data: &'a [u8]) -> Option<VarData<'a>> {
    let item_count = usize::from(u16_at(data, 0)?);
    let word_size_count = u16_at(data, 2)?;
    let long_words = word_size_count & 0x8000 != 0;
    let word_count = usize::from(word_size_count & 0x7FFF);
    let region_index_count = usize::from(u16_at(data, 4)?);
    // HB sanitize rejects word counts beyond the region index count.
    if word_count > region_index_count {
        return None;
    }
    let region_indices = data.get(6..6 + region_index_count * 2)?;
    let delta_start = 6 + region_index_count * 2;
    let row_size = word_count
        .checked_add(region_index_count)?
        .checked_mul(if long_words { 2 } else { 1 })?;
    let rows_len = item_count.checked_mul(row_size)?;
    let rows = data.get(delta_start..delta_start + rows_len)?;
    Some(VarData {
        item_count,
        word_count,
        long_words,
        region_indices,
        rows,
        row_size,
    })
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}
