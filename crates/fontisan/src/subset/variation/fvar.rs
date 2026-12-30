//! `Variation::Subsetting::FvarTable`: axis pruning writer for fvar.

use super::super::SubsetError;
use super::{corrupted, push_u16, slice, subsetting, u16_at};

pub(crate) struct FvarTable<'a> {
    pub raw: &'a [u8],
    pub major_version: u16,
    pub minor_version: u16,
    pub axes_array_offset: u16,
    pub reserved: u16,
    pub axis_count: u16,
    pub axis_size: u16,
    pub instance_count: u16,
    pub instance_size: u16,
}

const HEADER_SIZE: usize = 16;
const COORDINATE_SIZE: usize = 4;
const INSTANCE_HEADER_SIZE: usize = 4;

impl<'a> FvarTable<'a> {
    pub fn new(raw: &'a [u8]) -> Result<Self, SubsetError> {
        if raw.len() < HEADER_SIZE {
            return Err(corrupted("fvar", "table shorter than header"));
        }
        let u = |i: usize| u16_at(raw, 2 * i).unwrap_or(0);
        Ok(Self {
            raw,
            major_version: u(0),
            minor_version: u(1),
            axes_array_offset: u(2),
            reserved: u(3),
            axis_count: u(4),
            axis_size: u(5),
            instance_count: u(6),
            instance_size: u(7),
        })
    }

    fn axis_record(&self, i: usize) -> &'a [u8] {
        let offset = usize::from(self.axes_array_offset) + i * usize::from(self.axis_size);
        slice(self.raw, offset, usize::from(self.axis_size))
    }

    pub fn axis_tags(&self) -> Vec<Vec<u8>> {
        (0..usize::from(self.axis_count))
            .map(|i| {
                let offset = usize::from(self.axes_array_offset) + i * usize::from(self.axis_size);
                slice(self.raw, offset, 4).to_vec()
            })
            .collect()
    }

    pub fn axis_name_ids(&self) -> Vec<u16> {
        if self.axis_size < 20 {
            return Vec::new();
        }
        (0..usize::from(self.axis_count))
            .filter_map(|i| {
                let offset =
                    usize::from(self.axes_array_offset) + i * usize::from(self.axis_size) + 18;
                u16_at(self.raw, offset)
            })
            .collect()
    }

    pub fn instance_name_ids(&self) -> Vec<u16> {
        let axes_end = usize::from(self.axes_array_offset)
            + usize::from(self.axis_count) * usize::from(self.axis_size);
        let coords_bytes = INSTANCE_HEADER_SIZE + usize::from(self.axis_count) * COORDINATE_SIZE;
        let mut ids = Vec::new();
        for i in 0..usize::from(self.instance_count) {
            let start = axes_end + i * usize::from(self.instance_size);
            let record = slice(self.raw, start, usize::from(self.instance_size));
            if record.len() < INSTANCE_HEADER_SIZE {
                continue;
            }
            if let Some(v) = u16_at(record, 0) {
                ids.push(v);
            }
            if usize::from(self.instance_size) >= coords_bytes + 2 {
                if let Some(v) = u16_at(record, coords_bytes) {
                    ids.push(v);
                }
            }
        }
        let mut uniq = Vec::new();
        for id in ids {
            if !uniq.contains(&id) {
                uniq.push(id);
            }
        }
        uniq
    }

    /// Retain only the axes at `keep_indices`, in source order.
    pub fn subset_axes(&self, keep_indices: &[usize]) -> Result<Vec<u8>, SubsetError> {
        let mut keep: Vec<usize> = keep_indices.to_vec();
        keep.sort_unstable();
        keep.dedup();
        let all: Vec<usize> = (0..usize::from(self.axis_count)).collect();
        if keep == all {
            return Ok(self.raw.to_vec());
        }
        if keep.is_empty() {
            return Err(subsetting("Cannot subset fvar to zero axes"));
        }

        let mut axes_bytes = Vec::new();
        for &i in &keep {
            axes_bytes.extend_from_slice(self.axis_record(i));
        }

        let new_instance_size = i64::from(self.instance_size)
            - ((usize::from(self.axis_count) - keep.len()) as i64) * 4;
        let axes_end = usize::from(self.axes_array_offset)
            + usize::from(self.axis_count) * usize::from(self.axis_size);
        let instances_end =
            axes_end + usize::from(self.instance_count) * usize::from(self.instance_size);
        if instances_end > self.raw.len() {
            return Err(corrupted("fvar", "instance records run past the table"));
        }
        let instances_bytes = self.build_instances(axes_end, &keep, new_instance_size);

        let mut out = Vec::new();
        for v in [
            self.major_version,
            self.minor_version,
            HEADER_SIZE as u16,
            self.reserved,
            keep.len() as u16,
            self.axis_size,
            self.instance_count,
            new_instance_size as u16,
        ] {
            push_u16(&mut out, v);
        }
        out.extend_from_slice(&axes_bytes);
        out.extend_from_slice(&instances_bytes);
        Ok(out)
    }

    fn build_instances(&self, start: usize, keep: &[usize], new_instance_size: i64) -> Vec<u8> {
        let tail_start = INSTANCE_HEADER_SIZE + usize::from(self.axis_count) * COORDINATE_SIZE;
        let mut out = Vec::new();
        for i in 0..usize::from(self.instance_count) {
            let rec_start = start + i * usize::from(self.instance_size);
            let record = slice(self.raw, rec_start, usize::from(self.instance_size));
            let head = slice(record, 0, INSTANCE_HEADER_SIZE);
            let tails: &[u8] = if tail_start >= record.len() {
                &[]
            } else {
                &record[tail_start..]
            };
            let mut instance = Vec::new();
            instance.extend_from_slice(head);
            for &axis_index in keep {
                let off = INSTANCE_HEADER_SIZE + axis_index * COORDINATE_SIZE;
                instance.extend_from_slice(slice(record, off, COORDINATE_SIZE));
            }
            instance.extend_from_slice(tails);
            if (instance.len() as i64) < new_instance_size {
                instance.resize(new_instance_size as usize, 0);
            }
            out.extend_from_slice(&instance);
        }
        out
    }
}
