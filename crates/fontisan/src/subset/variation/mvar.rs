//! `Variation::Subsetting::MvarTable`: MVAR store region pruning.

use super::super::SubsetError;
use super::axis::AxisSelection;
use super::store::ItemVariationStore;
use super::{corrupted, push_u16, push_u32, slice, slice_from, subsetting, u16_at, u32_at};

const HEADER_SIZE: usize = 12;

pub(crate) struct MvarTable<'a> {
    pub raw: &'a [u8],
    pub version: u32,
    pub reserved: u16,
    pub value_record_size: u16,
    pub value_record_count: u16,
    pub item_variation_store_offset: u16,
}

impl<'a> MvarTable<'a> {
    pub fn new(raw: &'a [u8]) -> Result<Self, SubsetError> {
        if raw.len() < HEADER_SIZE {
            return Err(corrupted("MVAR", "table shorter than header"));
        }
        Ok(Self {
            raw,
            version: u32_at(raw, 0).unwrap(),
            reserved: u16_at(raw, 4).unwrap(),
            value_record_size: u16_at(raw, 6).unwrap(),
            value_record_count: u16_at(raw, 8).unwrap(),
            item_variation_store_offset: u16_at(raw, 10).unwrap(),
        })
    }

    fn value_records_bytes(&self) -> Result<&'a [u8], SubsetError> {
        let size = usize::from(self.value_record_count) * usize::from(self.value_record_size);
        let bytes = slice(self.raw, HEADER_SIZE, size);
        if bytes.len() < size {
            return Err(corrupted("MVAR", "value records truncated"));
        }
        Ok(bytes)
    }

    pub fn subset(&self, axis_selection: Option<&AxisSelection>) -> Result<Vec<u8>, SubsetError> {
        let Some(selection) = axis_selection else {
            return Ok(self.raw.to_vec());
        };
        if selection.identity_axes() || self.item_variation_store_offset == 0 {
            return Ok(self.raw.to_vec());
        }
        let store = ItemVariationStore::parse(slice_from(
            self.raw,
            usize::from(self.item_variation_store_offset),
        ))?;
        let pruned = store.prune_axes(selection)?;
        let records = self.value_records_bytes()?;
        let new_offset = HEADER_SIZE + records.len();
        if new_offset > 0xFFFF {
            return Err(subsetting("MVAR value records exceed Offset16 range"));
        }
        let mut out = Vec::new();
        push_u32(&mut out, self.version);
        push_u16(&mut out, self.reserved);
        push_u16(&mut out, self.value_record_size);
        push_u16(&mut out, self.value_record_count);
        push_u16(&mut out, new_offset as u16);
        out.extend_from_slice(records);
        out.extend_from_slice(&pruned);
        Ok(out)
    }

    pub fn simplify_regions(&self, threshold: f64) -> Result<(Vec<u8>, usize), SubsetError> {
        if self.item_variation_store_offset == 0 {
            return Ok((self.raw.to_vec(), 0));
        }
        let store = ItemVariationStore::parse(slice_from(
            self.raw,
            usize::from(self.item_variation_store_offset),
        ))?;
        let (new_store, dropped) = store.simplify_regions(threshold)?;
        if dropped == 0 {
            return Ok((self.raw.to_vec(), 0));
        }
        let records = self.value_records_bytes()?;
        let new_offset = HEADER_SIZE + records.len();
        if new_offset > 0xFFFF {
            return Err(subsetting("MVAR value records exceed Offset16 range"));
        }
        let mut out = Vec::new();
        push_u32(&mut out, self.version);
        push_u16(&mut out, self.reserved);
        push_u16(&mut out, self.value_record_size);
        push_u16(&mut out, self.value_record_count);
        push_u16(&mut out, new_offset as u16);
        out.extend_from_slice(records);
        out.extend_from_slice(&new_store);
        Ok((out, dropped))
    }
}
