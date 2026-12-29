//! `Variation::Subsetting::ItemVariationStore` (HVAR, VVAR, MVAR, CFF2).

use std::collections::HashMap;

use super::super::SubsetError;
use super::axis::AxisSelection;
use super::{
    corrupted, i16_vec, push_i16, push_u16, push_u32, slice, subsetting, u16_at, u16_vec, u32_at,
};

const LONG_WORDS: u16 = 0x8000;
const WORD_COUNT_MASK: u16 = 0x7FFF;

#[derive(Clone, Debug)]
pub(crate) struct ItemData {
    pub item_count: usize,
    pub word_delta_count: u16,
    pub region_indices: Vec<usize>,
    pub delta_rows: Vec<Vec<i64>>,
}

impl ItemData {
    pub fn long_words(&self) -> bool {
        self.word_delta_count & LONG_WORDS != 0
    }

    pub fn word_count(&self) -> usize {
        usize::from(self.word_delta_count & WORD_COUNT_MASK)
    }

    pub fn prune_regions(&self, region_map: &[Option<usize>]) -> Self {
        let word_count = self.word_count();
        let mut high: Vec<(usize, usize)> = Vec::new();
        let mut low: Vec<(usize, usize)> = Vec::new();
        for (pos, &region_index) in self.region_indices.iter().enumerate() {
            let new_index = region_map.get(region_index).copied().flatten();
            let Some(new_index) = new_index else {
                continue;
            };
            if pos < word_count {
                high.push((pos, new_index));
            } else {
                low.push((pos, new_index));
            }
        }
        let new_word_count = high.len();
        let mut ordered = high;
        ordered.extend(low);
        let positions: Vec<usize> = ordered.iter().map(|p| p.0).collect();
        let new_indices: Vec<usize> = ordered.iter().map(|p| p.1).collect();
        let new_rows: Vec<Vec<i64>> = self
            .delta_rows
            .iter()
            .map(|row| {
                positions
                    .iter()
                    .map(|&p| row.get(p).copied().unwrap_or(0))
                    .collect()
            })
            .collect();
        let new_header = (if self.long_words() { LONG_WORDS } else { 0 }) | (new_word_count as u16);
        Self {
            item_count: self.item_count,
            word_delta_count: new_header,
            region_indices: new_indices,
            delta_rows: new_rows,
        }
    }

    pub fn to_binary(&self) -> Vec<u8> {
        let mut out = Vec::new();
        push_u16(&mut out, self.item_count as u16);
        push_u16(&mut out, self.word_delta_count);
        push_u16(&mut out, self.region_indices.len() as u16);
        for &index in &self.region_indices {
            push_u16(&mut out, index as u16);
        }
        for row in &self.delta_rows {
            out.extend_from_slice(&self.encode_row(row));
        }
        out
    }

    fn encode_row(&self, row: &[i64]) -> Vec<u8> {
        if self.region_indices.is_empty() {
            return Vec::new();
        }
        let count = self.word_count();
        let long = self.long_words();
        let mut bytes = Vec::new();
        for (index, &value) in row.iter().enumerate() {
            if index < count {
                if long {
                    bytes.extend_from_slice(&(value as i32).to_be_bytes());
                } else {
                    bytes.extend_from_slice(&(value as i16).to_be_bytes());
                }
            } else if long {
                bytes.extend_from_slice(&(value as i16).to_be_bytes());
            } else {
                bytes.push(value as u8);
            }
        }
        bytes
    }
}

pub(crate) struct ItemVariationStore {
    pub raw: Vec<u8>,
    pub axis_count: usize,
    pub regions: Vec<Vec<[i16; 3]>>,
    pub item_data: Vec<ItemData>,
}

impl ItemVariationStore {
    pub fn parse(raw: &[u8]) -> Result<Self, SubsetError> {
        if raw.len() < 8 {
            return Err(corrupted("ItemVariationStore", "store header truncated"));
        }
        let format = u16_at(raw, 0).unwrap();
        let region_list_offset = u32_at(raw, 2).unwrap() as usize;
        let data_count = usize::from(u16_at(raw, 6).unwrap());
        if format != 1 {
            return Err(corrupted(
                "ItemVariationStore",
                format!("unsupported format {format}"),
            ));
        }
        let header_size = 8 + data_count * 4;
        if raw.len() < header_size {
            return Err(corrupted("ItemVariationStore", "data offsets truncated"));
        }
        let data_offsets: Vec<usize> = slice(raw, 8, data_count * 4)
            .chunks_exact(4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
            .collect();
        let (axis_count, regions) = Self::parse_region_list(raw, region_list_offset)?;
        let region_list_end = region_list_offset + 4 + regions.len() * axis_count * 6;
        let mut item_data = Vec::new();
        let mut extent = header_size.max(region_list_end);
        for offset in data_offsets {
            let (data, data_end) = Self::parse_item_data(raw, offset)?;
            item_data.push(data);
            if data_end > extent {
                extent = data_end;
            }
        }
        if extent > raw.len() {
            return Err(corrupted("ItemVariationStore", "store runs past its data"));
        }
        Ok(Self {
            raw: raw[..extent].to_vec(),
            axis_count,
            regions,
            item_data,
        })
    }

    #[allow(clippy::type_complexity)]
    fn parse_region_list(
        bytes: &[u8],
        offset: usize,
    ) -> Result<(usize, Vec<Vec<[i16; 3]>>), SubsetError> {
        if offset + 4 > bytes.len() {
            return Err(corrupted("ItemVariationStore", "region list truncated"));
        }
        let axis_count = usize::from(u16_at(bytes, offset).unwrap());
        let region_count = usize::from(u16_at(bytes, offset + 2).unwrap());
        let region_bytes = region_count * axis_count * 6;
        if offset + 4 + region_bytes > bytes.len() {
            return Err(corrupted("ItemVariationStore", "region records truncated"));
        }
        if axis_count == 0 {
            return Err(SubsetError::new("ArgumentError", "invalid slice size"));
        }
        let values = i16_vec(slice(bytes, offset + 4, region_bytes));
        let mut regions = Vec::with_capacity(region_count);
        for chunk in values.chunks(axis_count * 3) {
            let mut region = Vec::with_capacity(axis_count);
            for triple in chunk.chunks(3) {
                region.push([triple[0], triple[1], triple[2]]);
            }
            regions.push(region);
        }
        Ok((axis_count, regions))
    }

    fn parse_item_data(bytes: &[u8], offset: usize) -> Result<(ItemData, usize), SubsetError> {
        if offset + 6 > bytes.len() {
            return Err(corrupted(
                "ItemVariationStore",
                "item variation data truncated",
            ));
        }
        let item_count = usize::from(u16_at(bytes, offset).unwrap());
        let word_delta_count = u16_at(bytes, offset + 2).unwrap();
        let region_index_count = usize::from(u16_at(bytes, offset + 4).unwrap());
        let mut pos = offset + 6;
        if pos + region_index_count * 2 > bytes.len() {
            return Err(corrupted("ItemVariationStore", "region indexes truncated"));
        }
        let region_indices: Vec<usize> = u16_vec(slice(bytes, pos, region_index_count * 2))
            .into_iter()
            .map(usize::from)
            .collect();
        pos += region_index_count * 2;
        let long_words = word_delta_count & LONG_WORDS != 0;
        let word_count = usize::from(word_delta_count & WORD_COUNT_MASK);
        if word_count > region_index_count {
            return Err(corrupted(
                "ItemVariationStore",
                "word delta count exceeds region index count",
            ));
        }
        let big = if long_words { 4 } else { 2 };
        let small = if long_words { 2 } else { 1 };
        let word_bytes = word_count * big;
        let small_count = region_index_count - word_count;
        let small_bytes = small_count * small;
        let row_size = word_bytes + small_bytes;
        if pos + item_count * row_size > bytes.len() {
            return Err(corrupted("ItemVariationStore", "delta sets truncated"));
        }
        let mut rows = Vec::with_capacity(item_count);
        for i in 0..item_count {
            let row_start = pos + i * row_size;
            let mut row = Vec::with_capacity(region_index_count);
            if word_count > 0 {
                let raw = slice(bytes, row_start, word_bytes);
                if long_words {
                    for c in raw.chunks_exact(4) {
                        row.push(i64::from(i32::from_be_bytes([c[0], c[1], c[2], c[3]])));
                    }
                } else {
                    for c in raw.chunks_exact(2) {
                        row.push(i64::from(i16::from_be_bytes([c[0], c[1]])));
                    }
                }
            }
            if small_count > 0 {
                let raw = slice(bytes, row_start + word_bytes, small_bytes);
                if long_words {
                    for c in raw.chunks_exact(2) {
                        row.push(i64::from(i16::from_be_bytes([c[0], c[1]])));
                    }
                } else {
                    for &c in raw {
                        row.push(i64::from(c as i8));
                    }
                }
            }
            rows.push(row);
        }
        Ok((
            ItemData {
                item_count,
                word_delta_count,
                region_indices,
                delta_rows: rows,
            },
            pos + item_count * row_size,
        ))
    }

    pub fn to_binary(&self) -> Vec<u8> {
        Self::build(&self.regions, &self.item_data, Some(self.axis_count))
    }

    pub fn prune_axes(&self, selection: &AxisSelection) -> Result<Vec<u8>, SubsetError> {
        if selection.identity_axes() {
            return Ok(self.raw.clone());
        }
        if selection.old_axis_count != self.axis_count {
            return Err(corrupted(
                "ItemVariationStore",
                format!(
                    "region axis count {} does not match fvar axis count {}",
                    self.axis_count, selection.old_axis_count
                ),
            ));
        }
        let mut region_map: Vec<Option<usize>> = Vec::new();
        let mut new_regions = Vec::new();
        for region in &self.regions {
            match selection.project_region(region) {
                None => region_map.push(None),
                Some(projected) => {
                    region_map.push(Some(new_regions.len()));
                    new_regions.push(projected);
                }
            }
        }
        let new_item_data: Vec<ItemData> = self
            .item_data
            .iter()
            .map(|data| data.prune_regions(&region_map))
            .collect();
        Ok(Self::build(
            &new_regions,
            &new_item_data,
            Some(selection.new_axis_count()),
        ))
    }

    #[allow(clippy::type_complexity)]
    pub fn prune_items(
        &self,
        used_pairs: &[(usize, usize)],
    ) -> (Vec<u8>, HashMap<(usize, usize), (usize, usize)>) {
        let mut grouped: HashMap<usize, Vec<usize>> = HashMap::new();
        for &(outer, inner) in used_pairs {
            grouped.entry(outer).or_default().push(inner);
        }
        let mut new_item_data: Vec<ItemData> = Vec::new();
        let mut outer_map: HashMap<usize, usize> = HashMap::new();
        let mut inner_maps: HashMap<usize, HashMap<usize, usize>> = HashMap::new();
        for (old_outer, data) in self.item_data.iter().enumerate() {
            let Some(inners) = grouped.get(&old_outer) else {
                continue;
            };
            if inners.is_empty() {
                continue;
            }
            let mut sorted = inners.clone();
            sorted.sort_unstable();
            sorted.dedup();
            let new_outer = new_item_data.len();
            outer_map.insert(old_outer, new_outer);
            let mut inner_map = HashMap::new();
            for (new_inner, &old_inner) in sorted.iter().enumerate() {
                inner_map.insert(old_inner, new_inner);
            }
            inner_maps.insert(old_outer, inner_map);
            let rows: Vec<Vec<i64>> = sorted
                .iter()
                .map(|inner| data.delta_rows.get(*inner).cloned().unwrap_or_default())
                .collect();
            new_item_data.push(ItemData {
                item_count: sorted.len(),
                word_delta_count: data.word_delta_count,
                region_indices: data.region_indices.clone(),
                delta_rows: rows,
            });
        }
        let mut remap = HashMap::new();
        for &(old_outer, old_inner) in used_pairs {
            let Some(&new_outer) = outer_map.get(&old_outer) else {
                continue;
            };
            let Some(&new_inner) = inner_maps.get(&old_outer).and_then(|m| m.get(&old_inner))
            else {
                continue;
            };
            remap.insert((old_outer, old_inner), (new_outer, new_inner));
        }
        let bytes = Self::build(&self.regions, &new_item_data, Some(self.axis_count));
        (bytes, remap)
    }

    pub fn simplify_regions(&self, threshold: f64) -> Result<(Vec<u8>, usize), SubsetError> {
        let mut representatives: Vec<Vec<[i16; 3]>> = Vec::new();
        let mut region_map: Vec<usize> = Vec::new();
        for region in &self.regions {
            let mut matched = None;
            for (i, rep) in representatives.iter().enumerate() {
                if Self::regions_similar(region, rep, threshold) {
                    matched = Some(i);
                    break;
                }
            }
            match matched {
                Some(i) => region_map.push(i),
                None => {
                    region_map.push(representatives.len());
                    representatives.push(region.clone());
                }
            }
        }
        let dropped = self.regions.len() - representatives.len();
        if dropped == 0 {
            return Ok((self.raw.clone(), 0));
        }
        let mut new_item_data = Vec::with_capacity(self.item_data.len());
        for data in &self.item_data {
            new_item_data.push(Self::consolidate_regions(data, &region_map)?);
        }
        let bytes = Self::build(&representatives, &new_item_data, Some(self.axis_count));
        Ok((bytes, dropped))
    }

    pub fn regions_similar(left: &[[i16; 3]], right: &[[i16; 3]], threshold: f64) -> bool {
        if left.len() != right.len() {
            return false;
        }
        left.iter().zip(right).all(|(l, r)| {
            let close = |a: i16, b: i16| (f64::from(a) - f64::from(b)).abs() / 16384.0 <= threshold;
            close(l[0], r[0]) && close(l[1], r[1]) && close(l[2], r[2])
        })
    }

    fn consolidate_regions(data: &ItemData, region_map: &[usize]) -> Result<ItemData, SubsetError> {
        let mut order: Vec<usize> = Vec::new();
        let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
        for (position, &region_index) in data.region_indices.iter().enumerate() {
            let new_index = region_map.get(region_index).copied().unwrap_or(0);
            if let Some(group) = groups.iter_mut().find(|g| g.0 == new_index) {
                group.1.push(position);
            } else {
                order.push(new_index);
                groups.push((new_index, vec![position]));
            }
        }
        let rows: Vec<Vec<i64>> = data
            .delta_rows
            .iter()
            .map(|row| {
                order
                    .iter()
                    .map(|new_index| {
                        groups
                            .iter()
                            .find(|g| g.0 == *new_index)
                            .map(|g| {
                                g.1.iter()
                                    .map(|&pos| row.get(pos).copied().unwrap_or(0))
                                    .sum::<i64>()
                            })
                            .unwrap_or(0)
                    })
                    .collect()
            })
            .collect();
        let max_abs = rows
            .iter()
            .flat_map(|r| r.iter())
            .map(|v| v.abs())
            .max()
            .unwrap_or(0);
        let long_words = max_abs > 32767;
        if long_words && max_abs > 2_147_483_647 {
            return Err(subsetting("Merged variation delta exceeds int32 range"));
        }
        let word_delta_count = (if long_words { LONG_WORDS } else { 0 }) | (order.len() as u16);
        Ok(ItemData {
            item_count: data.item_count,
            word_delta_count,
            region_indices: order,
            delta_rows: rows,
        })
    }

    pub fn build(
        regions: &[Vec<[i16; 3]>],
        item_data: &[ItemData],
        axis_count: Option<usize>,
    ) -> Vec<u8> {
        let axis_count =
            axis_count.unwrap_or_else(|| regions.first().map(|r| r.len()).unwrap_or(0));
        let mut region_bytes = Vec::new();
        push_u16(&mut region_bytes, axis_count as u16);
        push_u16(&mut region_bytes, regions.len() as u16);
        for region in regions {
            for triple in region {
                push_i16(&mut region_bytes, triple[0]);
                push_i16(&mut region_bytes, triple[1]);
                push_i16(&mut region_bytes, triple[2]);
            }
        }
        let data_bytes: Vec<Vec<u8>> = item_data.iter().map(ItemData::to_binary).collect();
        let header_size = 8 + data_bytes.len() * 4;
        let region_list_offset = header_size;
        let mut pos = region_list_offset + region_bytes.len();
        let mut offsets = Vec::with_capacity(data_bytes.len());
        for bytes in &data_bytes {
            offsets.push(pos);
            pos += bytes.len();
        }
        let mut out = Vec::new();
        push_u16(&mut out, 1);
        push_u32(&mut out, region_list_offset as u32);
        push_u16(&mut out, data_bytes.len() as u16);
        for offset in offsets {
            push_u32(&mut out, offset as u32);
        }
        out.extend_from_slice(&region_bytes);
        for bytes in data_bytes {
            out.extend_from_slice(&bytes);
        }
        out
    }
}
