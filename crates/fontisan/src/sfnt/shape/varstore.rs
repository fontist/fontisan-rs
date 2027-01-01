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

/// A DeltaSetIndexMap (`HVAR`/`VVAR` advance mappings): maps a glyph id to a
/// `(outer, inner)` index in an ItemVariationStore.
struct DeltaSetIndexMap<'a> {
    data: &'a [u8],
    entry_format: u8,
    count: usize,
    entries_at: usize,
    entry_size: usize,
}

impl<'a> DeltaSetIndexMap<'a> {
    fn parse(table: &'a [u8], offset: usize) -> Option<Self> {
        let map = table.get(offset..)?;
        let format = *map.first()?;
        let entry_format = *map.get(1)?;
        let (count, entries_at) = match format {
            0 => (usize::from(u16_at(map, 2)?), 4usize),
            1 => (u32_at(map, 2)? as usize, 6usize),
            _ => return None,
        };
        let entry_size = usize::from((entry_format & 0x30) >> 4) + 1;
        // The entry array must lie inside the table; a hostile count is
        // rejected rather than clamped silently.
        map.get(entries_at..entries_at.checked_add(count.checked_mul(entry_size)?)?)?;
        Some(Self {
            data: map,
            entry_format,
            count,
            entries_at,
            entry_size,
        })
    }

    /// The `(outer, inner)` index for `gid`: past the map's last entry the
    /// last entry repeats (HarfBuzz `hb_font_get_variation_glyph`).
    fn map(&self, gid: u16) -> Option<(u32, u32)> {
        let last = self.count.checked_sub(1)?;
        let index = usize::from(gid).min(last);
        let at = self
            .entries_at
            .checked_add(index.checked_mul(self.entry_size)?)?;
        let bytes = self.data.get(at..at + self.entry_size)?;
        let entry = bytes.iter().fold(0u32, |acc, &b| (acc << 8) | u32::from(b));
        let inner_bits = u32::from(self.entry_format & 0x0F) + 1;
        let inner_mask = if inner_bits >= 32 {
            u32::MAX
        } else {
            (1u32 << inner_bits) - 1
        };
        Some((entry >> inner_bits, entry & inner_mask))
    }
}

/// `HVAR` (horizontal advance width) / `VVAR` (vertical advance height)
/// variation data: an ItemVariationStore plus the optional advance mapping at
/// offset 8 of the table (both tables share the same header layout for it).
pub(super) struct MetricVariations<'a> {
    store: VarStore<'a>,
    map: Option<DeltaSetIndexMap<'a>>,
}

impl<'a> MetricVariations<'a> {
    pub(super) fn parse(table: &'a [u8]) -> Option<Self> {
        if table.len() < 12 {
            return None;
        }
        let store_offset = u32_at(table, 4)? as usize;
        if u16_at(table, 0)? != 1 {
            return None;
        }
        let store = VarStore::parse(table, store_offset)?;
        let map_offset = u32_at(table, 8)? as usize;
        let map = if map_offset == 0 {
            None
        } else {
            Some(DeltaSetIndexMap::parse(table, map_offset)?)
        };
        Some(Self { store, map })
    }

    /// Rounded advance delta for `gid` at F2DOT14 `coords`; zero when the
    /// index is out of range or the store yields nothing.
    pub(super) fn advance_delta(&self, gid: u16, coords: &[i32]) -> i32 {
        let Some((outer, inner)) = self
            .map
            .as_ref()
            .map_or(Some((0, u32::from(gid))), |m| m.map(gid))
        else {
            return 0;
        };
        let (Ok(outer), Ok(inner)) = (u16::try_from(outer), u16::try_from(inner)) else {
            return 0;
        };
        self.store.delta(outer, inner, coords).round() as i32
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

fn parse_var_data(data: &[u8]) -> Option<VarData<'_>> {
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
