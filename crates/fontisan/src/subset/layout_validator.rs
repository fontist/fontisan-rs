//! Structural validator for OpenType layout tables (GSUB, GPOS, GDEF, and
//! the GPOS-style lookups embedded in JSTF). It re-parses the table and
//! verifies that every glyph ID referenced by Coverage / ClassDef /
//! substitution / positioning records is below the subset glyph count, and
//! that lookup indices and offsets stay in bounds, mirroring
//! `Subset::LayoutValidator`.

use super::SubsetError;

pub(crate) fn validate_gsub(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    validate_layout(data, num_glyphs, false, "GSUB")
}

pub(crate) fn validate_gpos(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    validate_layout(data, num_glyphs, true, "GPOS")
}

pub(crate) fn validate_gpos_lookup(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let r = Reader::new(data, "JSTF");
    validate_lookup(&r, 0, num_glyphs, true, None, 0)
}

pub(crate) fn validate_gdef(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let r = Reader::new(data, "GDEF");
    r.need(0, 12)?;
    let version = r.u32(0)?;
    if ![0x0001_0000u32, 0x0001_0002, 0x0001_0003].contains(&version) {
        return Err(r.fail(format!("unsupported GDEF version 0x{version:x}")));
    }
    let header_len = if version >= 0x0001_0003 {
        18
    } else if version >= 0x0001_0002 {
        14
    } else {
        12
    };
    r.need(0, header_len)?;
    let class_off = usize::from(r.u16(4)?);
    let attach_off = usize::from(r.u16(6)?);
    let lig_off = usize::from(r.u16(8)?);
    let mark_attach_off = usize::from(r.u16(10)?);
    let mark_sets_off = if version >= 0x0001_0002 {
        usize::from(r.u16(12)?)
    } else {
        0
    };
    if class_off > 0 {
        validate_class_def(&r, class_off, num_glyphs, None)?;
    }
    if mark_attach_off > 0 {
        validate_class_def(&r, mark_attach_off, num_glyphs, None)?;
    }
    if attach_off > 0 {
        validate_attach_list(&r, attach_off, num_glyphs)?;
    }
    if lig_off > 0 {
        validate_lig_caret_list(&r, lig_off, num_glyphs)?;
    }
    if mark_sets_off > 0 {
        r.need(mark_sets_off, 4)?;
        if r.u16(mark_sets_off)? != 1 {
            return Err(r.fail("MarkGlyphSetsDef format must be 1"));
        }
        let count = usize::from(r.u16(mark_sets_off + 2)?);
        r.need(mark_sets_off, 4 + count * 4)?;
        for i in 0..count {
            let cov_off = r.u32(mark_sets_off + 4 + i * 4)? as usize;
            if cov_off > 0 {
                read_coverage(&r, mark_sets_off + cov_off, num_glyphs)?;
            }
        }
    }
    Ok(())
}

struct Reader<'a> {
    data: &'a [u8],
    tag: &'static str,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], tag: &'static str) -> Self {
        Self { data, tag }
    }
    fn fail(&self, message: impl AsRef<str>) -> SubsetError {
        SubsetError::new(
            "Fontisan::SubsettingError",
            format!("{}: {}", self.tag, message.as_ref()),
        )
    }
    fn need(&self, off: usize, len: usize) -> Result<(), SubsetError> {
        if off.saturating_add(len) > self.data.len() {
            return Err(self.fail(format!(
                "range [{off}, {}) outside table size {}",
                off.saturating_add(len),
                self.data.len()
            )));
        }
        Ok(())
    }
    fn u16(&self, off: usize) -> Result<u16, SubsetError> {
        self.need(off, 2)?;
        Ok(u16::from_be_bytes([self.data[off], self.data[off + 1]]))
    }
    fn i16(&self, off: usize) -> Result<i16, SubsetError> {
        Ok(self.u16(off)? as i16)
    }
    fn u32(&self, off: usize) -> Result<u32, SubsetError> {
        self.need(off, 4)?;
        Ok(u32::from_be_bytes([
            self.data[off],
            self.data[off + 1],
            self.data[off + 2],
            self.data[off + 3],
        ]))
    }
}

fn validate_layout(
    data: &[u8],
    num_glyphs: u32,
    gpos: bool,
    tag: &'static str,
) -> Result<(), SubsetError> {
    let r = Reader::new(data, tag);
    r.need(0, 10)?;
    let major = r.u16(0)?;
    let minor = r.u16(2)?;
    if !(major == 1 && (minor == 0 || minor == 1)) {
        return Err(r.fail(format!("unsupported layout version {major}.{minor}")));
    }
    let header_len = if minor >= 1 { 14 } else { 10 };
    r.need(0, header_len)?;
    let script_off = usize::from(r.u16(4)?);
    let feature_off = usize::from(r.u16(6)?);
    let lookup_off = usize::from(r.u16(8)?);
    let feature_var_off = if minor >= 1 { r.u32(10)? as usize } else { 0 };

    let lookup_count = validate_lookup_list(&r, lookup_off, num_glyphs, gpos)?;
    if feature_off > 0 {
        validate_feature_list(&r, feature_off, lookup_count)?;
    }
    if script_off > 0 {
        validate_script_list(&r, script_off)?;
    }
    if feature_var_off > 0 {
        r.need(feature_var_off, 8)?;
    }
    Ok(())
}

fn validate_script_list(r: &Reader<'_>, abs: usize) -> Result<(), SubsetError> {
    r.need(abs, 2)?;
    let count = usize::from(r.u16(abs)?);
    r.need(abs, 2 + count * 6)?;
    for i in 0..count {
        let rec = abs + 2 + i * 6;
        let off = usize::from(r.u16(rec + 4)?);
        let script = abs + off;
        r.need(script, 4)?;
        let default_off = usize::from(r.u16(script)?);
        let lang_count = usize::from(r.u16(script + 2)?);
        r.need(script, 4 + lang_count * 6)?;
        if default_off > 0 {
            validate_langsys(r, script + default_off)?;
        }
        for j in 0..lang_count {
            let rec2 = script + 4 + j * 6;
            let loff = usize::from(r.u16(rec2 + 4)?);
            if loff > 0 {
                validate_langsys(r, script + loff)?;
            }
        }
    }
    Ok(())
}

fn validate_langsys(r: &Reader<'_>, abs: usize) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    let count = usize::from(r.u16(abs + 4)?);
    r.need(abs, 6 + count * 2)?;
    Ok(())
}

fn validate_feature_list(
    r: &Reader<'_>,
    abs: usize,
    lookup_count: usize,
) -> Result<usize, SubsetError> {
    if abs == 0 {
        return Ok(0);
    }
    r.need(abs, 2)?;
    let count = usize::from(r.u16(abs)?);
    r.need(abs, 2 + count * 6)?;
    for i in 0..count {
        let rec = abs + 2 + i * 6;
        let off = usize::from(r.u16(rec + 4)?);
        let feature = abs + off;
        r.need(feature, 4)?;
        let lookup_total = usize::from(r.u16(feature + 2)?);
        r.need(feature, 4 + lookup_total * 2)?;
        for j in 0..lookup_total {
            let index = usize::from(r.u16(feature + 4 + j * 2)?);
            if index >= lookup_count {
                return Err(r.fail(format!(
                    "feature lookup index {index} >= lookupCount {lookup_count}"
                )));
            }
        }
    }
    Ok(count)
}

fn validate_lookup_list(
    r: &Reader<'_>,
    abs: usize,
    num_glyphs: u32,
    gpos: bool,
) -> Result<usize, SubsetError> {
    r.need(abs, 2)?;
    let count = usize::from(r.u16(abs)?);
    r.need(abs, 2 + count * 2)?;
    for i in 0..count {
        let off = usize::from(r.u16(abs + 2 + i * 2)?);
        validate_lookup(r, abs + off, num_glyphs, gpos, Some(count), 0)?;
    }
    Ok(count)
}

fn validate_lookup(
    r: &Reader<'_>,
    abs: usize,
    num_glyphs: u32,
    gpos: bool,
    lookup_count: Option<usize>,
    depth: usize,
) -> Result<(), SubsetError> {
    if depth > 4 {
        return Err(r.fail("lookup nesting too deep"));
    }
    r.need(abs, 6)?;
    let lookup_type = r.u16(abs)?;
    let flag = r.u16(abs + 2)?;
    let sub_count = usize::from(r.u16(abs + 4)?);
    let header_size = 6 + sub_count * 2 + if flag & 0x0010 == 0 { 0 } else { 2 };
    r.need(abs, header_size)?;
    for i in 0..sub_count {
        let off = usize::from(r.u16(abs + 6 + i * 2)?);
        let sub_abs = abs + off;
        validate_subtable(
            r,
            sub_abs,
            lookup_type,
            num_glyphs,
            gpos,
            lookup_count,
            depth,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_subtable(
    r: &Reader<'_>,
    abs: usize,
    lookup_type: u16,
    num_glyphs: u32,
    gpos: bool,
    lookup_count: Option<usize>,
    depth: usize,
) -> Result<(), SubsetError> {
    if depth > 4 {
        return Err(r.fail("lookup nesting too deep"));
    }
    let ext_type = if gpos { 9 } else { 7 };
    if lookup_type == ext_type {
        r.need(abs, 8)?;
        if r.u16(abs)? != 1 {
            return Err(r.fail("extension subtable format must be 1"));
        }
        let inner_type = r.u16(abs + 2)?;
        let inner_off = r.u32(abs + 4)? as usize;
        return validate_subtable(
            r,
            abs + inner_off,
            inner_type,
            num_glyphs,
            gpos,
            lookup_count,
            depth + 1,
        );
    }
    if gpos {
        validate_gpos_subtable(r, abs, lookup_type, num_glyphs, lookup_count)
    } else {
        validate_gsub_subtable(r, abs, lookup_type, num_glyphs, lookup_count)
    }
}

// ---------- GSUB subtables ----------

fn validate_gsub_subtable(
    r: &Reader<'_>,
    abs: usize,
    lookup_type: u16,
    num: u32,
    lookup_count: Option<usize>,
) -> Result<(), SubsetError> {
    match lookup_type {
        1 => validate_single_subst(r, abs, num),
        2 => validate_multiple_subst(r, abs, num),
        3 => validate_alternate_subst(r, abs, num),
        4 => validate_ligature_subst(r, abs, num),
        5 => validate_context(r, abs, num, lookup_count),
        6 => validate_chain_context(r, abs, num, lookup_count),
        8 => validate_reverse_chain(r, abs, num),
        other => Err(r.fail(format!("unsupported GSUB lookup type {other}"))),
    }
}

fn validate_single_subst(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    let fmt = r.u16(abs)?;
    let cov_off = usize::from(r.u16(abs + 2)?);
    let glyphs = read_coverage(r, abs + cov_off, num)?;
    match fmt {
        1 => {
            let delta = r.i16(abs + 4)?;
            for &gid in &glyphs {
                let mapped = (u32::from(gid) + delta as u32) & 0xFFFF;
                if mapped >= num {
                    return Err(r.fail(format!("substitute glyph {mapped} >= numGlyphs")));
                }
            }
            Ok(())
        }
        2 => {
            let count = usize::from(r.u16(abs + 4)?);
            r.need(abs, 6 + count * 2)?;
            if glyphs.len() != count {
                return Err(r.fail("coverage count mismatch"));
            }
            for i in 0..count {
                let gid = r.u16(abs + 6 + i * 2)?;
                if u32::from(gid) >= num {
                    return Err(r.fail(format!("substitute glyph {gid} >= numGlyphs")));
                }
            }
            Ok(())
        }
        other => Err(r.fail(format!("unsupported SingleSubst format {other}"))),
    }
}

fn validate_multiple_subst(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    if r.u16(abs)? != 1 {
        return Err(r.fail("MultipleSubst format must be 1"));
    }
    let cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
    let count = usize::from(r.u16(abs + 4)?);
    r.need(abs, 6 + count * 2)?;
    if cov.len() != count {
        return Err(r.fail("coverage count mismatch"));
    }
    for i in 0..count {
        let seq = abs + usize::from(r.u16(abs + 6 + i * 2)?);
        r.need(seq, 2)?;
        let glyph_count = usize::from(r.u16(seq)?);
        r.need(seq, 2 + glyph_count * 2)?;
        for j in 0..glyph_count {
            let gid = r.u16(seq + 2 + j * 2)?;
            if u32::from(gid) >= num {
                return Err(r.fail(format!("substitute glyph {gid} >= numGlyphs")));
            }
        }
    }
    Ok(())
}

fn validate_alternate_subst(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    if r.u16(abs)? != 1 {
        return Err(r.fail("AlternateSubst format must be 1"));
    }
    let cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
    let count = usize::from(r.u16(abs + 4)?);
    r.need(abs, 6 + count * 2)?;
    if cov.len() != count {
        return Err(r.fail("coverage count mismatch"));
    }
    for i in 0..count {
        let set = abs + usize::from(r.u16(abs + 6 + i * 2)?);
        r.need(set, 2)?;
        let glyph_count = usize::from(r.u16(set)?);
        r.need(set, 2 + glyph_count * 2)?;
        for j in 0..glyph_count {
            let gid = r.u16(set + 2 + j * 2)?;
            if u32::from(gid) >= num {
                return Err(r.fail(format!("alternate glyph {gid} >= numGlyphs")));
            }
        }
    }
    Ok(())
}

fn validate_ligature_subst(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    if r.u16(abs)? != 1 {
        return Err(r.fail("LigatureSubst format must be 1"));
    }
    let cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
    let count = usize::from(r.u16(abs + 4)?);
    r.need(abs, 6 + count * 2)?;
    if cov.len() != count {
        return Err(r.fail("coverage count mismatch"));
    }
    for i in 0..count {
        let set = abs + usize::from(r.u16(abs + 6 + i * 2)?);
        r.need(set, 2)?;
        let lig_count = usize::from(r.u16(set)?);
        r.need(set, 2 + lig_count * 2)?;
        for j in 0..lig_count {
            let lig = set + usize::from(r.u16(set + 2 + j * 2)?);
            r.need(lig, 4)?;
            let glyph = r.u16(lig)?;
            if u32::from(glyph) >= num {
                return Err(r.fail(format!("ligature glyph {glyph} >= numGlyphs")));
            }
            let comp_count = usize::from(r.u16(lig + 2)?);
            if comp_count == 0 {
                return Err(r.fail("ligature has no components"));
            }
            r.need(lig, 4 + (comp_count - 1) * 2)?;
            for k in 0..(comp_count - 1) {
                let gid = r.u16(lig + 4 + k * 2)?;
                if u32::from(gid) >= num {
                    return Err(r.fail(format!("ligature component {gid} >= numGlyphs")));
                }
            }
        }
    }
    Ok(())
}

fn validate_reverse_chain(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 8)?;
    if r.u16(abs)? != 1 {
        return Err(r.fail("ReverseChainSingleSubst format must be 1"));
    }
    let cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
    let mut pos = abs + 4;
    let back_count = usize::from(r.u16(pos)?);
    pos += 2;
    r.need(pos, back_count * 2)?;
    for i in 0..back_count {
        read_coverage(r, abs + usize::from(r.u16(pos + i * 2)?), num)?;
    }
    pos += back_count * 2;
    let look_count = usize::from(r.u16(pos)?);
    pos += 2;
    r.need(pos, look_count * 2)?;
    for i in 0..look_count {
        read_coverage(r, abs + usize::from(r.u16(pos + i * 2)?), num)?;
    }
    pos += look_count * 2;
    let glyph_count = usize::from(r.u16(pos)?);
    pos += 2;
    r.need(pos, glyph_count * 2)?;
    if cov.len() != glyph_count {
        return Err(r.fail("coverage count mismatch"));
    }
    for i in 0..glyph_count {
        let gid = r.u16(pos + i * 2)?;
        if u32::from(gid) >= num {
            return Err(r.fail(format!("substitute glyph {gid} >= numGlyphs")));
        }
    }
    Ok(())
}

fn validate_context(
    r: &Reader<'_>,
    abs: usize,
    num: u32,
    lookup_count: Option<usize>,
) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    let fmt = r.u16(abs)?;
    match fmt {
        1 => {
            let cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
            let set_count = usize::from(r.u16(abs + 4)?);
            r.need(abs, 6 + set_count * 2)?;
            if cov.len() != set_count {
                return Err(r.fail("coverage count mismatch"));
            }
            for i in 0..set_count {
                let off = usize::from(r.u16(abs + 6 + i * 2)?);
                if off == 0 {
                    continue;
                }
                let set = abs + off;
                r.need(set, 2)?;
                let rule_count = usize::from(r.u16(set)?);
                r.need(set, 2 + rule_count * 2)?;
                for j in 0..rule_count {
                    let rule = set + usize::from(r.u16(set + 2 + j * 2)?);
                    validate_context_rule(r, rule, num, lookup_count, false, None)?;
                }
            }
            Ok(())
        }
        2 => {
            read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
            let class_def_off = usize::from(r.u16(abs + 4)?);
            let set_count = usize::from(r.u16(abs + 6)?);
            r.need(abs, 8 + set_count * 2)?;
            if class_def_off == 0 {
                return Err(r.fail("null classDef in context format 2"));
            }
            validate_class_def(r, abs + class_def_off, num, Some(set_count))?;
            for i in 0..set_count {
                let off = usize::from(r.u16(abs + 8 + i * 2)?);
                if off == 0 {
                    continue;
                }
                let set = abs + off;
                r.need(set, 2)?;
                let rule_count = usize::from(r.u16(set)?);
                r.need(set, 2 + rule_count * 2)?;
                for j in 0..rule_count {
                    let rule = set + usize::from(r.u16(set + 2 + j * 2)?);
                    validate_context_rule(r, rule, num, lookup_count, true, Some(set_count))?;
                }
            }
            Ok(())
        }
        3 => {
            r.need(abs, 6)?;
            let glyph_count = usize::from(r.u16(abs + 2)?);
            let seq_count = usize::from(r.u16(abs + 4)?);
            let mut pos = abs + 6;
            r.need(pos, glyph_count * 2)?;
            for i in 0..glyph_count {
                read_coverage(r, abs + usize::from(r.u16(pos + i * 2)?), num)?;
            }
            pos += glyph_count * 2;
            r.need(pos, seq_count * 4)?;
            validate_seq_lookup_records(r, pos, seq_count, glyph_count, lookup_count)
        }
        other => Err(r.fail(format!("unsupported context format {other}"))),
    }
}

fn validate_context_rule(
    r: &Reader<'_>,
    rule: usize,
    num: u32,
    lookup_count: Option<usize>,
    class_based: bool,
    class_limit: Option<usize>,
) -> Result<(), SubsetError> {
    r.need(rule, 4)?;
    let glyph_count = usize::from(r.u16(rule)?);
    let seq_count = usize::from(r.u16(rule + 2)?);
    if glyph_count == 0 {
        return Err(r.fail("context rule has no glyphs"));
    }
    let mut pos = rule + 4;
    r.need(pos, (glyph_count - 1) * 2)?;
    for i in 0..(glyph_count - 1) {
        let value = usize::from(r.u16(pos + i * 2)?);
        if class_based {
            if value >= class_limit.unwrap_or(0) {
                return Err(r.fail(format!("class {value} >= classSetCount")));
            }
        } else if value >= num as usize {
            return Err(r.fail(format!("context glyph {value} >= numGlyphs")));
        }
    }
    pos += (glyph_count - 1) * 2;
    r.need(pos, seq_count * 4)?;
    validate_seq_lookup_records(r, pos, seq_count, glyph_count, lookup_count)
}

fn validate_seq_lookup_records(
    r: &Reader<'_>,
    pos: usize,
    count: usize,
    glyph_count: usize,
    lookup_count: Option<usize>,
) -> Result<(), SubsetError> {
    for i in 0..count {
        let seq_index = usize::from(r.u16(pos + i * 4)?);
        let lookup_index = usize::from(r.u16(pos + i * 4 + 2)?);
        if seq_index >= glyph_count {
            return Err(r.fail(format!("sequence index {seq_index} >= glyphCount")));
        }
        if let Some(limit) = lookup_count {
            if lookup_index >= limit {
                return Err(r.fail(format!(
                    "lookup index {lookup_index} >= lookupCount {limit}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_chain_context(
    r: &Reader<'_>,
    abs: usize,
    num: u32,
    lookup_count: Option<usize>,
) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    let fmt = r.u16(abs)?;
    match fmt {
        1 => {
            let cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
            let set_count = usize::from(r.u16(abs + 4)?);
            r.need(abs, 6 + set_count * 2)?;
            if cov.len() != set_count {
                return Err(r.fail("coverage count mismatch"));
            }
            for i in 0..set_count {
                let off = usize::from(r.u16(abs + 6 + i * 2)?);
                if off == 0 {
                    continue;
                }
                let set = abs + off;
                r.need(set, 2)?;
                let rule_count = usize::from(r.u16(set)?);
                r.need(set, 2 + rule_count * 2)?;
                for j in 0..rule_count {
                    let rule = set + usize::from(r.u16(set + 2 + j * 2)?);
                    validate_chain_rule(r, rule, num, lookup_count, false, None)?;
                }
            }
            Ok(())
        }
        2 => {
            read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
            let back_cd = usize::from(r.u16(abs + 4)?);
            let input_cd = usize::from(r.u16(abs + 6)?);
            let look_cd = usize::from(r.u16(abs + 8)?);
            let set_count = usize::from(r.u16(abs + 10)?);
            r.need(abs, 12 + set_count * 2)?;
            if back_cd == 0 || input_cd == 0 || look_cd == 0 {
                return Err(r.fail("null classDef in chaining context format 2"));
            }
            validate_class_def(r, abs + back_cd, num, Some(set_count))?;
            validate_class_def(r, abs + input_cd, num, Some(set_count))?;
            validate_class_def(r, abs + look_cd, num, Some(set_count))?;
            for i in 0..set_count {
                let off = usize::from(r.u16(abs + 12 + i * 2)?);
                if off == 0 {
                    continue;
                }
                let set = abs + off;
                r.need(set, 2)?;
                let rule_count = usize::from(r.u16(set)?);
                r.need(set, 2 + rule_count * 2)?;
                for j in 0..rule_count {
                    let rule = set + usize::from(r.u16(set + 2 + j * 2)?);
                    validate_chain_rule(r, rule, num, lookup_count, true, Some(set_count))?;
                }
            }
            Ok(())
        }
        3 => {
            let mut pos = abs + 2;
            let (next, _back) = validate_chain_coverage_array(r, abs, pos, num)?;
            pos = next;
            let (next, input_count) = validate_chain_coverage_array(r, abs, pos, num)?;
            pos = next;
            let (next, _look) = validate_chain_coverage_array(r, abs, pos, num)?;
            pos = next;
            r.need(pos, 2)?;
            let seq_count = usize::from(r.u16(pos)?);
            pos += 2;
            r.need(pos, seq_count * 4)?;
            validate_seq_lookup_records(r, pos, seq_count, input_count, lookup_count)
        }
        other => Err(r.fail(format!("unsupported chaining context format {other}"))),
    }
}

fn validate_chain_coverage_array(
    r: &Reader<'_>,
    sub_abs: usize,
    mut pos: usize,
    num: u32,
) -> Result<(usize, usize), SubsetError> {
    r.need(pos, 2)?;
    let count = usize::from(r.u16(pos)?);
    pos += 2;
    r.need(pos, count * 2)?;
    for i in 0..count {
        read_coverage(r, sub_abs + usize::from(r.u16(pos + i * 2)?), num)?;
    }
    Ok((pos + count * 2, count))
}

fn validate_chain_rule(
    r: &Reader<'_>,
    rule: usize,
    num: u32,
    lookup_count: Option<usize>,
    class_based: bool,
    class_limit: Option<usize>,
) -> Result<(), SubsetError> {
    let (pos, _) = validate_chain_glyph_array(r, rule, num, class_based, class_limit, false)?;
    let (pos, input_count) =
        validate_chain_glyph_array(r, pos, num, class_based, class_limit, true)?;
    let (mut pos, _) = validate_chain_glyph_array(r, pos, num, class_based, class_limit, false)?;
    r.need(pos, 2)?;
    let count = usize::from(r.u16(pos)?);
    pos += 2;
    r.need(pos, count * 4)?;
    validate_seq_lookup_records(r, pos, count, input_count, lookup_count)
}

fn validate_chain_glyph_array(
    r: &Reader<'_>,
    mut pos: usize,
    num: u32,
    class_based: bool,
    class_limit: Option<usize>,
    input: bool,
) -> Result<(usize, usize), SubsetError> {
    r.need(pos, 2)?;
    let count = usize::from(r.u16(pos)?);
    pos += 2;
    let entries: isize = if input {
        if count == 0 { -1 } else { (count - 1) as isize }
    } else {
        count as isize
    };
    if entries < 0 {
        return Err(r.fail("input glyph count must be >= 1"));
    }
    let entries = entries as usize;
    r.need(pos, entries * 2)?;
    for i in 0..entries {
        let value = usize::from(r.u16(pos + i * 2)?);
        if class_based {
            if value >= class_limit.unwrap_or(0) {
                return Err(r.fail(format!("class {value} >= classSetCount")));
            }
        } else if value >= num as usize {
            return Err(r.fail(format!("chaining context glyph {value} >= numGlyphs")));
        }
    }
    Ok((pos + entries * 2, count))
}

// ---------- GPOS subtables ----------

fn validate_gpos_subtable(
    r: &Reader<'_>,
    abs: usize,
    lookup_type: u16,
    num: u32,
    lookup_count: Option<usize>,
) -> Result<(), SubsetError> {
    match lookup_type {
        1 => validate_single_pos(r, abs, num),
        2 => validate_pair_pos(r, abs, num),
        3 => validate_cursive_pos(r, abs, num),
        4 => validate_mark_base_pos(r, abs, num),
        5 => validate_mark_lig_pos(r, abs, num),
        6 => validate_mark_mark_pos(r, abs, num),
        7 => validate_context(r, abs, num, lookup_count),
        8 => validate_chain_context(r, abs, num, lookup_count),
        other => Err(r.fail(format!("unsupported GPOS lookup type {other}"))),
    }
}

fn value_record_size(fmt: u16) -> usize {
    (fmt & 0x00FF).count_ones() as usize * 2
}

fn validate_single_pos(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    let fmt = r.u16(abs)?;
    let cov_off = usize::from(r.u16(abs + 2)?);
    let value_format = r.u16(abs + 4)?;
    if value_format & !0x00FF != 0 {
        return Err(r.fail("reserved valueFormat bits"));
    }
    let cov = read_coverage(r, abs + cov_off, num)?;
    let size = value_record_size(value_format);
    match fmt {
        1 => {
            r.need(abs, 6 + size)?;
            validate_value_record(r, abs + 6, value_format, abs)
        }
        2 => {
            let count = usize::from(r.u16(abs + 6)?);
            r.need(abs, 8 + count * size)?;
            if cov.len() != count {
                return Err(r.fail("coverage count mismatch"));
            }
            for i in 0..count {
                validate_value_record(r, abs + 8 + i * size, value_format, abs)?;
            }
            Ok(())
        }
        other => Err(r.fail(format!("unsupported SinglePos format {other}"))),
    }
}

fn validate_value_record(
    r: &Reader<'_>,
    abs: usize,
    value_format: u16,
    base: usize,
) -> Result<(), SubsetError> {
    let mut index = (value_format & 0x000F).count_ones() as usize;
    for bit in [0x0010u16, 0x0020, 0x0040, 0x0080] {
        if value_format & bit == 0 {
            continue;
        }
        let off = usize::from(r.u16(abs + index * 2)?);
        if off > 0 {
            r.need(base + off, 6)?;
        }
        index += 1;
    }
    Ok(())
}

fn validate_pair_pos(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 10)?;
    let fmt = r.u16(abs)?;
    let cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
    let fmt1 = r.u16(abs + 4)?;
    let fmt2 = r.u16(abs + 6)?;
    if (fmt1 & !0x00FF != 0) || (fmt2 & !0x00FF != 0) {
        return Err(r.fail("reserved pair valueFormat bits"));
    }
    let size1 = value_record_size(fmt1);
    let size2 = value_record_size(fmt2);
    match fmt {
        1 => {
            let set_count = usize::from(r.u16(abs + 8)?);
            r.need(abs, 10 + set_count * 2)?;
            if cov.len() != set_count {
                return Err(r.fail("coverage count mismatch"));
            }
            for i in 0..set_count {
                let set = abs + usize::from(r.u16(abs + 10 + i * 2)?);
                r.need(set, 2)?;
                let pair_count = usize::from(r.u16(set)?);
                let rec_size = 2 + size1 + size2;
                r.need(set, 2 + pair_count * rec_size)?;
                for j in 0..pair_count {
                    let rec = set + 2 + j * rec_size;
                    let second = r.u16(rec)?;
                    if u32::from(second) >= num {
                        return Err(r.fail(format!("second glyph {second} >= numGlyphs")));
                    }
                    validate_value_record(r, rec + 2, fmt1, abs)?;
                    validate_value_record(r, rec + 2 + size1, fmt2, abs)?;
                }
            }
            Ok(())
        }
        2 => {
            let cd1_off = usize::from(r.u16(abs + 8)?);
            let cd2_off = usize::from(r.u16(abs + 10)?);
            let c1 = usize::from(r.u16(abs + 12)?);
            let c2 = usize::from(r.u16(abs + 14)?);
            r.need(abs, 16)?;
            if cd1_off == 0 || cd2_off == 0 {
                return Err(r.fail("null classDef in PairPos format 2"));
            }
            validate_class_def(r, abs + cd1_off, num, None)?;
            validate_class_def(r, abs + cd2_off, num, None)?;
            let rec_size = size1 + size2;
            let total = c1 * c2 * rec_size;
            r.need(abs, 16 + total)?;
            if (fmt1 | fmt2) & 0x00F0 != 0 {
                for i in 0..c1 {
                    for j in 0..c2 {
                        let rec = abs + 16 + (i * c2 + j) * rec_size;
                        validate_value_record(r, rec, fmt1, abs)?;
                        validate_value_record(r, rec + size1, fmt2, abs)?;
                    }
                }
            }
            Ok(())
        }
        other => Err(r.fail(format!("unsupported PairPos format {other}"))),
    }
}

fn validate_anchor(r: &Reader<'_>, abs: usize) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    let fmt = r.u16(abs)?;
    match fmt {
        1 => r.need(abs, 6),
        2 => r.need(abs, 8),
        3 => {
            r.need(abs, 10)?;
            let x_dev = usize::from(r.u16(abs + 6)?);
            let y_dev = usize::from(r.u16(abs + 8)?);
            if x_dev > 0 {
                r.need(abs + x_dev, 6)?;
            }
            if y_dev > 0 {
                r.need(abs + y_dev, 6)?;
            }
            Ok(())
        }
        other => Err(r.fail(format!("unsupported Anchor format {other}"))),
    }
}

fn validate_cursive_pos(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 6)?;
    if r.u16(abs)? != 1 {
        return Err(r.fail("CursivePos format must be 1"));
    }
    let cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
    let count = usize::from(r.u16(abs + 4)?);
    r.need(abs, 6 + count * 4)?;
    if cov.len() != count {
        return Err(r.fail("coverage count mismatch"));
    }
    for i in 0..count {
        let rec = abs + 6 + i * 4;
        let entry = usize::from(r.u16(rec)?);
        let exit_o = usize::from(r.u16(rec + 2)?);
        if entry > 0 {
            validate_anchor(r, abs + entry)?;
        }
        if exit_o > 0 {
            validate_anchor(r, abs + exit_o)?;
        }
    }
    Ok(())
}

fn validate_mark_array(
    r: &Reader<'_>,
    abs: usize,
    num_classes: usize,
) -> Result<usize, SubsetError> {
    r.need(abs, 2)?;
    let count = usize::from(r.u16(abs)?);
    r.need(abs, 2 + count * 4)?;
    for i in 0..count {
        let rec = abs + 2 + i * 4;
        let mark_class = usize::from(r.u16(rec)?);
        if mark_class >= num_classes {
            return Err(r.fail(format!("mark class {mark_class} >= markClassCount")));
        }
        let anchor_off = usize::from(r.u16(rec + 2)?);
        if anchor_off == 0 {
            return Err(r.fail("null mark anchor"));
        }
        validate_anchor(r, abs + anchor_off)?;
    }
    Ok(count)
}

fn validate_anchor_array(
    r: &Reader<'_>,
    abs: usize,
    num_classes: usize,
) -> Result<usize, SubsetError> {
    r.need(abs, 2)?;
    let count = usize::from(r.u16(abs)?);
    r.need(abs, 2 + count * num_classes * 2)?;
    for i in 0..count {
        for j in 0..num_classes {
            let off = usize::from(r.u16(abs + 2 + (i * num_classes + j) * 2)?);
            if off > 0 {
                validate_anchor(r, abs + off)?;
            }
        }
    }
    Ok(count)
}

fn validate_mark_base_pos(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 12)?;
    if r.u16(abs)? != 1 {
        return Err(r.fail("MarkBasePos format must be 1"));
    }
    let mark_cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
    let base_cov = read_coverage(r, abs + usize::from(r.u16(abs + 4)?), num)?;
    let classes = usize::from(r.u16(abs + 6)?);
    let mark_array = abs + usize::from(r.u16(abs + 8)?);
    let base_array = abs + usize::from(r.u16(abs + 10)?);
    let mark_count = validate_mark_array(r, mark_array, classes)?;
    let base_count = validate_anchor_array(r, base_array, classes)?;
    if mark_count != mark_cov.len() {
        return Err(r.fail("mark coverage count mismatch"));
    }
    if base_count != base_cov.len() {
        return Err(r.fail("base coverage count mismatch"));
    }
    Ok(())
}

fn validate_mark_mark_pos(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 12)?;
    if r.u16(abs)? != 1 {
        return Err(r.fail("MarkMarkPos format must be 1"));
    }
    let mark1_cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
    let mark2_cov = read_coverage(r, abs + usize::from(r.u16(abs + 4)?), num)?;
    let classes = usize::from(r.u16(abs + 6)?);
    let mark1_array = abs + usize::from(r.u16(abs + 8)?);
    let mark2_array = abs + usize::from(r.u16(abs + 10)?);
    let mark1_count = validate_mark_array(r, mark1_array, classes)?;
    let mark2_count = validate_anchor_array(r, mark2_array, classes)?;
    if mark1_count != mark1_cov.len() {
        return Err(r.fail("mark1 coverage count mismatch"));
    }
    if mark2_count != mark2_cov.len() {
        return Err(r.fail("mark2 coverage count mismatch"));
    }
    Ok(())
}

fn validate_mark_lig_pos(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 12)?;
    if r.u16(abs)? != 1 {
        return Err(r.fail("MarkLigPos format must be 1"));
    }
    let mark_cov = read_coverage(r, abs + usize::from(r.u16(abs + 2)?), num)?;
    let lig_cov = read_coverage(r, abs + usize::from(r.u16(abs + 4)?), num)?;
    let classes = usize::from(r.u16(abs + 6)?);
    let mark_array = abs + usize::from(r.u16(abs + 8)?);
    let lig_array = abs + usize::from(r.u16(abs + 10)?);
    let mark_count = validate_mark_array(r, mark_array, classes)?;
    r.need(lig_array, 2)?;
    let lig_count = usize::from(r.u16(lig_array)?);
    r.need(lig_array, 2 + lig_count * 2)?;
    if mark_count != mark_cov.len() {
        return Err(r.fail("mark coverage count mismatch"));
    }
    if lig_count != lig_cov.len() {
        return Err(r.fail("ligature coverage count mismatch"));
    }
    for i in 0..lig_count {
        let off = usize::from(r.u16(lig_array + 2 + i * 2)?);
        if off == 0 {
            return Err(r.fail("null LigatureAttach offset"));
        }
        let attach = lig_array + off;
        r.need(attach, 2)?;
        let comp_count = usize::from(r.u16(attach)?);
        r.need(attach, 2 + comp_count * classes * 2)?;
        for c in 0..comp_count {
            for k in 0..classes {
                let anchor_off = usize::from(r.u16(attach + 2 + (c * classes + k) * 2)?);
                if anchor_off > 0 {
                    validate_anchor(r, attach + anchor_off)?;
                }
            }
        }
    }
    Ok(())
}

// ---------- coverage / classdef ----------

fn read_coverage(r: &Reader<'_>, abs: usize, num: u32) -> Result<Vec<u16>, SubsetError> {
    r.need(abs, 4)?;
    let fmt = r.u16(abs)?;
    let glyphs = match fmt {
        1 => {
            let count = usize::from(r.u16(abs + 2)?);
            r.need(abs, 4 + count * 2)?;
            let mut glyphs = Vec::with_capacity(count);
            for i in 0..count {
                glyphs.push(r.u16(abs + 4 + i * 2)?);
            }
            for pair in glyphs.windows(2) {
                if pair[1] <= pair[0] {
                    return Err(r.fail("Coverage glyphs are not strictly sorted"));
                }
            }
            glyphs
        }
        2 => {
            let count = usize::from(r.u16(abs + 2)?);
            r.need(abs, 4 + count * 6)?;
            let mut glyphs = Vec::new();
            let mut expected = 0u32;
            let mut prev_end: i64 = -1;
            for i in 0..count {
                let rec = abs + 4 + i * 6;
                let start_g = r.u16(rec)?;
                let end_g = r.u16(rec + 2)?;
                let start_index = u32::from(r.u16(rec + 4)?);
                if end_g < start_g {
                    return Err(r.fail("Coverage range start exceeds end"));
                }
                if i64::from(start_g) <= prev_end {
                    return Err(r.fail("Coverage ranges overlap or are unsorted"));
                }
                if start_index != expected {
                    return Err(r.fail("Coverage range index mismatch"));
                }
                for g in start_g..=end_g {
                    glyphs.push(g);
                    if g == u16::MAX {
                        break;
                    }
                }
                expected += u32::from(end_g - start_g) + 1;
                prev_end = i64::from(end_g);
            }
            glyphs
        }
        other => return Err(r.fail(format!("unsupported Coverage format {other}"))),
    };
    for &gid in &glyphs {
        if u32::from(gid) >= num {
            return Err(r.fail(format!("coverage glyph {gid} >= numGlyphs")));
        }
    }
    Ok(glyphs)
}

fn validate_class_def(
    r: &Reader<'_>,
    abs: usize,
    num: u32,
    max_class: Option<usize>,
) -> Result<(), SubsetError> {
    r.need(abs, 4)?;
    let fmt = r.u16(abs)?;
    match fmt {
        1 => {
            let start_g = r.u16(abs + 2)?;
            let count = usize::from(r.u16(abs + 4)?);
            r.need(abs, 6 + count * 2)?;
            for i in 0..count {
                let gid = u32::from(start_g) + i as u32;
                if gid >= num {
                    return Err(r.fail(format!("classDef glyph {gid} >= numGlyphs")));
                }
                let value = usize::from(r.u16(abs + 6 + i * 2)?);
                if let Some(limit) = max_class {
                    if value >= limit {
                        return Err(r.fail(format!("class {value} >= class count")));
                    }
                }
            }
            Ok(())
        }
        2 => {
            let count = usize::from(r.u16(abs + 2)?);
            r.need(abs, 4 + count * 6)?;
            let mut prev_end: i64 = -1;
            for i in 0..count {
                let rec = abs + 4 + i * 6;
                let start_g = r.u16(rec)?;
                let end_g = r.u16(rec + 2)?;
                let value = usize::from(r.u16(rec + 4)?);
                if end_g < start_g {
                    return Err(r.fail("classDef range start exceeds end"));
                }
                if i64::from(start_g) <= prev_end {
                    return Err(r.fail("classDef ranges overlap or are unsorted"));
                }
                if u32::from(end_g) >= num {
                    return Err(r.fail(format!("classDef glyph {end_g} >= numGlyphs")));
                }
                if let Some(limit) = max_class {
                    if value >= limit {
                        return Err(r.fail(format!("class {value} >= class count")));
                    }
                }
                prev_end = i64::from(end_g);
            }
            Ok(())
        }
        other => Err(r.fail(format!("unsupported ClassDef format {other}"))),
    }
}

fn validate_attach_list(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 4)?;
    let cov = read_coverage(r, abs + usize::from(r.u16(abs)?), num)?;
    let count = usize::from(r.u16(abs + 2)?);
    r.need(abs, 4 + count * 2)?;
    if cov.len() != count {
        return Err(r.fail("coverage count mismatch"));
    }
    for i in 0..count {
        let off = usize::from(r.u16(abs + 4 + i * 2)?);
        if off == 0 {
            continue;
        }
        let point = abs + off;
        r.need(point, 2)?;
        let point_count = usize::from(r.u16(point)?);
        r.need(point, 2 + point_count * 2)?;
    }
    Ok(())
}

fn validate_lig_caret_list(r: &Reader<'_>, abs: usize, num: u32) -> Result<(), SubsetError> {
    r.need(abs, 4)?;
    let cov = read_coverage(r, abs + usize::from(r.u16(abs)?), num)?;
    let count = usize::from(r.u16(abs + 2)?);
    r.need(abs, 4 + count * 2)?;
    if cov.len() != count {
        return Err(r.fail("coverage count mismatch"));
    }
    for i in 0..count {
        let off = usize::from(r.u16(abs + 4 + i * 2)?);
        let lig = abs + off;
        r.need(lig, 2)?;
        let caret_count = usize::from(r.u16(lig)?);
        r.need(lig, 2 + caret_count * 2)?;
        for j in 0..caret_count {
            let caret = lig + usize::from(r.u16(lig + 2 + j * 2)?);
            r.need(caret, 4)?;
            let fmt = r.u16(caret)?;
            match fmt {
                1 => r.need(caret, 4)?,
                2 => r.need(caret, 6)?,
                3 => {
                    r.need(caret, 6)?;
                    let dev_off = usize::from(r.u16(caret + 4)?);
                    if dev_off > 0 {
                        r.need(caret + dev_off, 6)?;
                    }
                }
                other => return Err(r.fail(format!("unsupported CaretValue format {other}"))),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16s(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_be_bytes()).collect()
    }

    #[test]
    fn rejects_out_of_range_glyph_in_gpos_coverage() {
        // GPOS: header -> LookupList -> SinglePos format 1 coverage {5}.
        let mut lookup_list = u16s(&[1, 4]);
        lookup_list.extend(u16s(&[1, 0, 1, 8]));
        lookup_list.extend(u16s(&[1, 6, 0]));
        lookup_list.extend(u16s(&[1, 1, 5]));
        let mut gpos = u16s(&[1, 0, 0, 0, 10]);
        gpos.extend(lookup_list);
        let err = validate_gpos(&gpos, 5).expect_err("coverage glyph 5");
        assert_eq!(err.class, "Fontisan::SubsettingError");
        assert!(
            err.message.contains("coverage glyph 5 >= numGlyphs"),
            "{}",
            err.message
        );
        validate_gpos(&gpos, 6).expect("glyph 5 is in range for 6 glyphs");
    }

    #[test]
    fn rejects_malformed_layout_offsets() {
        let err = validate_gsub(&[0, 1, 0, 0], 3).expect_err("short header");
        assert!(err.message.starts_with("GSUB:"), "{}", err.message);
        let err = validate_gdef(&[0, 1, 0, 0], 3).expect_err("short gdef");
        assert!(err.message.starts_with("GDEF:"), "{}", err.message);
    }
}
