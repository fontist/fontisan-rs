//! Port of `Tables::Cff2::VarStore`.

use super::super::bytes::*;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RegionAxis {
    pub start: f64,
    pub peak: f64,
    pub end: f64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct VarStore {
    regions: Vec<Vec<RegionAxis>>,
    item_region_indices: Vec<Vec<u16>>,
}

const STORE_END: &str = "Unexpected end of CFF2 variation store";

fn vs_slice(data: &[u8], pos: usize, len: usize) -> R<&[u8]> {
    let end = pos.checked_add(len).ok_or_else(|| corrupted(STORE_END))?;
    data.get(pos..end).ok_or_else(|| corrupted(STORE_END))
}

fn vs_u16(data: &[u8], pos: usize) -> R<u16> {
    let b = vs_slice(data, pos, 2)?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

fn vs_u32(data: &[u8], pos: usize) -> R<u32> {
    let b = vs_slice(data, pos, 4)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn vs_f2dot14(data: &[u8], pos: usize) -> R<f64> {
    let b = vs_slice(data, pos, 2)?;
    Ok(f64::from(i16::from_be_bytes([b[0], b[1]])) / 16384.0)
}

impl VarStore {
    pub fn read(data: &[u8], offset: i64) -> R<Self> {
        if offset < 0 || offset + 2 > data.len() as i64 {
            return Err(corrupted(format!(
                "Invalid CFF2 variation store offset: {offset}"
            )));
        }
        let off = offset as usize;
        let length = usize::from(vs_u16(data, off)?);
        let store_start = off + 2;
        if store_start + length > data.len() {
            return Err(corrupted("CFF2 variation store runs past the table"));
        }
        let store = &data[store_start..store_start + length];
        Self::parse(store)
    }

    fn parse(store: &[u8]) -> R<Self> {
        let format = vs_u16(store, 0)?;
        if format != 1 {
            return Err(corrupted(format!(
                "Invalid CFF2 variation store format: {format}"
            )));
        }
        let region_list_offset = vs_u32(store, 2)? as usize;
        let data_count = usize::from(vs_u16(store, 6)?);
        let mut data_offsets = Vec::with_capacity(data_count.min(store.len() / 4 + 1));
        for i in 0..data_count {
            data_offsets.push(vs_u32(store, 8 + i * 4)? as usize);
        }
        let regions = Self::parse_region_list(store, region_list_offset)?;
        let mut item_region_indices = Vec::with_capacity(data_count.min(store.len() / 6 + 1));
        for relative in data_offsets {
            item_region_indices.push(Self::parse_item_data(store, relative)?);
        }
        Ok(Self {
            regions,
            item_region_indices,
        })
    }

    fn parse_region_list(store: &[u8], base: usize) -> R<Vec<Vec<RegionAxis>>> {
        let axis_count = usize::from(vs_u16(store, base)?);
        let region_count = usize::from(vs_u16(store, base + 2)?);
        let mut regions = Vec::with_capacity(region_count.min(store.len() / 6 + 1));
        let mut pos = base + 4;
        for _ in 0..region_count {
            let mut axes = Vec::with_capacity(axis_count.min(store.len() / 6 + 1));
            for _ in 0..axis_count {
                axes.push(RegionAxis {
                    start: vs_f2dot14(store, pos)?,
                    peak: vs_f2dot14(store, pos + 2)?,
                    end: vs_f2dot14(store, pos + 4)?,
                });
                pos += 6;
            }
            regions.push(axes);
        }
        Ok(regions)
    }

    fn parse_item_data(store: &[u8], base: usize) -> R<Vec<u16>> {
        let _item_count = vs_u16(store, base)?;
        let _word_delta_count = vs_u16(store, base + 2)?;
        let region_index_count = usize::from(vs_u16(store, base + 4)?);
        let bytes = vs_slice(store, base + 6, region_index_count * 2)?;
        let mut out = Vec::with_capacity(region_index_count.min(bytes.len() / 2));
        for i in 0..region_index_count {
            out.push(u16::from_be_bytes([bytes[i * 2], bytes[i * 2 + 1]]));
        }
        Ok(out)
    }

    fn item_indices(&self, store_index: i64) -> &[u16] {
        if store_index < 0 {
            return &[];
        }
        self.item_region_indices
            .get(store_index as usize)
            .map_or(&[], Vec::as_slice)
    }

    pub fn region_count(&self, store_index: i64) -> usize {
        self.item_indices(store_index).len()
    }

    pub fn scalars(&self, store_index: i64, coords: Option<&[f64]>) -> Vec<f64> {
        self.item_indices(store_index)
            .iter()
            .map(|&index| self.region_scalar(self.regions.get(usize::from(index)), coords))
            .collect()
    }

    fn region_scalar(&self, region: Option<&Vec<RegionAxis>>, coords: Option<&[f64]>) -> f64 {
        let Some(region) = region else {
            return 0.0;
        };
        let mut scalar = 1.0f64;
        for (i, axis) in region.iter().enumerate() {
            let peak = axis.peak;
            if peak == 0.0 {
                continue;
            }
            let coord = coords.and_then(|c| c.get(i)).copied().unwrap_or(0.0);
            if coord == peak {
                continue;
            }
            let start = axis.start;
            let stop = axis.end;
            if start > peak || peak > stop || (start < 0.0 && stop > 0.0) {
                continue;
            }
            if coord < start || coord > stop {
                return 0.0;
            }
            scalar *= if coord < peak {
                (coord - start) / (peak - start)
            } else {
                (stop - coord) / (stop - peak)
            };
            if scalar == 0.0 {
                return 0.0;
            }
        }
        scalar
    }
}
