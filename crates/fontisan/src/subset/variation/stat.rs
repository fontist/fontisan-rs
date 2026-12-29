//! `Variation::Subsetting::StatTable`: design-axis pruning for STAT.

use std::collections::HashMap;

use super::super::SubsetError;
use super::{corrupted, push_u16, push_u32, slice, subsetting, u16_at, u32_at};

const HEADER_SIZE_V1_0: usize = 18;
const HEADER_SIZE_V1_1: usize = 20;
const AXIS_VALUE_HEADER_SIZE: usize = 8;
const FORMAT_4_RECORD_SIZE: usize = 6;

#[derive(Clone, Debug)]
struct Axis {
    tag: Vec<u8>,
    raw: Vec<u8>,
}

#[derive(Clone, Debug)]
struct AxisValue {
    format: u16,
    axis_index: Option<u16>,
    flags: u16,
    value_name_id: u16,
    raw: Vec<u8>,
    records: Vec<(u16, [u8; 4])>,
}

pub(crate) struct StatTable<'a> {
    pub raw: &'a [u8],
    pub major_version: u16,
    pub minor_version: u16,
    pub design_axis_size: u16,
    pub design_axis_count: u16,
    pub design_axes_offset: u32,
    pub axis_value_count: u16,
    pub offset_to_axis_value_offsets: u32,
    elided_fallback_name_id: Option<u16>,
    header_size: usize,
}

impl<'a> StatTable<'a> {
    pub fn new(raw: &'a [u8]) -> Result<Self, SubsetError> {
        if raw.len() < HEADER_SIZE_V1_0 {
            return Err(corrupted("STAT", "table shorter than header"));
        }
        let major_version = u16_at(raw, 0).unwrap();
        let minor_version = u16_at(raw, 2).unwrap();
        let design_axis_size = u16_at(raw, 4).unwrap();
        let design_axis_count = u16_at(raw, 6).unwrap();
        let design_axes_offset = u32_at(raw, 8).unwrap();
        let axis_value_count = u16_at(raw, 12).unwrap();
        let offset_to_axis_value_offsets = u32_at(raw, 14).unwrap();
        let header_size = if minor_version >= 1 {
            HEADER_SIZE_V1_1
        } else {
            HEADER_SIZE_V1_0
        };
        let elided_fallback_name_id =
            if header_size == HEADER_SIZE_V1_1 && raw.len() >= HEADER_SIZE_V1_1 {
                u16_at(raw, 18)
            } else {
                None
            };
        Ok(Self {
            raw,
            major_version,
            minor_version,
            design_axis_size,
            design_axis_count,
            design_axes_offset,
            axis_value_count,
            offset_to_axis_value_offsets,
            elided_fallback_name_id,
            header_size,
        })
    }

    fn design_axes(&self) -> Result<Vec<Axis>, SubsetError> {
        let mut axes = Vec::new();
        for i in 0..usize::from(self.design_axis_count) {
            let start = self.design_axes_offset as usize + i * usize::from(self.design_axis_size);
            let bytes = slice(self.raw, start, usize::from(self.design_axis_size));
            if bytes.len() < usize::from(self.design_axis_size) || self.design_axis_size < 4 {
                return Err(corrupted("STAT", "design axis record truncated"));
            }
            axes.push(Axis {
                tag: bytes[..4].to_vec(),
                raw: bytes.to_vec(),
            });
        }
        Ok(axes)
    }

    #[allow(dead_code)]
    pub fn axis_tags(&self) -> Result<Vec<Vec<u8>>, SubsetError> {
        Ok(self.design_axes()?.into_iter().map(|a| a.tag).collect())
    }

    pub fn name_ids(&self) -> Result<Vec<u16>, SubsetError> {
        let mut ids = Vec::new();
        if let Some(id) = self.elided_fallback_name_id {
            ids.push(id);
        }
        for axis in self.design_axes()? {
            if axis.raw.len() >= 6 {
                if let Some(v) = u16_at(&axis.raw, 4) {
                    ids.push(v);
                }
            }
        }
        for value in self.axis_values()? {
            ids.push(value.value_name_id);
        }
        let mut uniq = Vec::new();
        for id in ids {
            if !uniq.contains(&id) {
                uniq.push(id);
            }
        }
        Ok(uniq)
    }

    fn axis_values(&self) -> Result<Vec<AxisValue>, SubsetError> {
        if self.axis_value_count == 0 || self.offset_to_axis_value_offsets == 0 {
            return Ok(Vec::new());
        }
        let array_start = self.offset_to_axis_value_offsets as usize;
        let mut values = Vec::new();
        for i in 0..usize::from(self.axis_value_count) {
            let rel = u16_at(self.raw, array_start + i * 2);
            let Some(rel) = rel else {
                return Err(SubsetError::new(
                    "TypeError",
                    "nil can't be coerced into Integer",
                ));
            };
            let start = array_start + usize::from(rel);
            values.push(self.parse_axis_value(start)?);
        }
        Ok(values)
    }

    fn parse_axis_value(&self, start: usize) -> Result<AxisValue, SubsetError> {
        if start + AXIS_VALUE_HEADER_SIZE > self.raw.len() {
            return Err(corrupted("STAT", "axis value truncated"));
        }
        let format = u16_at(self.raw, start).unwrap();
        let second = u16_at(self.raw, start + 2).unwrap();
        let flags = u16_at(self.raw, start + 4).unwrap();
        let name_id = u16_at(self.raw, start + 6).unwrap();
        if format == 4 {
            let axis_count = usize::from(second);
            let mut records = Vec::with_capacity(axis_count);
            for i in 0..axis_count {
                let offset = start + AXIS_VALUE_HEADER_SIZE + i * FORMAT_4_RECORD_SIZE;
                let bytes = slice(self.raw, offset, FORMAT_4_RECORD_SIZE);
                if bytes.len() < FORMAT_4_RECORD_SIZE {
                    return Err(corrupted("STAT", "format 4 axis value truncated"));
                }
                let axis_index = u16::from_be_bytes([bytes[0], bytes[1]]);
                records.push((axis_index, [bytes[2], bytes[3], bytes[4], bytes[5]]));
            }
            let raw = slice(
                self.raw,
                start,
                AXIS_VALUE_HEADER_SIZE + axis_count * FORMAT_4_RECORD_SIZE,
            )
            .to_vec();
            Ok(AxisValue {
                format: 4,
                axis_index: None,
                flags,
                value_name_id: name_id,
                raw,
                records,
            })
        } else {
            let length = match format {
                1 => 12,
                2 => 20,
                3 => 16,
                _ => {
                    return Err(corrupted(
                        "STAT",
                        format!("unsupported AxisValue format {format}"),
                    ));
                }
            };
            let bytes = slice(self.raw, start, length);
            if bytes.len() < length {
                return Err(corrupted("STAT", "axis value truncated"));
            }
            Ok(AxisValue {
                format,
                axis_index: Some(second),
                flags,
                value_name_id: name_id,
                raw: bytes.to_vec(),
                records: Vec::new(),
            })
        }
    }

    pub fn prune_axes(&self, dropped_tags: &[Vec<u8>]) -> Result<Vec<u8>, SubsetError> {
        if dropped_tags.is_empty() {
            return Ok(self.raw.to_vec());
        }
        let axes = self.design_axes()?;
        let mut kept_axes = Vec::new();
        let mut axis_map: HashMap<usize, usize> = HashMap::new();
        for (index, axis) in axes.iter().enumerate() {
            if dropped_tags.iter().any(|t| t == &axis.tag) {
                continue;
            }
            axis_map.insert(index, kept_axes.len());
            kept_axes.push(axis.clone());
        }
        if kept_axes.len() == axes.len() {
            return Ok(self.raw.to_vec());
        }
        let mut kept_values = Vec::new();
        for value in self.axis_values()? {
            if let Some(v) = self.prune_value(&value, &axis_map)? {
                kept_values.push(v);
            }
        }
        self.rebuild(&kept_axes, &kept_values)
    }

    fn prune_value(
        &self,
        value: &AxisValue,
        axis_map: &HashMap<usize, usize>,
    ) -> Result<Option<Vec<u8>>, SubsetError> {
        if value.format == 4 {
            let mut kept_records = Vec::new();
            for (axis_index, raw_value) in &value.records {
                if let Some(&new_index) = axis_map.get(&usize::from(*axis_index)) {
                    kept_records.push((new_index, *raw_value));
                }
            }
            if kept_records.is_empty() {
                return Ok(None);
            }
            let mut bytes = Vec::new();
            for v in [
                4u16,
                kept_records.len() as u16,
                value.flags,
                value.value_name_id,
            ] {
                push_u16(&mut bytes, v);
            }
            for (index, raw_value) in kept_records {
                push_u16(&mut bytes, index as u16);
                bytes.extend_from_slice(&raw_value);
            }
            Ok(Some(bytes))
        } else {
            let axis_index = value.axis_index.unwrap_or(0);
            let Some(&new_index) = axis_map.get(&usize::from(axis_index)) else {
                return Ok(None);
            };
            if new_index == usize::from(axis_index) {
                return Ok(Some(value.raw.clone()));
            }
            let mut patched = value.raw.clone();
            patched[2..4].copy_from_slice(&(new_index as u16).to_be_bytes());
            Ok(Some(patched))
        }
    }

    fn rebuild(&self, kept_axes: &[Axis], kept_values: &[Vec<u8>]) -> Result<Vec<u8>, SubsetError> {
        let mut header = Vec::new();
        let new_axes_offset = self.header_size;
        let mut axes_bytes = Vec::new();
        for axis in kept_axes {
            axes_bytes.extend_from_slice(&axis.raw);
        }
        let array_start = new_axes_offset + axes_bytes.len();
        let mut values_bytes = Vec::new();
        let mut offset_array = Vec::new();
        let values_offset = if kept_values.is_empty() {
            0
        } else {
            let base = kept_values.len() * 2;
            for value in kept_values {
                let rel = base + values_bytes.len();
                if rel > 0xFFFF {
                    return Err(subsetting("STAT axis value offset exceeds Offset16 range"));
                }
                push_u16(&mut offset_array, rel as u16);
                values_bytes.extend_from_slice(value);
            }
            array_start
        };
        push_u16(&mut header, self.major_version);
        push_u16(&mut header, self.minor_version);
        push_u16(&mut header, self.design_axis_size);
        push_u16(&mut header, kept_axes.len() as u16);
        push_u32(&mut header, new_axes_offset as u32);
        push_u16(&mut header, kept_values.len() as u16);
        push_u32(&mut header, values_offset as u32);
        if self.header_size == HEADER_SIZE_V1_1 {
            push_u16(&mut header, self.elided_fallback_name_id.unwrap_or(0));
        }
        let mut out = header;
        out.extend_from_slice(&axes_bytes);
        out.extend_from_slice(&offset_array);
        out.extend_from_slice(&values_bytes);
        Ok(out)
    }
}
