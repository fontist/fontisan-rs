//! `Variation::Subsetting::AvarTable`: per-axis segment-map pruning.

use super::super::SubsetError;
use super::{corrupted, push_u16, slice, subsetting, u16_at};

pub(crate) struct AvarTable<'a> {
    pub raw: &'a [u8],
    pub major_version: u16,
    pub minor_version: u16,
    pub reserved: u16,
    pub axis_count: u16,
}

const HEADER_SIZE: usize = 8;

impl<'a> AvarTable<'a> {
    pub fn new(raw: &'a [u8]) -> Result<Self, SubsetError> {
        if raw.len() < HEADER_SIZE {
            return Err(corrupted("avar", "table shorter than header"));
        }
        Ok(Self {
            raw,
            major_version: u16_at(raw, 0).unwrap(),
            minor_version: u16_at(raw, 2).unwrap(),
            reserved: u16_at(raw, 4).unwrap(),
            axis_count: u16_at(raw, 6).unwrap(),
        })
    }

    fn axis_segment_bytes(&self) -> Vec<Vec<u8>> {
        let mut maps = Vec::new();
        let mut pos = HEADER_SIZE;
        for _ in 0..usize::from(self.axis_count) {
            let start = pos;
            let count = u16_at(self.raw, pos);
            pos += 2 + usize::from(count.unwrap_or(0)) * 4;
            maps.push(slice(self.raw, start, pos - start).to_vec());
        }
        maps
    }

    pub fn subset_axes(&self, keep_indices: &[usize]) -> Result<Vec<u8>, SubsetError> {
        let mut keep = keep_indices.to_vec();
        keep.sort_unstable();
        keep.dedup();
        let all: Vec<usize> = (0..usize::from(self.axis_count)).collect();
        if keep == all {
            return Ok(self.raw.to_vec());
        }
        if self.major_version != 1 {
            return Err(subsetting(format!(
                "Cannot prune avar version {}.{}",
                self.major_version, self.minor_version
            )));
        }
        if keep.is_empty() {
            return Err(subsetting("Cannot subset avar to zero axes"));
        }
        let maps = self.axis_segment_bytes();
        let mut out = Vec::new();
        for v in [
            self.major_version,
            self.minor_version,
            self.reserved,
            keep.len() as u16,
        ] {
            push_u16(&mut out, v);
        }
        for &i in &keep {
            if let Some(m) = maps.get(i) {
                out.extend_from_slice(m);
            }
        }
        Ok(out)
    }
}
