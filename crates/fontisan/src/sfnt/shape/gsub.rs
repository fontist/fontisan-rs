//! GSUB lookup application (lookup types 1-8).

use super::binary::{self, LookupProps, Matcher};
use super::{MAX_CONTEXT_LENGTH, ShapeError, Shaper, TableKind};

impl<'a> Shaper<'a> {
    pub(super) fn apply_gsub_subtable(
        &mut self,
        subtype: u16,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        match subtype {
            1 => self.gsub_single(sub, pos),
            2 => self.gsub_multiple(sub, pos),
            3 => self.gsub_alternate(sub, pos),
            4 => self.gsub_ligature(sub, props, pos),
            5 => self.apply_context_subtable(TableKind::Gsub, sub, props, pos, false),
            6 => self.apply_context_subtable(TableKind::Gsub, sub, props, pos, true),
            8 => self.gsub_reverse(sub, props, pos),
            _ => Ok(None),
        }
    }

    /// GSUB type 1 (Single Substitution), formats 1 and 2.
    fn gsub_single(&mut self, sub: &'a [u8], pos: usize) -> Result<Option<usize>, ShapeError> {
        let Some(format) = binary::u16_at(sub, 0) else {
            return Ok(None);
        };
        let Some(cov_off) = binary::u16_at(sub, 2) else {
            return Ok(None);
        };
        let cur = self.glyphs[pos].id;
        let Some(index) = binary::coverage_index_at(sub, cov_off, cur) else {
            return Ok(None);
        };
        let new_id = match format {
            1 => {
                let Some(delta) = binary::i16_at(sub, 4) else {
                    return Ok(None);
                };
                ((i32::from(cur) + i32::from(delta)) & 0xFFFF) as u16
            }
            2 => {
                let Some(count) = binary::u16_at(sub, 4).map(usize::from) else {
                    return Ok(None);
                };
                if index >= count {
                    return Ok(None);
                }
                let at = 6 + index * 2;
                let Some(raw) = sub.get(at..at + 2) else {
                    return Ok(None);
                };
                u16::from_be_bytes([raw[0], raw[1]])
            }
            _ => return Ok(None),
        };
        self.replace_glyph_keep_props(pos, new_id, 0);
        Ok(Some(pos + 1))
    }

    /// GSUB type 2 (Multiple Substitution), format 1.
    fn gsub_multiple(&mut self, sub: &'a [u8], pos: usize) -> Result<Option<usize>, ShapeError> {
        let (Some(format), Some(cov_off), Some(seq_count)) = (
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
        let Some(index) = binary::coverage_index_at(sub, cov_off, cur) else {
            return Ok(None);
        };
        if index >= seq_count {
            return Ok(None);
        }
        let at = 6 + index * 2;
        let Some(off_bytes) = sub.get(at..at + 2) else {
            return Ok(None);
        };
        let seq_off = usize::from(u16::from_be_bytes([off_bytes[0], off_bytes[1]]));
        if seq_off == 0 {
            return Ok(None);
        }
        let Some(seq) = sub.get(seq_off..) else {
            return Ok(None);
        };
        let Some(glyph_count) = binary::u16_at(seq, 0).map(usize::from) else {
            return Ok(None);
        };
        let Some(ids) = seq.get(2..2 + glyph_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        self.spend(glyph_count)?;
        match glyph_count {
            0 => {
                // Uniscribe-compatible deletion.
                self.glyphs.remove(pos);
                Ok(Some(pos))
            }
            1 => {
                let raw = &ids[0..2];
                let new_id = u16::from_be_bytes([raw[0], raw[1]]);
                self.replace_glyph_keep_props(pos, new_id, 0);
                Ok(Some(pos + 1))
            }
            count => {
                let new_len = self.glyphs.len() - 1 + count;
                if new_len > self.limits.max_glyphs {
                    return Err(ShapeError::LimitExceeded(super::ShapeLimit::Glyphs));
                }
                let orig = self.glyphs[pos];
                let fallback = if orig.class == 2 { 1 } else { 0 };
                let mut replacement = Vec::with_capacity(count);
                for (i, chunk) in ids.chunks_exact(2).enumerate() {
                    let id = u16::from_be_bytes([chunk[0], chunk[1]]);
                    let class = self.class_for(id, fallback);
                    let mut glyph = orig;
                    glyph.id = id;
                    glyph.class = class;
                    glyph.multiplied = true;
                    glyph.substituted = true;
                    glyph.ligated = false;
                    glyph.lig_num_comps = 1;
                    if orig.lig_id == 0 {
                        glyph.lig_comp = i as u16;
                    }
                    replacement.push(glyph);
                }
                self.glyphs.splice(pos..pos + 1, replacement);
                Ok(Some(pos + count))
            }
        }
    }

    /// GSUB type 3 (Alternate Substitution), format 1. The first alternate is
    /// used.
    fn gsub_alternate(&mut self, sub: &'a [u8], pos: usize) -> Result<Option<usize>, ShapeError> {
        let (Some(format), Some(cov_off), Some(set_count)) = (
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
        let Some(index) = binary::coverage_index_at(sub, cov_off, cur) else {
            return Ok(None);
        };
        if index >= set_count {
            return Ok(None);
        }
        let at = 6 + index * 2;
        let Some(off_bytes) = sub.get(at..at + 2) else {
            return Ok(None);
        };
        let set_off = usize::from(u16::from_be_bytes([off_bytes[0], off_bytes[1]]));
        if set_off == 0 {
            return Ok(None);
        }
        let Some(set) = sub.get(set_off..) else {
            return Ok(None);
        };
        let Some(count) = binary::u16_at(set, 0).map(usize::from) else {
            return Ok(None);
        };
        if count == 0 {
            return Ok(None);
        }
        let Some(first) = set.get(2..4) else {
            return Ok(None);
        };
        let new_id = u16::from_be_bytes([first[0], first[1]]);
        self.replace_glyph_keep_props(pos, new_id, 0);
        Ok(Some(pos + 1))
    }

    /// GSUB type 4 (Ligature Substitution), format 1.
    fn gsub_ligature(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        let (Some(format), Some(cov_off), Some(set_count)) = (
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
        let Some(index) = binary::coverage_index_at(sub, cov_off, cur) else {
            return Ok(None);
        };
        if index >= set_count {
            return Ok(None);
        }
        let at = 6 + index * 2;
        let Some(off_bytes) = sub.get(at..at + 2) else {
            return Ok(None);
        };
        let set_off = usize::from(u16::from_be_bytes([off_bytes[0], off_bytes[1]]));
        if set_off == 0 {
            return Ok(None);
        }
        let Some(set) = sub.get(set_off..) else {
            return Ok(None);
        };
        let Some(lig_count) = binary::u16_at(set, 0).map(usize::from) else {
            return Ok(None);
        };
        let Some(lig_offsets) = set.get(2..2 + lig_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        for chunk in lig_offsets.chunks_exact(2) {
            self.spend(1)?;
            let lig_off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
            if lig_off == 0 {
                continue;
            }
            let Some(lig) = set.get(lig_off..) else {
                continue;
            };
            let (Some(lig_glyph), Some(comp_count)) = (
                binary::u16_at(lig, 0),
                binary::u16_at(lig, 2).map(usize::from),
            ) else {
                continue;
            };
            if comp_count == 0 || comp_count > MAX_CONTEXT_LENGTH {
                continue;
            }
            if comp_count == 1 {
                self.replace_glyph_keep_props(pos, lig_glyph, 0);
                return Ok(Some(pos + 1));
            }
            let Some(comp_bytes) = lig.get(4..4 + (comp_count - 1) * 2) else {
                continue;
            };
            let mut positions = Vec::with_capacity(comp_count);
            positions.push(pos);
            let mut cursor = pos;
            let mut matched = true;
            for c in comp_bytes.chunks_exact(2) {
                let expected = u16::from_be_bytes([c[0], c[1]]);
                match self.next_matching(cursor, props, &Matcher::Glyph(expected), false)? {
                    Some(idx) => {
                        positions.push(idx);
                        cursor = idx;
                    }
                    None => {
                        matched = false;
                        break;
                    }
                }
            }
            if !matched {
                continue;
            }
            let next = self.ligate(&positions, lig_glyph)?;
            return Ok(Some(next));
        }
        Ok(None)
    }

    /// Replace the matched components at `positions` with one ligature glyph,
    /// keeping any glyphs skipped between components in place.
    fn ligate(&mut self, positions: &[usize], lig_glyph: u16) -> Result<usize, ShapeError> {
        let count = positions.len();
        let match_end = positions[count - 1] + 1;
        let first_class = self.glyphs[positions[0]].class;
        let rest_all_marks = positions[1..].iter().all(|&p| self.glyphs[p].class == 3);
        let is_base_ligature = first_class == 1 && rest_all_marks;
        let is_mark_ligature = first_class == 3 && rest_all_marks;
        let is_ligature = !is_base_ligature && !is_mark_ligature;

        let comps: Vec<u32> = positions
            .iter()
            .map(|&p| {
                let g = &self.glyphs[p];
                if g.multiplied && g.lig_comp != 0 {
                    0
                } else if g.class == 2 && g.lig_id != 0 && g.lig_num_comps > 0 {
                    u32::from(g.lig_num_comps)
                } else {
                    1
                }
            })
            .collect();
        let total_comps: u32 = comps.iter().sum();
        let last_lig_id = self.glyphs[positions[count - 1]].lig_id;
        let last_num = comps[count - 1];

        let lig_id = if is_ligature {
            let id = self.next_lig_id;
            self.next_lig_id = self.next_lig_id.wrapping_add(1);
            id
        } else {
            0
        };

        // Intervening glyphs (e.g. marks skipped between components) inherit
        // the ligature id and the component they attach to.
        let mut components_so_far = comps[0];
        let mut last_num_running = comps[0];
        for i in 1..count {
            if is_ligature {
                for glyph in self
                    .glyphs
                    .iter_mut()
                    .take(positions[i])
                    .skip(positions[i - 1] + 1)
                {
                    let this_comp = if glyph.lig_comp == 0 {
                        last_num_running as u16
                    } else {
                        glyph.lig_comp
                    };
                    let capped = u32::from(this_comp.min(last_num_running as u16));
                    let new_comp = (components_so_far
                        .saturating_sub(last_num_running)
                        .saturating_add(capped)) as u16;
                    glyph.lig_id = lig_id;
                    glyph.lig_comp = new_comp;
                    glyph.lig_num_comps = 1;
                }
            }
            last_num_running = comps[i];
            components_so_far = components_so_far.saturating_add(last_num_running);
        }

        // Marks following a ligature component that was itself a ligature are
        // renumbered into the new ligature's component space.
        if !is_mark_ligature && last_lig_id != 0 {
            let mut idx = match_end;
            while idx < self.glyphs.len() {
                let glyph = &self.glyphs[idx];
                if glyph.lig_id != last_lig_id || glyph.lig_comp == 0 {
                    break;
                }
                let capped = u32::from(glyph.lig_comp.min(last_num as u16));
                let new_comp = (components_so_far
                    .saturating_sub(last_num)
                    .saturating_add(capped)) as u16;
                let glyph = &mut self.glyphs[idx];
                glyph.lig_id = lig_id;
                glyph.lig_comp = new_comp;
                idx += 1;
                self.spend(1)?;
            }
        }

        // Merge cluster values over the matched span and the glyphs that
        // share the last component's cluster (HarfBuzz's merge_clusters: it
        // extends over the trailing equal-cluster run, so a mark following
        // the last component joins the ligature's cluster).
        let first_pos = positions[0];
        let mut min_cluster = self.glyphs[first_pos].cluster;
        for glyph in &self.glyphs[first_pos..match_end] {
            min_cluster = min_cluster.min(glyph.cluster);
        }
        let mut ext_end = match_end;
        if self.glyphs[ext_end - 1].cluster != min_cluster {
            while ext_end < self.glyphs.len()
                && self.glyphs[ext_end - 1].cluster == self.glyphs[ext_end].cluster
            {
                ext_end += 1;
            }
        }
        let mut ext_start = first_pos;
        if self.glyphs[ext_start].cluster != min_cluster {
            while ext_start > 0
                && self.glyphs[ext_start - 1].cluster == self.glyphs[ext_start].cluster
            {
                ext_start -= 1;
            }
        }
        for glyph in &mut self.glyphs[ext_start..ext_end] {
            glyph.cluster = min_cluster;
        }

        let class = self.class_for(lig_glyph, if is_ligature { 2 } else { 0 });
        let mut new_glyph = self.glyphs[positions[0]];
        new_glyph.id = lig_glyph;
        new_glyph.class = class;
        new_glyph.cluster = min_cluster;
        new_glyph.substituted = true;
        new_glyph.ligated = true;
        new_glyph.multiplied = false;
        if is_ligature {
            new_glyph.lig_id = lig_id;
            new_glyph.lig_comp = 0;
            new_glyph.lig_num_comps = total_comps.min(u32::from(u16::MAX)) as u16;
        }
        for &p in positions[1..].iter().rev() {
            self.glyphs.remove(p);
        }
        self.glyphs[positions[0]] = new_glyph;
        Ok(match_end - (count - 1))
    }

    /// GSUB type 8 (Reverse Chaining Contextual Single Substitution), format 1.
    fn gsub_reverse(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        // HarfBuzz refuses to nest reverse chaining lookups.
        if self.depth != 0 {
            return Ok(None);
        }
        let (Some(format), Some(cov_off)) = (binary::u16_at(sub, 0), binary::u16_at(sub, 2)) else {
            return Ok(None);
        };
        if format != 1 {
            return Ok(None);
        }
        let cur = self.glyphs[pos].id;
        let Some(index) = binary::coverage_index_at(sub, cov_off, cur) else {
            return Ok(None);
        };
        let mut p = 4usize;
        let Some(bt_count) = binary::u16_at(sub, p).map(usize::from) else {
            return Ok(None);
        };
        p += 2;
        let Some(bt_offsets) = sub.get(p..p + bt_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        p += bt_count * 2;
        let Some(la_count) = binary::u16_at(sub, p).map(usize::from) else {
            return Ok(None);
        };
        p += 2;
        let Some(la_offsets) = sub.get(p..p + la_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        p += la_count * 2;
        let Some(sub_count) = binary::u16_at(sub, p).map(usize::from) else {
            return Ok(None);
        };
        p += 2;
        let Some(sub_ids) = sub.get(p..p + sub_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        if index >= sub_count {
            return Ok(None);
        }
        if bt_count > pos || la_count > self.glyphs.len().saturating_sub(pos + 1) {
            return Ok(None);
        }
        let mut cursor = pos;
        for chunk in bt_offsets.chunks_exact(2) {
            let off = u16::from_be_bytes([chunk[0], chunk[1]]);
            let Some(cov) = binary::coverage_slice(sub, off) else {
                return Ok(None);
            };
            match self.prev_matching(cursor, props, &Matcher::Coverage(cov), true)? {
                Some(idx) => cursor = idx,
                None => return Ok(None),
            }
        }
        let mut cursor = pos;
        for chunk in la_offsets.chunks_exact(2) {
            let off = u16::from_be_bytes([chunk[0], chunk[1]]);
            let Some(cov) = binary::coverage_slice(sub, off) else {
                return Ok(None);
            };
            match self.next_matching(cursor, props, &Matcher::Coverage(cov), true)? {
                Some(idx) => cursor = idx,
                None => return Ok(None),
            }
        }
        let new_id = u16::from_be_bytes([sub_ids[index * 2], sub_ids[index * 2 + 1]]);
        self.replace_glyph_keep_props(pos, new_id, 0);
        Ok(Some(pos))
    }
}
