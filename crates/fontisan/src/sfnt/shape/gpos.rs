//! GPOS lookup application (lookup types 1-9).

use super::binary::{self, LookupProps};
use super::{
    ATTACH_CURSIVE, ATTACH_MARK, ShapeError, Shaper, TableKind, round_i32, sat_add, sat_sub,
};

#[derive(Clone, Copy)]
struct ValueFormat {
    bits: u16,
}

impl ValueFormat {
    fn new(bits: u16) -> Self {
        Self { bits }
    }

    /// Number of 16-bit fields in the record (only the defined low 8 bits count).
    fn len(self) -> usize {
        (self.bits & 0x00FF).count_ones() as usize
    }

    fn size(self) -> usize {
        self.len() * 2
    }
}

#[derive(Clone, Copy, Default)]
struct Anchor {
    x: f32,
    y: f32,
}

impl<'a> Shaper<'a> {
    pub(super) fn apply_gpos_subtable(
        &mut self,
        subtype: u16,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        match subtype {
            1 => self.gpos_single(sub, pos),
            2 => self.gpos_pair(sub, props, pos),
            3 => self.gpos_cursive(sub, props, pos),
            4 => self.gpos_mark_base(sub, pos),
            5 => self.gpos_mark_ligature(sub, pos),
            6 => self.gpos_mark_mark(sub, props, pos),
            7 => self.apply_context_subtable(TableKind::Gpos, sub, props, pos, false),
            8 => self.apply_context_subtable(TableKind::Gpos, sub, props, pos, true),
            _ => Ok(None),
        }
    }

    /// Apply one ValueRecord to `glyph_idx`. Device offsets are relative to
    /// `base` (the parent Pos subtable, PairSet, or Anchor table).
    fn apply_value_record(
        &mut self,
        base: &'a [u8],
        record: &'a [u8],
        glyph_idx: usize,
        format: ValueFormat,
    ) -> Result<(), ShapeError> {
        if format.bits & 0x00FF == 0 {
            return Ok(());
        }
        let mut x_off = 0i32;
        let mut y_off = 0i32;
        let mut x_adv = 0i32;
        let mut y_adv = 0i32;
        let mut p = 0usize;
        for bit in [
            0x0001u16, 0x0002, 0x0004, 0x0008, 0x0010, 0x0020, 0x0040, 0x0080,
        ] {
            if format.bits & bit == 0 {
                continue;
            }
            let Some(raw) = record.get(p..p + 2) else {
                break;
            };
            let raw_value = u16::from_be_bytes([raw[0], raw[1]]);
            match bit {
                0x0001 => x_off = sat_add(x_off, i32::from(raw_value as i16)),
                0x0002 => y_off = sat_add(y_off, i32::from(raw_value as i16)),
                0x0004 => x_adv = sat_add(x_adv, i32::from(raw_value as i16)),
                0x0008 => y_adv = sat_add(y_adv, i32::from(raw_value as i16)),
                0x0010 if raw_value != 0 => {
                    x_off = sat_add(x_off, self.device_delta_int(base, raw_value));
                }
                0x0020 if raw_value != 0 => {
                    y_off = sat_add(y_off, self.device_delta_int(base, raw_value));
                }
                0x0040 if raw_value != 0 => {
                    x_adv = sat_add(x_adv, self.device_delta_int(base, raw_value));
                }
                0x0080 if raw_value != 0 => {
                    y_adv = sat_add(y_adv, self.device_delta_int(base, raw_value));
                }
                _ => {}
            }
            p += 2;
        }
        let glyph = &mut self.glyphs[glyph_idx];
        glyph.x_offset = sat_add(glyph.x_offset, x_off);
        glyph.y_offset = sat_add(glyph.y_offset, y_off);
        // HarfBuzz's GPOS value records apply the advance for the run's axis
        // only, and subtract the font's yAdvance (so a negative value, as Noto
        // Sans JP's vpal writes, shortens the downward advance): horizontal
        // runs keep y_advance 0 and vertical runs keep x_advance 0.
        if self.vertical.is_some() {
            glyph.y_advance = sat_sub(glyph.y_advance, y_adv);
        } else {
            glyph.x_advance = sat_add(glyph.x_advance, x_adv);
        }
        Ok(())
    }

    /// GPOS type 1 (Single Adjustment), formats 1 and 2.
    fn gpos_single(&mut self, sub: &'a [u8], pos: usize) -> Result<Option<usize>, ShapeError> {
        let (Some(format), Some(cov_off), Some(vf_bits)) = (
            binary::u16_at(sub, 0),
            binary::u16_at(sub, 2),
            binary::u16_at(sub, 4),
        ) else {
            return Ok(None);
        };
        let vf = ValueFormat::new(vf_bits);
        let cur = self.glyphs[pos].id;
        let Some(index) = binary::coverage_index_at(sub, cov_off, cur) else {
            return Ok(None);
        };
        match format {
            1 => {
                let Some(record) = sub.get(6..6 + vf.size()) else {
                    return Ok(None);
                };
                self.apply_value_record(sub, record, pos, vf)?;
                Ok(Some(pos + 1))
            }
            2 => {
                let Some(count) = binary::u16_at(sub, 6).map(usize::from) else {
                    return Ok(None);
                };
                if index >= count {
                    return Ok(None);
                }
                let at = 8 + index * vf.size();
                let Some(record) = sub.get(at..at + vf.size()) else {
                    return Ok(None);
                };
                self.apply_value_record(sub, record, pos, vf)?;
                Ok(Some(pos + 1))
            }
            _ => Ok(None),
        }
    }

    /// GPOS type 2 (Pair Adjustment), formats 1 and 2.
    fn gpos_pair(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        let Some(format) = binary::u16_at(sub, 0) else {
            return Ok(None);
        };
        let cur = self.glyphs[pos].id;
        match format {
            1 => {
                let (Some(cov_off), Some(vf1), Some(vf2), Some(pair_set_count)) = (
                    binary::u16_at(sub, 2),
                    binary::u16_at(sub, 4),
                    binary::u16_at(sub, 6),
                    binary::u16_at(sub, 8).map(usize::from),
                ) else {
                    return Ok(None);
                };
                let vf1 = ValueFormat::new(vf1);
                let vf2 = ValueFormat::new(vf2);
                let Some(index) = binary::coverage_index_at(sub, cov_off, cur) else {
                    return Ok(None);
                };
                if index >= pair_set_count {
                    return Ok(None);
                }
                let Some(off_bytes) = sub.get(10 + index * 2..12 + index * 2) else {
                    return Ok(None);
                };
                let set_off = usize::from(u16::from_be_bytes([off_bytes[0], off_bytes[1]]));
                if set_off == 0 {
                    return Ok(None);
                }
                let Some(pair_set) = sub.get(set_off..) else {
                    return Ok(None);
                };
                let Some(pair_count) = binary::u16_at(pair_set, 0).map(usize::from) else {
                    return Ok(None);
                };
                let record_size = 2 + vf1.size() + vf2.size();
                let Some(records) =
                    pair_set.get(2..2 + pair_count.checked_mul(record_size).unwrap_or(0))
                else {
                    return Ok(None);
                };
                let Some(second_idx) = self.next_accepted(pos, props)? else {
                    return Ok(None);
                };
                let second = self.glyphs[second_idx].id;
                let mut lo = 0usize;
                let mut hi = pair_count;
                let mut found = None;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let at = mid * record_size;
                    let g = u16::from_be_bytes([records[at], records[at + 1]]);
                    match g.cmp(&second) {
                        std::cmp::Ordering::Less => lo = mid + 1,
                        std::cmp::Ordering::Greater => hi = mid,
                        std::cmp::Ordering::Equal => {
                            found = Some(at);
                            break;
                        }
                    }
                }
                let Some(at) = found else {
                    return Ok(None);
                };
                let record = &records[at + 2..at + record_size];
                let (v1, v2) = record.split_at(vf1.size());
                self.apply_value_record(pair_set, v1, pos, vf1)?;
                self.apply_value_record(pair_set, v2, second_idx, vf2)?;
                let next = if vf2.len() > 0 {
                    second_idx + 1
                } else {
                    second_idx
                };
                Ok(Some(next))
            }
            2 => {
                let (
                    Some(cov_off),
                    Some(vf1),
                    Some(vf2),
                    Some(class_def1_off),
                    Some(class_def2_off),
                    Some(class1_count),
                    Some(class2_count),
                ) = (
                    binary::u16_at(sub, 2),
                    binary::u16_at(sub, 4),
                    binary::u16_at(sub, 6),
                    binary::u16_at(sub, 8),
                    binary::u16_at(sub, 10),
                    binary::u16_at(sub, 12).map(usize::from),
                    binary::u16_at(sub, 14).map(usize::from),
                )
                else {
                    return Ok(None);
                };
                let vf1 = ValueFormat::new(vf1);
                let vf2 = ValueFormat::new(vf2);
                if binary::coverage_index_at(sub, cov_off, cur).is_none() {
                    return Ok(None);
                }
                let Some(second_idx) = self.next_accepted(pos, props)? else {
                    return Ok(None);
                };
                let second = self.glyphs[second_idx].id;
                let Ok(class_def1) = binary::class_def_at(sub, class_def1_off) else {
                    return Ok(None);
                };
                let Ok(class_def2) = binary::class_def_at(sub, class_def2_off) else {
                    return Ok(None);
                };
                let class1 = usize::from(binary::class_of(class_def1.as_ref(), cur));
                let class2 = usize::from(binary::class_of(class_def2.as_ref(), second));
                if class1 >= class1_count || class2 >= class2_count {
                    return Ok(None);
                }
                let record_size = vf1.size() + vf2.size();
                let record_index = class1 * class2_count + class2;
                let at = 16 + record_index * record_size;
                let Some(block) = sub.get(at..at + record_size) else {
                    return Ok(None);
                };
                let (v1, v2) = block.split_at(vf1.size());
                self.apply_value_record(sub, v1, pos, vf1)?;
                self.apply_value_record(sub, v2, second_idx, vf2)?;
                let next = if vf2.len() > 0 {
                    second_idx + 1
                } else {
                    second_idx
                };
                Ok(Some(next))
            }
            _ => Ok(None),
        }
    }

    /// GPOS type 3 (Cursive Attachment), format 1.
    fn gpos_cursive(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        let (Some(format), Some(cov_off), Some(count)) = (
            binary::u16_at(sub, 0),
            binary::u16_at(sub, 2),
            binary::u16_at(sub, 4).map(usize::from),
        ) else {
            return Ok(None);
        };
        if format != 1 {
            return Ok(None);
        }
        let cur = self.glyphs[pos].id;
        let Some(cur_index) = binary::coverage_index_at(sub, cov_off, cur) else {
            return Ok(None);
        };
        if cur_index >= count {
            return Ok(None);
        }
        let Some(cur_rec) = sub.get(6 + cur_index * 4..10 + cur_index * 4) else {
            return Ok(None);
        };
        let entry_off = u16::from_be_bytes([cur_rec[0], cur_rec[1]]);
        if entry_off == 0 {
            return Ok(None);
        }
        let Some(entry) = self.anchor_at(sub, entry_off) else {
            return Ok(None);
        };
        let Some(prev_idx) = self.prev_accepted(pos, props)? else {
            return Ok(None);
        };
        let prev = self.glyphs[prev_idx].id;
        let Some(prev_index) = binary::coverage_index_at(sub, cov_off, prev) else {
            return Ok(None);
        };
        if prev_index >= count {
            return Ok(None);
        }
        let Some(prev_rec) = sub.get(6 + prev_index * 4..10 + prev_index * 4) else {
            return Ok(None);
        };
        let exit_off = u16::from_be_bytes([prev_rec[2], prev_rec[3]]);
        if exit_off == 0 {
            return Ok(None);
        }
        let Some(exit) = self.anchor_at(sub, exit_off) else {
            return Ok(None);
        };
        self.apply_cursive_attachment(prev_idx, pos, exit, entry, props.right_to_left())?;
        Ok(Some(pos + 1))
    }

    fn apply_cursive_attachment(
        &mut self,
        prev_idx: usize,
        cur_idx: usize,
        exit: Anchor,
        entry: Anchor,
        rtl_flag: bool,
    ) -> Result<(), ShapeError> {
        let exit_x = round_i32(exit.x);
        let entry_x = round_i32(entry.x);
        // Main-direction (LTR) advance adjustments.
        let mut prev = self.glyphs[prev_idx];
        let mut cur = self.glyphs[cur_idx];
        prev.x_advance = sat_add(exit_x, prev.x_offset);
        let d = sat_add(entry_x, cur.x_offset);
        cur.x_advance = sat_sub(cur.x_advance, d);
        cur.x_offset = sat_sub(cur.x_offset, d);
        self.glyphs[prev_idx] = prev;
        self.glyphs[cur_idx] = cur;

        // Cross-direction (horizontal: y) offset. The RightToLeft lookup flag
        // selects which glyph is the child attached to the other as parent.
        let (child, parent) = if rtl_flag {
            (prev_idx, cur_idx)
        } else {
            (cur_idx, prev_idx)
        };
        let mut y_diff = round_i32(entry.y - exit.y);
        if !rtl_flag {
            y_diff = y_diff.saturating_neg();
        }
        self.reverse_cursive_minor_offset(child, parent, 0)?;
        {
            let glyph = &mut self.glyphs[child];
            glyph.attach_chain = parent as i32 - child as i32;
            glyph.attach_type = ATTACH_CURSIVE;
            glyph.y_offset = y_diff;
        }
        let chain = self.glyphs[child].attach_chain;
        if self.glyphs[parent].attach_chain.checked_add(chain) == Some(0) {
            self.glyphs[parent].attach_chain = 0;
            self.glyphs[parent].y_offset = 0;
        }
        Ok(())
    }

    /// Detach `i` from its old cursive parent, reversing the chain so the old
    /// subtree re-attaches to the new parent (HarfBuzz
    /// `reverse_cursive_minor_offset`).
    fn reverse_cursive_minor_offset(
        &mut self,
        i: usize,
        new_parent: usize,
        depth: usize,
    ) -> Result<(), ShapeError> {
        if depth > self.limits.max_nesting {
            return Ok(());
        }
        let chain = self.glyphs[i].attach_chain;
        let attach_type = self.glyphs[i].attach_type;
        if chain == 0 || attach_type != ATTACH_CURSIVE {
            return Ok(());
        }
        self.glyphs[i].attach_chain = 0;
        let j_signed = i as i64 + i64::from(chain);
        if j_signed < 0 || j_signed as usize >= self.glyphs.len() {
            return Ok(());
        }
        let j = j_signed as usize;
        if j == new_parent {
            return Ok(());
        }
        let Some(reversed_chain) = chain.checked_neg() else {
            return Ok(());
        };
        self.reverse_cursive_minor_offset(j, new_parent, depth + 1)?;
        let neg = self.glyphs[i].y_offset.saturating_neg();
        let glyph = &mut self.glyphs[j];
        glyph.y_offset = neg;
        glyph.attach_chain = reversed_chain;
        glyph.attach_type = attach_type;
        Ok(())
    }

    /// GPOS type 4 (Mark-to-Base Attachment), format 1.
    fn gpos_mark_base(&mut self, sub: &'a [u8], pos: usize) -> Result<Option<usize>, ShapeError> {
        let (
            Some(format),
            Some(mark_cov),
            Some(base_cov),
            Some(class_count),
            Some(mark_array_off),
            Some(base_array_off),
        ) = (
            binary::u16_at(sub, 0),
            binary::u16_at(sub, 2),
            binary::u16_at(sub, 4),
            binary::u16_at(sub, 6).map(usize::from),
            binary::u16_at(sub, 8),
            binary::u16_at(sub, 10),
        )
        else {
            return Ok(None);
        };
        if format != 1 || class_count == 0 || mark_array_off == 0 || base_array_off == 0 {
            return Ok(None);
        }
        let cur = self.glyphs[pos].id;
        let Some(mark_index) = binary::coverage_index_at(sub, mark_cov, cur) else {
            return Ok(None);
        };
        let Some(base_idx) = self.prev_accepted(pos, LookupProps::ignore_marks_only())? else {
            return Ok(None);
        };
        let base_id = self.glyphs[base_idx].id;
        let Some(base_index) = binary::coverage_index_at(sub, base_cov, base_id) else {
            return Ok(None);
        };
        let Some(mark_array) = sub.get(usize::from(mark_array_off)..) else {
            return Ok(None);
        };
        let Some((mark_class, mark_anchor)) = self.mark_record(mark_array, mark_index) else {
            return Ok(None);
        };
        if usize::from(mark_class) >= class_count {
            return Ok(None);
        }
        let Some(base_array) = sub.get(usize::from(base_array_off)..) else {
            return Ok(None);
        };
        let Some(base_anchor) =
            self.matrix_anchor(base_array, base_index, usize::from(mark_class), class_count)
        else {
            return Ok(None);
        };
        self.apply_mark_attachment(pos, base_idx, mark_anchor, base_anchor)?;
        Ok(Some(pos + 1))
    }

    /// GPOS type 5 (Mark-to-Ligature Attachment), format 1.
    fn gpos_mark_ligature(
        &mut self,
        sub: &'a [u8],
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        let (
            Some(format),
            Some(mark_cov),
            Some(lig_cov),
            Some(class_count),
            Some(mark_array_off),
            Some(lig_array_off),
        ) = (
            binary::u16_at(sub, 0),
            binary::u16_at(sub, 2),
            binary::u16_at(sub, 4),
            binary::u16_at(sub, 6).map(usize::from),
            binary::u16_at(sub, 8),
            binary::u16_at(sub, 10),
        )
        else {
            return Ok(None);
        };
        if format != 1 || class_count == 0 || mark_array_off == 0 || lig_array_off == 0 {
            return Ok(None);
        }
        let cur = self.glyphs[pos].id;
        let Some(mark_index) = binary::coverage_index_at(sub, mark_cov, cur) else {
            return Ok(None);
        };
        let Some(base_idx) = self.prev_accepted(pos, LookupProps::ignore_marks_only())? else {
            return Ok(None);
        };
        let lig_id = self.glyphs[base_idx].id;
        let Some(lig_index) = binary::coverage_index_at(sub, lig_cov, lig_id) else {
            return Ok(None);
        };
        let Some(mark_array) = sub.get(usize::from(mark_array_off)..) else {
            return Ok(None);
        };
        let Some((mark_class, mark_anchor)) = self.mark_record(mark_array, mark_index) else {
            return Ok(None);
        };
        if usize::from(mark_class) >= class_count {
            return Ok(None);
        }
        let Some(lig_array) = sub.get(usize::from(lig_array_off)..) else {
            return Ok(None);
        };
        let Some(lig_count) = binary::u16_at(lig_array, 0).map(usize::from) else {
            return Ok(None);
        };
        if lig_index >= lig_count {
            return Ok(None);
        }
        let Some(off_bytes) = lig_array.get(2 + lig_index * 2..4 + lig_index * 2) else {
            return Ok(None);
        };
        let attach_off = usize::from(u16::from_be_bytes([off_bytes[0], off_bytes[1]]));
        if attach_off == 0 {
            return Ok(None);
        }
        let Some(lig_attach) = lig_array.get(attach_off..) else {
            return Ok(None);
        };
        let Some(comp_count) = binary::u16_at(lig_attach, 0).map(usize::from) else {
            return Ok(None);
        };
        if comp_count == 0 {
            return Ok(None);
        }
        let lig_lig_id = self.glyphs[base_idx].lig_id;
        let mark_lig_id = self.glyphs[pos].lig_id;
        let mark_comp = self.glyphs[pos].lig_comp;
        let comp_index = if lig_lig_id != 0 && lig_lig_id == mark_lig_id && mark_comp > 0 {
            usize::from(mark_comp).min(comp_count) - 1
        } else {
            comp_count - 1
        };
        let Some(glyph_anchor) =
            self.matrix_anchor(lig_attach, comp_index, usize::from(mark_class), class_count)
        else {
            return Ok(None);
        };
        self.apply_mark_attachment(pos, base_idx, mark_anchor, glyph_anchor)?;
        Ok(Some(pos + 1))
    }

    /// GPOS type 6 (Mark-to-Mark Attachment), format 1.
    fn gpos_mark_mark(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        let (
            Some(format),
            Some(mark1_cov),
            Some(mark2_cov),
            Some(class_count),
            Some(mark1_array_off),
            Some(mark2_array_off),
        ) = (
            binary::u16_at(sub, 0),
            binary::u16_at(sub, 2),
            binary::u16_at(sub, 4),
            binary::u16_at(sub, 6).map(usize::from),
            binary::u16_at(sub, 8),
            binary::u16_at(sub, 10),
        )
        else {
            return Ok(None);
        };
        if format != 1 || class_count == 0 || mark1_array_off == 0 || mark2_array_off == 0 {
            return Ok(None);
        }
        let cur = self.glyphs[pos].id;
        let Some(mark1_index) = binary::coverage_index_at(sub, mark1_cov, cur) else {
            return Ok(None);
        };
        let search_props = props.without_ignore_flags();
        let Some(prev_idx) = self.prev_accepted(pos, search_props)? else {
            return Ok(None);
        };
        if self.glyphs[prev_idx].class != 3 {
            return Ok(None);
        }
        let id1 = self.glyphs[pos].lig_id;
        let comp1 = self.glyphs[pos].lig_comp;
        let id2 = self.glyphs[prev_idx].lig_id;
        let comp2 = self.glyphs[prev_idx].lig_comp;
        let compatible = if id1 == id2 {
            id1 == 0 || comp1 == comp2
        } else {
            (id1 > 0 && comp1 == 0) || (id2 > 0 && comp2 == 0)
        };
        if !compatible {
            return Ok(None);
        }
        let prev_id = self.glyphs[prev_idx].id;
        let Some(mark2_index) = binary::coverage_index_at(sub, mark2_cov, prev_id) else {
            return Ok(None);
        };
        let Some(mark1_array) = sub.get(usize::from(mark1_array_off)..) else {
            return Ok(None);
        };
        let Some((mark_class, mark_anchor)) = self.mark_record(mark1_array, mark1_index) else {
            return Ok(None);
        };
        if usize::from(mark_class) >= class_count {
            return Ok(None);
        }
        let Some(mark2_array) = sub.get(usize::from(mark2_array_off)..) else {
            return Ok(None);
        };
        let Some(glyph_anchor) = self.matrix_anchor(
            mark2_array,
            mark2_index,
            usize::from(mark_class),
            class_count,
        ) else {
            return Ok(None);
        };
        self.apply_mark_attachment(pos, prev_idx, mark_anchor, glyph_anchor)?;
        Ok(Some(pos + 1))
    }

    fn mark_record(&self, mark_array: &'a [u8], index: usize) -> Option<(u16, Anchor)> {
        let count = binary::u16_at(mark_array, 0).map(usize::from)?;
        if index >= count {
            return None;
        }
        let at = 2 + index * 4;
        let record = mark_array.get(at..at + 4)?;
        let class = u16::from_be_bytes([record[0], record[1]]);
        let anchor_off = u16::from_be_bytes([record[2], record[3]]);
        let anchor = if anchor_off == 0 {
            Anchor::default()
        } else {
            self.anchor_at(mark_array, anchor_off)?
        };
        Some((class, anchor))
    }

    fn matrix_anchor(
        &self,
        matrix: &'a [u8],
        row: usize,
        class: usize,
        class_count: usize,
    ) -> Option<Anchor> {
        let count = binary::u16_at(matrix, 0).map(usize::from)?;
        if row >= count || class >= class_count {
            return None;
        }
        let at = 2 + (row.checked_mul(class_count)? + class).checked_mul(2)?;
        let raw = matrix.get(at..at + 2)?;
        let off = u16::from_be_bytes([raw[0], raw[1]]);
        if off == 0 {
            return None;
        }
        self.anchor_at(matrix, off)
    }

    fn anchor_at(&self, base: &'a [u8], offset: u16) -> Option<Anchor> {
        if offset == 0 {
            return None;
        }
        let anchor = base.get(usize::from(offset)..)?;
        let format = binary::u16_at(anchor, 0)?;
        let x = f32::from(binary::i16_at(anchor, 2)?);
        let y = f32::from(binary::i16_at(anchor, 4)?);
        match format {
            // Anchor format 2 adds a contour point index used only when ppem is
            // set; without ppem its coordinates are the explicit ones.
            1 | 2 => Some(Anchor { x, y }),
            3 => {
                if !self.coords_nonzero {
                    return Some(Anchor { x, y });
                }
                let x_off = binary::u16_at(anchor, 6)?;
                let y_off = binary::u16_at(anchor, 8)?;
                Some(Anchor {
                    x: x + self.device_delta_float(anchor, x_off),
                    y: y + self.device_delta_float(anchor, y_off),
                })
            }
            _ => None,
        }
    }

    /// VariationIndex device delta as a float (Anchor format 3); zero for
    /// hinting devices and when no variation coordinates are active.
    fn device_delta_float(&self, base: &'a [u8], offset: u16) -> f32 {
        if offset == 0 || !self.coords_nonzero {
            return 0.0;
        }
        let Some(device) = base.get(usize::from(offset)..) else {
            return 0.0;
        };
        // Both VariationIndex and HintingDevice store deltaFormat at byte 4;
        // the first two u16s are (outer, inner) or (startSize, endSize).
        if binary::u16_at(device, 4) != Some(0x8000) {
            return 0.0;
        }
        let (Some(outer), Some(inner)) = (binary::u16_at(device, 0), binary::u16_at(device, 2))
        else {
            return 0.0;
        };
        match &self.var_store {
            Some(store) => store.delta(outer, inner, &self.coords),
            None => 0.0,
        }
    }

    fn device_delta_int(&self, base: &'a [u8], offset: u16) -> i32 {
        round_i32(self.device_delta_float(base, offset))
    }

    fn apply_mark_attachment(
        &mut self,
        mark_idx: usize,
        base_idx: usize,
        mark_anchor: Anchor,
        base_anchor: Anchor,
    ) -> Result<(), ShapeError> {
        let base_offset = self.resolve_cross_offset(base_idx)?;
        let x = round_i32(base_anchor.x - mark_anchor.x);
        let y = sat_add(round_i32(base_anchor.y - mark_anchor.y), base_offset);
        let glyph = &mut self.glyphs[mark_idx];
        glyph.x_offset = x;
        glyph.y_offset = y;
        glyph.attach_chain = base_idx as i32 - mark_idx as i32;
        glyph.attach_type = ATTACH_MARK;
        Ok(())
    }

    /// Cross-direction offset of `pos` including any cursive attachment chain
    /// (HarfBuzz `resolve_cross_offset`), horizontal layout.
    fn resolve_cross_offset(&mut self, mut pos: usize) -> Result<i32, ShapeError> {
        let mut offset = self.glyphs[pos].y_offset;
        let len = self.glyphs.len();
        let mut steps = 0usize;
        while steps + 1 < len && self.glyphs[pos].attach_type == ATTACH_CURSIVE {
            let chain = self.glyphs[pos].attach_chain;
            if chain == 0 {
                break;
            }
            let parent = pos as i64 + i64::from(chain);
            if parent < 0 || parent as usize >= len {
                break;
            }
            pos = parent as usize;
            offset = sat_add(offset, self.glyphs[pos].y_offset);
            steps += 1;
            self.spend(1)?;
        }
        Ok(offset)
    }
}
