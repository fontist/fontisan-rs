//! `Variation::Subsetting::GvarTable`: glyph filtering and axis pruning for gvar.

use super::super::SubsetError;
use super::axis::AxisSelection;
use super::glyph_order::GlyphOrder;
use super::tuple_header::TupleVariationHeader;
use super::{
    corrupted, i16_vec, push_i16s, push_u16, push_u32, slice, subsetting, u16_at, u16_vec, u32_at,
    u32_vec,
};

const HEADER_SIZE: usize = 20;
const LONG_OFFSETS: u16 = 0x0001;
const SHARED_POINT_NUMBERS: u16 = 0x8000;
const TUPLE_COUNT_MASK: u16 = 0x0FFF;
const RESERVED_COUNT_BITS: u16 = 0x7000;

pub(crate) struct GvarTable<'a> {
    pub raw: &'a [u8],
    pub major_version: u16,
    pub minor_version: u16,
    pub axis_count: u16,
    pub shared_tuple_count: u16,
    pub shared_tuples_offset: u32,
    pub glyph_count: u16,
    pub flags: u16,
    pub glyph_variation_data_offset: u32,
}

impl<'a> GvarTable<'a> {
    pub fn new(raw: &'a [u8]) -> Result<Self, SubsetError> {
        if raw.len() < HEADER_SIZE {
            return Err(corrupted("gvar", "table shorter than header"));
        }
        Ok(Self {
            raw,
            major_version: u16_at(raw, 0).unwrap(),
            minor_version: u16_at(raw, 2).unwrap(),
            axis_count: u16_at(raw, 4).unwrap(),
            shared_tuple_count: u16_at(raw, 6).unwrap(),
            shared_tuples_offset: u32_at(raw, 8).unwrap(),
            glyph_count: u16_at(raw, 12).unwrap(),
            flags: u16_at(raw, 14).unwrap(),
            glyph_variation_data_offset: u32_at(raw, 16).unwrap(),
        })
    }

    fn long_offsets(&self) -> bool {
        self.flags & LONG_OFFSETS != 0
    }

    pub fn shared_tuples(&self) -> Result<Vec<Vec<i16>>, SubsetError> {
        if self.shared_tuple_count == 0 {
            return Ok(Vec::new());
        }
        let axis_count = usize::from(self.axis_count);
        if axis_count == 0 {
            return Err(SubsetError::new("ArgumentError", "invalid slice size"));
        }
        let bytes = usize::from(self.shared_tuple_count) * axis_count * 2;
        let start = self.shared_tuples_offset as usize;
        if start.saturating_add(bytes) > self.raw.len() {
            return Err(corrupted("gvar", "shared tuples run past the table"));
        }
        let values = i16_vec(&self.raw[start..start + bytes]);
        Ok(values.chunks(axis_count).map(|c| c.to_vec()).collect())
    }

    fn glyph_offsets(&self) -> Result<Vec<usize>, SubsetError> {
        let entry_size = if self.long_offsets() { 4 } else { 2 };
        let count = usize::from(self.glyph_count) + 1;
        let offset_bytes = slice(self.raw, HEADER_SIZE, count * entry_size);
        if offset_bytes.len() < count * entry_size {
            return Err(corrupted("gvar", "glyph offsets truncated"));
        }
        let values: Vec<usize> = if self.long_offsets() {
            u32_vec(offset_bytes)
                .into_iter()
                .map(|v| v as usize)
                .collect()
        } else {
            u16_vec(offset_bytes)
                .into_iter()
                .map(|v| usize::from(v) * 2)
                .collect()
        };
        if values.windows(2).any(|w| w[1] < w[0]) {
            return Err(corrupted("gvar", "glyph offsets decrease"));
        }
        if self.glyph_variation_data_offset as usize + values[values.len() - 1] > self.raw.len() {
            return Err(corrupted(
                "gvar",
                "glyph variation data runs past the table",
            ));
        }
        Ok(values)
    }

    pub fn subset(
        &self,
        glyph_order: &GlyphOrder,
        axis_selection: Option<&AxisSelection>,
    ) -> Result<Vec<u8>, SubsetError> {
        let identity = AxisSelection::identity(
            (0..self.axis_count)
                .map(|i| format!("axis{i}").into_bytes())
                .collect(),
        );
        let selection = axis_selection.unwrap_or(&identity);
        if selection.old_axis_count != usize::from(self.axis_count) {
            return Err(corrupted(
                "gvar",
                format!(
                    "gvar axis count {} does not match fvar axis count {}",
                    self.axis_count, selection.old_axis_count
                ),
            ));
        }
        let new_axis_count = selection.new_axis_count();
        let old_shared = self.shared_tuples()?;
        let (new_shared, shared_remap) = if selection.identity_axes() {
            (old_shared.clone(), Vec::new())
        } else {
            self.project_shared_tuples(&old_shared, selection)
        };

        let mut blocks = Vec::with_capacity(glyph_order.size());
        for old_gid in &glyph_order.old_gids {
            let mut block = match old_gid {
                None => Vec::new(),
                Some(old_gid) => {
                    let source = self.source_glyph_data(*old_gid)?;
                    if selection.identity_axes() {
                        source
                    } else {
                        self.transform_glyph_block(&source, selection, &old_shared, &shared_remap)?
                    }
                }
            };
            if block.len() % 2 == 1 {
                block.push(0);
            }
            blocks.push(block);
        }
        Ok(self.assemble(new_axis_count, &new_shared, &blocks, glyph_order.size()))
    }

    fn source_glyph_data(&self, glyph_id: u32) -> Result<Vec<u8>, SubsetError> {
        let offsets = self.glyph_offsets()?;
        if glyph_id >= u32::from(self.glyph_count) {
            return Err(subsetting(format!(
                "Glyph ID {glyph_id} out of range for gvar"
            )));
        }
        let start = offsets[glyph_id as usize];
        let end = offsets[glyph_id as usize + 1];
        if end <= start {
            return Ok(Vec::new());
        }
        Ok(slice(
            self.raw,
            self.glyph_variation_data_offset as usize + start,
            end - start,
        )
        .to_vec())
    }

    fn project_shared_tuples(
        &self,
        shared: &[Vec<i16>],
        selection: &AxisSelection,
    ) -> (Vec<Vec<i16>>, Vec<Option<usize>>) {
        let mut remap = Vec::with_capacity(shared.len());
        let mut projected = Vec::new();
        for tuple in shared {
            match selection.project_peak(tuple) {
                None => remap.push(None),
                Some(t) => {
                    remap.push(Some(projected.len()));
                    projected.push(t);
                }
            }
        }
        (projected, remap)
    }

    fn transform_glyph_block(
        &self,
        block: &[u8],
        selection: &AxisSelection,
        old_shared: &[Vec<i16>],
        shared_remap: &[Option<usize>],
    ) -> Result<Vec<u8>, SubsetError> {
        if block.len() < 4 {
            return Ok(block.to_vec());
        }
        let count_field = u16_at(block, 0).unwrap();
        let data_offset = usize::from(u16_at(block, 2).unwrap());
        let tuple_count = usize::from(count_field & TUPLE_COUNT_MASK);
        if tuple_count == 0 {
            return Ok(block.to_vec());
        }
        let has_shared_points = count_field & SHARED_POINT_NUMBERS != 0;
        let mut headers = Vec::new();
        let mut pos = 4;
        for _ in 0..tuple_count {
            let (header, next) =
                TupleVariationHeader::read(block, pos, usize::from(self.axis_count))?;
            headers.push(header);
            pos = next;
        }
        if data_offset < pos || data_offset > block.len() {
            return Err(corrupted("gvar", "invalid glyph variation data offset"));
        }
        let mut dpos = data_offset;
        let mut shared_points_raw = None;
        if has_shared_points {
            let (raw, next) = TupleVariationHeader::read_packed_points(block, dpos)?;
            shared_points_raw = Some(raw);
            dpos = next;
        }
        for header in headers.iter_mut() {
            let tuple_end = dpos.saturating_add(usize::from(header.variation_data_size));
            if tuple_end > block.len() {
                return Err(corrupted("gvar", "tuple variation data truncated"));
            }
            header.data = block[dpos..tuple_end].to_vec();
            dpos = tuple_end;
        }
        let kept: Vec<TupleVariationHeader> = headers
            .into_iter()
            .filter_map(|h| h.project(selection, shared_remap, old_shared))
            .collect();
        if kept.is_empty() {
            return Ok(Vec::new());
        }
        let mut header_bytes = Vec::new();
        for h in &kept {
            header_bytes.extend_from_slice(&h.to_binary());
        }
        let new_data_offset = 4 + header_bytes.len();
        let count_out = (kept.len() as u16)
            | (if has_shared_points {
                SHARED_POINT_NUMBERS
            } else {
                0
            })
            | (count_field & RESERVED_COUNT_BITS);
        let mut out = Vec::new();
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

    fn assemble(
        &self,
        axis_count: usize,
        shared_tuples: &[Vec<i16>],
        blocks: &[Vec<u8>],
        glyph_count: usize,
    ) -> Vec<u8> {
        let max_offset: usize = blocks.iter().map(Vec::len).sum();
        let use_long = max_offset > 0xFFFF * 2;
        let mut offsets = vec![0usize];
        for block in blocks {
            offsets.push(offsets[offsets.len() - 1] + block.len());
        }
        let mut offset_bytes = Vec::new();
        if use_long {
            for o in &offsets {
                push_u32(&mut offset_bytes, *o as u32);
            }
        } else {
            for o in &offsets {
                push_u16(&mut offset_bytes, (*o / 2) as u16);
            }
        }
        let mut shared_bytes = Vec::new();
        for tuple in shared_tuples {
            push_i16s(&mut shared_bytes, tuple);
        }
        let shared_offset = if shared_tuples.is_empty() {
            0
        } else {
            HEADER_SIZE + offset_bytes.len()
        };
        let glyph_data_offset = HEADER_SIZE + offset_bytes.len() + shared_bytes.len();
        let new_flags = (self.flags & !LONG_OFFSETS) | if use_long { LONG_OFFSETS } else { 0 };
        let mut out = Vec::new();
        push_u16(&mut out, self.major_version);
        push_u16(&mut out, self.minor_version);
        push_u16(&mut out, axis_count as u16);
        push_u16(&mut out, shared_tuples.len() as u16);
        push_u32(&mut out, shared_offset as u32);
        push_u16(&mut out, glyph_count as u16);
        push_u16(&mut out, new_flags);
        push_u32(&mut out, glyph_data_offset as u32);
        out.extend_from_slice(&offset_bytes);
        out.extend_from_slice(&shared_bytes);
        for block in blocks {
            out.extend_from_slice(block);
        }
        out
    }
}
