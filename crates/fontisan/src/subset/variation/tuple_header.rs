//! `Variation::Subsetting::TupleVariationHeader` (gvar glyph data and cvar).

use super::super::SubsetError;
use super::axis::AxisSelection;
use super::{corrupted, i16_vec, push_i16s, push_u16, u16_at};

pub(crate) const EMBEDDED_PEAK_TUPLE: u16 = 0x8000;
pub(crate) const INTERMEDIATE_REGION: u16 = 0x4000;
pub(crate) const PRIVATE_POINT_NUMBERS: u16 = 0x2000;
pub(crate) const TUPLE_INDEX_MASK: u16 = 0x0FFF;

#[derive(Clone, Debug)]
pub(crate) struct TupleVariationHeader {
    pub variation_data_size: u16,
    pub flags: u16,
    pub peak: Option<Vec<i16>>,
    pub start: Option<Vec<i16>>,
    pub finish: Option<Vec<i16>>,
    pub data: Vec<u8>,
}

impl TupleVariationHeader {
    pub fn read(data: &[u8], pos: usize, axis_count: usize) -> Result<(Self, usize), SubsetError> {
        if pos + 4 > data.len() {
            return Err(corrupted(
                "TupleVariationHeader",
                format!("header truncated at offset {pos}"),
            ));
        }
        let size = u16_at(data, pos).unwrap();
        let flags = u16_at(data, pos + 2).unwrap();
        let mut pos = pos + 4;

        let mut peak = None;
        if flags & EMBEDDED_PEAK_TUPLE != 0 {
            let (v, next) = Self::read_vector(data, pos, axis_count)?;
            peak = Some(v);
            pos = next;
        }
        let mut start = None;
        let mut finish = None;
        if flags & INTERMEDIATE_REGION != 0 {
            let (v, next) = Self::read_vector(data, pos, axis_count)?;
            start = Some(v);
            pos = next;
            let (v, next) = Self::read_vector(data, pos, axis_count)?;
            finish = Some(v);
            pos = next;
        }
        Ok((
            Self {
                variation_data_size: size,
                flags,
                peak,
                start,
                finish,
                data: Vec::new(),
            },
            pos,
        ))
    }

    pub fn read_vector(
        data: &[u8],
        pos: usize,
        axis_count: usize,
    ) -> Result<(Vec<i16>, usize), SubsetError> {
        let bytes = axis_count * 2;
        if pos + bytes > data.len() {
            return Err(corrupted(
                "TupleVariationHeader",
                format!("tuple vector truncated at offset {pos}"),
            ));
        }
        Ok((i16_vec(&data[pos..pos + bytes]), pos + bytes))
    }

    /// Raw bytes of a packed point-number block (including its count field).
    pub fn read_packed_points(data: &[u8], pos: usize) -> Result<(Vec<u8>, usize), SubsetError> {
        if pos >= data.len() {
            return Err(corrupted("TupleVariationHeader", "point numbers truncated"));
        }
        let start = pos;
        let first = data[pos];
        let mut pos = pos + 1;
        let mut count = usize::from(first & 0x7F);
        if first & 0x80 != 0 {
            let Some(&second) = data.get(pos) else {
                return Err(corrupted(
                    "TupleVariationHeader",
                    "point number count truncated",
                ));
            };
            pos += 1;
            count = (count << 8) | usize::from(second);
        }
        let mut remaining = count;
        while remaining > 0 {
            let Some(&control) = data.get(pos) else {
                return Err(corrupted(
                    "TupleVariationHeader",
                    "point number runs truncated",
                ));
            };
            pos += 1;
            let run = usize::from(control & 0x7F) + 1;
            pos = pos.saturating_add(if control & 0x80 == 0 { run } else { run * 2 });
            if pos > data.len() {
                return Err(corrupted(
                    "TupleVariationHeader",
                    "point number run past data",
                ));
            }
            remaining = remaining.saturating_sub(run);
        }
        Ok((data[start..pos].to_vec(), pos))
    }

    pub fn embedded_peak(&self) -> bool {
        self.flags & EMBEDDED_PEAK_TUPLE != 0
    }

    pub fn intermediate(&self) -> bool {
        self.flags & INTERMEDIATE_REGION != 0
    }

    pub fn shared_index(&self) -> usize {
        usize::from(self.flags & TUPLE_INDEX_MASK)
    }

    /// Copy projected onto `selection`, or `None` when the tuple is inactive.
    pub fn project(
        &self,
        selection: &AxisSelection,
        shared_remap: &[Option<usize>],
        shared_tuples: &[Vec<i16>],
    ) -> Option<Self> {
        if selection.identity_axes() {
            return Some(self.clone());
        }
        let (new_peak, new_flags) = if self.embedded_peak() {
            let peak = self.peak.as_deref().unwrap_or(&[]);
            let new_peak = selection.project_peak(peak)?;
            (Some(new_peak), self.flags)
        } else {
            let old_index = self.shared_index();
            let new_index = (*shared_remap.get(old_index)?)?;
            let source_peak = shared_tuples.get(old_index)?;
            selection.project_peak(source_peak)?;
            (None, (self.flags & !TUPLE_INDEX_MASK) | (new_index as u16))
        };
        let mut new_start = None;
        let mut new_finish = None;
        if self.intermediate() {
            if let Some(s) = &self.start {
                new_start = Some(selection.project_vector(s));
            }
            if let Some(f) = &self.finish {
                new_finish = Some(selection.project_vector(f));
            }
        }
        Some(Self {
            variation_data_size: self.variation_data_size,
            flags: new_flags,
            peak: new_peak,
            start: new_start,
            finish: new_finish,
            data: self.data.clone(),
        })
    }

    pub fn to_binary(&self) -> Vec<u8> {
        let mut out = Vec::new();
        push_u16(&mut out, self.variation_data_size);
        push_u16(&mut out, self.flags);
        if self.embedded_peak() {
            if let Some(peak) = &self.peak {
                push_i16s(&mut out, peak);
            }
        }
        if self.intermediate() {
            if let Some(start) = &self.start {
                push_i16s(&mut out, start);
            }
            if let Some(finish) = &self.finish {
                push_i16s(&mut out, finish);
            }
        }
        out
    }
}
