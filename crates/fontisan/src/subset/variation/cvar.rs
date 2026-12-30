//! `Variation::Subsetting::CvarTable`: axis pruning over cvar tuple headers.

use super::super::SubsetError;
use super::axis::AxisSelection;
use super::tuple_header::TupleVariationHeader;
use super::{corrupted, push_u16, u16_at};

const HEADER_SIZE: usize = 8;
const SHARED_POINT_NUMBERS: u16 = 0x8000;
const TUPLE_COUNT_MASK: u16 = 0x0FFF;
const RESERVED_COUNT_BITS: u16 = 0x7000;

pub(crate) struct CvarTable<'a> {
    pub raw: &'a [u8],
    pub major_version: u16,
    pub minor_version: u16,
    pub tuple_variation_count: u16,
    pub data_offset: u16,
}

impl<'a> CvarTable<'a> {
    pub fn new(raw: &'a [u8]) -> Result<Self, SubsetError> {
        if raw.len() < HEADER_SIZE {
            return Err(corrupted("cvar", "table shorter than header"));
        }
        Ok(Self {
            raw,
            major_version: u16_at(raw, 0).unwrap(),
            minor_version: u16_at(raw, 2).unwrap(),
            tuple_variation_count: u16_at(raw, 4).unwrap(),
            data_offset: u16_at(raw, 6).unwrap(),
        })
    }

    fn tuple_count(&self) -> usize {
        usize::from(self.tuple_variation_count & TUPLE_COUNT_MASK)
    }

    fn shared_point_numbers(&self) -> bool {
        self.tuple_variation_count & SHARED_POINT_NUMBERS != 0
    }

    pub fn subset(&self, axis_selection: &AxisSelection) -> Result<Vec<u8>, SubsetError> {
        if axis_selection.identity_axes() {
            return Ok(self.raw.to_vec());
        }
        let axis_count = axis_selection.old_axis_count;
        let mut headers = Vec::new();
        let mut pos = HEADER_SIZE;
        for _ in 0..self.tuple_count() {
            let (header, next) = TupleVariationHeader::read(self.raw, pos, axis_count)?;
            if !header.embedded_peak() {
                return Err(corrupted("cvar", "tuple header lacks embedded peak tuple"));
            }
            headers.push(header);
            pos = next;
        }
        if usize::from(self.data_offset) < pos || usize::from(self.data_offset) > self.raw.len() {
            return Err(corrupted("cvar", "invalid serialized data offset"));
        }
        let mut dpos = usize::from(self.data_offset);
        let mut shared_points_raw: Option<Vec<u8>> = None;
        if self.shared_point_numbers() {
            let (raw, next) = TupleVariationHeader::read_packed_points(self.raw, dpos)?;
            shared_points_raw = Some(raw);
            dpos = next;
        }
        for header in headers.iter_mut() {
            let tuple_end = dpos.saturating_add(usize::from(header.variation_data_size));
            if tuple_end > self.raw.len() {
                return Err(corrupted("cvar", "tuple data truncated"));
            }
            header.data = self.raw[dpos..tuple_end].to_vec();
            dpos = tuple_end;
        }

        let kept: Vec<TupleVariationHeader> = headers
            .into_iter()
            .filter_map(|h| h.project(axis_selection, &[], &[]))
            .collect();
        if kept.is_empty() {
            let mut out = Vec::new();
            for v in [
                self.major_version,
                self.minor_version,
                0,
                HEADER_SIZE as u16,
            ] {
                push_u16(&mut out, v);
            }
            return Ok(out);
        }
        let mut header_bytes = Vec::new();
        for h in &kept {
            header_bytes.extend_from_slice(&h.to_binary());
        }
        let new_data_offset = HEADER_SIZE + header_bytes.len();
        let count_out = (kept.len() as u16)
            | (if self.shared_point_numbers() {
                SHARED_POINT_NUMBERS
            } else {
                0
            })
            | (self.tuple_variation_count & RESERVED_COUNT_BITS);
        let mut out = Vec::new();
        push_u16(&mut out, self.major_version);
        push_u16(&mut out, self.minor_version);
        push_u16(&mut out, count_out);
        push_u16(&mut out, new_data_offset as u16);
        out.extend_from_slice(&header_bytes);
        if let Some(sp) = shared_points_raw {
            out.extend_from_slice(&sp);
        }
        for h in &kept {
            out.extend_from_slice(&h.data);
        }
        Ok(out)
    }
}
