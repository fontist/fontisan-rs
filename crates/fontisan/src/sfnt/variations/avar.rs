//! `avar` (Axis Variations) segment maps, both version 1 and version 2
//! (ISO/IEC 14496-22:2026).
//!
//! Version 2 keeps version 1's per-axis piecewise-linear `SegmentMaps` and
//! appends offsets to a [`DeltaSetIndexMap`] (`axisIndexMap`) and an
//! [`ItemVariationStore`] (`varStore`): the store's deltas, evaluated at the
//! v1-mapped coordinates, are added to the normalized coordinates (step 3 of
//! the specification's processing). F2Dot14 values stay raw `i16` in the model,
//! exactly like the version 1 fields.

use crate::sfnt::colr::DeltaSetIndexMap;
use crate::sfnt::{Error, ErrorClass, cursor::Cursor};

/// avar version 1 segment maps; F2Dot14 values stay raw `i16`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Avar {
    pub version: (u16, u16),
    /// One `(from, to)` list per axis, in axis order.
    pub segment_maps: Vec<Vec<(i16, i16)>>,
    /// Version 2's `axisIndexMap` and `varStore`; `None` on a version 1 table.
    pub v2: Option<Avar2>,
}

/// The structures `avar` version 2 appends to the version 1 header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Avar2 {
    /// Maps fvar axis indices to outer/inner variation indices; absent when
    /// the offset is NULL.
    pub axis_index_map: Option<DeltaSetIndexMap>,
    /// Deltas added to the v1-mapped normalized coordinates (F2Dot14 units).
    pub var_store: Option<ItemVariationStore>,
}

/// One `ItemVariationData` subtable with its delta sets in memory. Each delta
/// set carries one raw delta per region in `region_indexes` (the same values
/// the table stores: 16.16-scaled by the region scalar, no F2Dot14 shift).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemVariationData {
    pub item_count: u16,
    pub word_delta_count: u16,
    pub region_indexes: Vec<u16>,
    /// `item_count` rows, each `region_indexes.len()` deltas.
    pub deltas: Vec<Vec<i32>>,
}

/// An `ItemVariationStore` parsed from a table. Regions are held as raw
/// F2Dot14 `(start, peak, end)` triples per axis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemVariationStore {
    pub format: u16,
    pub regions: Vec<Vec<(i16, i16, i16)>>,
    pub item_data: Vec<ItemVariationData>,
}

impl ItemVariationStore {
    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        let corrupt = |m: String| Error::new(ErrorClass::CorruptedTable, m);
        if data.is_empty() {
            return Ok(Self {
                format: 0,
                regions: Vec::new(),
                item_data: Vec::new(),
            });
        }
        let mut c = Cursor::new(data, 0);
        let format = c.u16()?;
        let region_list_offset = c.u32()? as usize;
        let data_count = usize::from(c.u16()?);
        let mut data_offsets = Vec::with_capacity(data_count.min(data.len() / 4));
        for i in 0..data_count {
            data_offsets.push(c.u32().map_err(|_| {
                corrupt(format!(
                    "ItemVariationStore itemVariationDataOffsets[{i}] is truncated"
                ))
            })? as usize);
        }
        // variationRegionList
        let mut reg = Cursor::new(data, region_list_offset);
        let axis_count = usize::from(reg.u16()?);
        let region_count = usize::from(reg.u16()?);
        if axis_count > 0 && region_count > data.len() / (axis_count * 6).max(1) {
            return Err(corrupt(format!(
                "ItemVariationStore region count {region_count} exceeds the table"
            )));
        }
        let mut regions = Vec::with_capacity(region_count.min(data.len() / 6));
        for _ in 0..region_count {
            let mut axes = Vec::with_capacity(axis_count);
            for _ in 0..axis_count {
                axes.push((reg.i16()?, reg.i16()?, reg.i16()?));
            }
            regions.push(axes);
        }
        let mut item_data = Vec::with_capacity(data_count.min(1024));
        for (di, offset) in data_offsets.iter().enumerate() {
            let mut d = Cursor::new(data, *offset);
            let item_count = d.u16()?;
            let word_delta_count = d.u16()?;
            let region_index_count = usize::from(d.u16()?);
            let mut region_indexes = Vec::with_capacity(region_index_count.min(data.len() / 2));
            for _ in 0..region_index_count {
                region_indexes.push(d.u16()?);
            }
            let long = word_delta_count & 0x8000 != 0;
            let word_count = usize::from(word_delta_count & 0x7FFF);
            if word_count > region_index_count {
                return Err(corrupt(format!(
                    "ItemVariationData[{di}] wordDeltaCount {word_count} exceeds regionIndexCount {region_index_count}"
                )));
            }
            let row_len = if long {
                region_index_count * 4
            } else {
                word_count * 2 + (region_index_count - word_count)
            };
            let needed = usize::from(item_count)
                .checked_mul(row_len)
                .ok_or_else(|| corrupt("ItemVariationData delta sets overflow".into()))?;
            let pos = data.len() - d.rest().len();
            if needed > data.len().saturating_sub(pos) {
                return Err(corrupt(format!(
                    "ItemVariationData[{di}] delta sets are truncated"
                )));
            }
            let mut deltas = Vec::with_capacity(usize::from(item_count).min(1024));
            for _ in 0..item_count {
                let mut row = Vec::with_capacity(region_index_count);
                for k in 0..region_index_count {
                    let v = if long {
                        d.i32()?
                    } else if k < word_count {
                        i32::from(d.i16()?)
                    } else {
                        i32::from(d.u8()? as i8)
                    };
                    row.push(v);
                }
                deltas.push(row);
            }
            item_data.push(ItemVariationData {
                item_count,
                word_delta_count,
                region_indexes,
                deltas,
            });
        }
        Ok(Self {
            format,
            regions,
            item_data,
        })
    }

    /// Scalar of region `region_index` at raw F2Dot14 `coords`, in 0..=1.
    fn region_scalar(&self, region_index: usize, coords: &[i16]) -> f64 {
        let Some(region) = self.regions.get(region_index) else {
            return 0.0;
        };
        let mut scalar = 1.0f64;
        for (i, &(start, peak, end)) in region.iter().enumerate() {
            if peak == 0 {
                continue;
            }
            let coord = coords.get(i).copied().unwrap_or(0);
            if coord == peak {
                continue;
            }
            if start > peak || peak > end || (start < 0 && end > 0) {
                continue;
            }
            if coord < start || coord > end {
                return 0.0;
            }
            scalar *= if coord < peak {
                f64::from(coord - start) / f64::from(peak - start)
            } else {
                f64::from(end - coord) / f64::from(end - peak)
            };
        }
        scalar
    }

    /// Delta for `(outer, inner)` at raw F2Dot14 `coords`, in the store's raw
    /// delta units (F2Dot14 for avar2, font units for HVAR/MVAR-like targets).
    pub fn compute_delta(&self, outer: u16, inner: u16, coords: &[i16]) -> f64 {
        let Some(data) = self.item_data.get(outer as usize) else {
            return 0.0;
        };
        let Some(row) = data.deltas.get(inner as usize) else {
            return 0.0;
        };
        let mut sum = 0.0f64;
        for (region, delta) in data.region_indexes.iter().zip(row) {
            let scalar = self.region_scalar(usize::from(*region), coords);
            if scalar != 0.0 {
                sum += scalar * f64::from(*delta);
            }
        }
        sum
    }
}

impl Avar {
    /// Parses an `avar` table (version 1 or 2) from raw bytes.
    pub fn parse_bytes(data: &[u8]) -> Result<Self, Error> {
        Self::parse(data)
    }

    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut c = Cursor::new(data, 0);
        let version = (c.u16()?, c.u16()?);
        c.u16()?; // reserved
        let axis_count = c.u16()?;
        let mut segment_maps = Vec::with_capacity(usize::from(axis_count));
        for _ in 0..axis_count {
            let n = c.u16()?;
            let mut map = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                map.push((c.i16()?, c.i16()?));
            }
            segment_maps.push(map);
        }
        let v2 = if version.0 >= 2 {
            // Two Offset32 fields follow the segment maps; a zero offset is
            // NULL (the structure is absent).
            let map_offset = c.u32()? as usize;
            let store_offset = c.u32()? as usize;
            let axis_index_map = if map_offset != 0 {
                let offset = u32::try_from(map_offset).map_err(|_| {
                    Error::new(
                        ErrorClass::CorruptedTable,
                        format!("avar axisIndexMap offset {map_offset} is past the table"),
                    )
                })?;
                Some(DeltaSetIndexMap::parse(data, offset)?)
            } else {
                None
            };
            let var_store = if store_offset != 0 {
                let s = data.get(store_offset..).ok_or_else(|| {
                    Error::new(
                        ErrorClass::CorruptedTable,
                        format!("avar varStore offset {store_offset} is past the table"),
                    )
                })?;
                Some(ItemVariationStore::parse(s)?)
            } else {
                None
            };
            Some(Avar2 {
                axis_index_map,
                var_store,
            })
        } else {
            None
        };
        Ok(Self {
            version,
            segment_maps,
            v2,
        })
    }

    pub fn major_version(&self) -> u16 {
        self.version.0
    }

    /// Applies version 2 step 3 to raw F2Dot14 normalized coordinates
    /// (`-1.0..=1.0` as `i16`, i.e. -16384..=16384). Version 1 tables leave
    /// the coordinates unchanged. The delta is rounded to the nearest integer
    /// in 2.14 units and the result is clamped to the normalized range, as
    /// the specification's algorithm does.
    pub fn apply_v2(&self, coords: &mut [i16]) {
        let Some(v2) = &self.v2 else {
            return;
        };
        let Some(store) = &v2.var_store else {
            return;
        };
        let input = coords.to_vec();
        let mut out = Vec::with_capacity(input.len());
        for (i, &raw) in input.iter().enumerate() {
            let (outer, inner) = match &v2.axis_index_map {
                Some(map) => match map.map(i as u32) {
                    Some((outer, inner)) => (outer as u16, inner as u16),
                    None => ((i >> 16) as u16, i as u16),
                },
                None => (0, i as u16),
            };
            let delta = store.compute_delta(outer, inner, &input);
            // `delta` is in raw 2.14 units (e.g. 16384 for 1.0).
            let rounded = if delta >= 0.0 {
                (delta + 0.5) as i64
            } else {
                (delta - 0.5) as i64
            };
            let v = i64::from(raw) + rounded;
            out.push(v.clamp(-16384, 16384) as i16);
        }
        coords.copy_from_slice(&out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal avar v2 table: 1 axis, identity segment map, a
    /// DeltaSetIndexMap mapping axis 0 -> (0, 0), and a store with one
    /// region peaking at wght=1 adding +0.25 (4096 in 2.14 units).
    fn avar2_fixture() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend(2u16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend(0u16.to_be_bytes()); // reserved
        d.extend(1u16.to_be_bytes()); // axis count
        // segment map: (-1,-1), (0,0), (1,1)
        d.extend(3u16.to_be_bytes());
        for (from, to) in [(-16384i16, -16384i16), (0, 0), (16384, 16384)] {
            d.extend(from.to_be_bytes());
            d.extend(to.to_be_bytes());
        }
        let map_off_pos = d.len();
        d.extend(0u32.to_be_bytes());
        d.extend(0u32.to_be_bytes());
        let map_off = d.len();
        // DeltaSetIndexMap format 0, entryFormat 0 (1-byte entries, 1-bit inner),
        // mapCount 1, entry 0 -> outer 0, inner 0.
        d.extend([0u8, 0u8]);
        d.extend(1u16.to_be_bytes());
        d.push(0u8);
        let store_off = d.len();
        // ItemVariationStore format 1, region list at +12? header: format(2),
        // regionListOffset(4), dataCount(2), dataOffsets[1](4) = 12 bytes.
        let mut store = Vec::new();
        store.extend(1u16.to_be_bytes());
        store.extend(12u32.to_be_bytes());
        store.extend(1u16.to_be_bytes());
        let data_off_pos = store.len();
        store.extend(0u32.to_be_bytes());
        // region list: axisCount 1, regionCount 1, region: (0, 16384, 16384)
        store.extend(1u16.to_be_bytes());
        store.extend(1u16.to_be_bytes());
        store.extend(0i16.to_be_bytes());
        store.extend(16384i16.to_be_bytes());
        store.extend(16384i16.to_be_bytes());
        let data_off = store.len();
        // ItemVariationData: itemCount 1, wordDeltaCount 1, regionIndexCount 1,
        // regionIndexes [0], delta i16 = 4096
        store.extend(1u16.to_be_bytes());
        store.extend(1u16.to_be_bytes());
        store.extend(1u16.to_be_bytes());
        store.extend(0u16.to_be_bytes());
        store.extend(4096i16.to_be_bytes());
        store[data_off_pos..data_off_pos + 4].copy_from_slice(&(data_off as u32).to_be_bytes());
        d[map_off_pos..map_off_pos + 4].copy_from_slice(&(map_off as u32).to_be_bytes());
        d[map_off_pos + 4..map_off_pos + 8].copy_from_slice(&(store_off as u32).to_be_bytes());
        d.extend(store);
        d
    }

    #[test]
    fn parses_avar2_and_applies_the_store_delta() {
        let a = Avar::parse(&avar2_fixture()).unwrap();
        assert_eq!(a.version, (2, 0));
        assert_eq!(a.segment_maps.len(), 1);
        let v2 = a.v2.as_ref().unwrap();
        assert!(v2.axis_index_map.is_some());
        assert!(v2.var_store.is_some());
        // At the top of the axis the +0.25 delta is clamped to the
        // normalized range [-1, 1].
        let mut coords = [16384i16];
        a.apply_v2(&mut coords);
        assert_eq!(coords, [16384]);
        // At the default location the region scalar is 0.
        let mut coords = [0i16];
        a.apply_v2(&mut coords);
        assert_eq!(coords, [0]);
        // Half way up the region: region scalar 0.5, so +0.5 * 4096 = 2048.
        let mut coords = [8192i16];
        a.apply_v2(&mut coords);
        assert_eq!(coords, [8192 + 2048]);
        // A negative coordinate keeps the delta scaled by the region.
        let mut coords = [-8192i16];
        a.apply_v2(&mut coords);
        assert_eq!(coords, [-8192]);
    }

    #[test]
    fn v1_tables_have_no_v2_data_and_leave_coords_alone() {
        let mut d = Vec::new();
        d.extend(1u16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        let a = Avar::parse(&d).unwrap();
        assert!(a.v2.is_none());
        let mut coords = [1234i16];
        a.apply_v2(&mut coords);
        assert_eq!(coords, [1234]);
    }

    #[test]
    fn delta_set_index_map_uses_the_last_entry_past_map_count() {
        let mut d = vec![0u8, 0u8];
        d.extend(2u16.to_be_bytes()); // mapCount 2, entry size 1, inner bits 1
        d.extend([0b0000_0010u8, 0b0000_0101u8]); // (1,0), (2,1)
        let m = DeltaSetIndexMap::parse(&d, 0).unwrap();
        assert_eq!(m.map(0), Some((1, 0)));
        assert_eq!(m.map(1), Some((2, 1)));
        assert_eq!(m.map(99), Some((2, 1)));
        // format 1: 32-bit count
        let mut d = vec![1u8, 0x10u8]; // entryFormat: 2-byte entries, 1-bit inner
        d.extend(2u32.to_be_bytes());
        d.extend([0x00, 0x03, 0x00, 0x04]); // (1,1), (2,0)
        let m = DeltaSetIndexMap::parse(&d, 0).unwrap();
        assert_eq!(m.map(0), Some((1, 1)));
        assert_eq!(m.map(1), Some((2, 0)));
    }
}
