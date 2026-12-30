//! Own-code layout-aware subsetting for GSUB, GPOS and GDEF (fontist/fontisan#497).
//!
//! Layout tables are rewritten to the retained glyph set: glyph IDs are
//! remapped through [`Mapping`], empty subtables are dropped, and lookups keep
//! their lookup-list slots (a dropped lookup becomes an empty lookup with zero
//! subtables) so FeatureList/ScriptList indices stay valid without rewriting
//! them.

use std::collections::btree_map::Entry as BTreeEntry;
use std::collections::{BTreeMap, BTreeSet};

use super::Mapping;

fn u16be(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn u32be(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn i16be(d: &[u8], o: usize) -> Option<i16> {
    u16be(d, o).map(|v| v as i16)
}

fn p16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn p32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn read_coverage(data: &[u8], off: usize) -> Option<Vec<u16>> {
    match u16be(data, off)? {
        1 => {
            let count = usize::from(u16be(data, off + 2)?);
            let mut glyphs = Vec::with_capacity(count);
            for i in 0..count {
                glyphs.push(u16be(data, off + 4 + i * 2)?);
            }
            Some(glyphs)
        }
        2 => {
            let count = usize::from(u16be(data, off + 2)?);
            let mut glyphs = Vec::new();
            for i in 0..count {
                let base = off + 4 + i * 6;
                let start = u16be(data, base)?;
                let end = u16be(data, base + 2)?;
                if end < start {
                    return None;
                }
                for g in start..=end {
                    glyphs.push(g);
                    if glyphs.len() > 65_536 {
                        return None;
                    }
                }
            }
            Some(glyphs)
        }
        _ => None,
    }
}

fn write_coverage(glyphs: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + glyphs.len() * 2);
    p16(&mut out, 1);
    p16(&mut out, glyphs.len() as u16);
    for g in glyphs {
        p16(&mut out, *g);
    }
    out
}

enum ClassDef {
    Format1 {
        start: u16,
        classes: Vec<u16>,
    },
    Format2 {
        ranges: Vec<(u16, u16, u16)>,
        sorted: bool,
    },
}

impl ClassDef {
    fn get(&self, g: u16) -> u16 {
        match self {
            ClassDef::Format1 { start, classes } => {
                let idx = usize::from(g.wrapping_sub(*start));
                classes.get(idx).copied().unwrap_or(0)
            }
            ClassDef::Format2 { ranges, sorted } => {
                if !*sorted {
                    let mut out = 0;
                    for &(s, e, c) in ranges {
                        if g >= s && g <= e {
                            out = c;
                        }
                    }
                    return out;
                }
                let idx = ranges.partition_point(|&(s, _, _)| s <= g);
                if idx == 0 {
                    return 0;
                }
                let (s, e, c) = ranges[idx - 1];
                if g >= s && g <= e { c } else { 0 }
            }
        }
    }

    #[cfg(test)]
    fn to_map(&self) -> BTreeMap<u16, u16> {
        let mut out = BTreeMap::new();
        match self {
            ClassDef::Format1 { start, classes } => {
                for (i, c) in classes.iter().enumerate() {
                    out.insert(start.wrapping_add(i as u16), *c);
                }
            }
            ClassDef::Format2 { ranges, .. } => {
                for &(s, e, c) in ranges {
                    for g in s..=e {
                        out.insert(g, c);
                    }
                }
            }
        }
        out
    }
}

fn read_class_def(data: &[u8], off: usize) -> Option<ClassDef> {
    match u16be(data, off)? {
        1 => {
            let start = u16be(data, off + 2)?;
            let count = usize::from(u16be(data, off + 4)?);
            let mut classes = Vec::with_capacity(count);
            for i in 0..count {
                classes.push(u16be(data, off + 6 + i * 2)?);
            }
            Some(ClassDef::Format1 { start, classes })
        }
        2 => {
            let count = usize::from(u16be(data, off + 2)?);
            let mut ranges: Vec<(u16, u16, u16)> = Vec::with_capacity(count);
            let mut sorted = true;
            for i in 0..count {
                let base = off + 4 + i * 6;
                let start = u16be(data, base)?;
                let end = u16be(data, base + 2)?;
                let class = u16be(data, base + 4)?;
                if end < start {
                    return None;
                }
                if i > 0 {
                    let prev = ranges[i - 1];
                    if start <= prev.1 {
                        sorted = false;
                    }
                }
                ranges.push((start, end, class));
            }
            Some(ClassDef::Format2 { ranges, sorted })
        }
        _ => None,
    }
}

fn write_class_def(map: &BTreeMap<u16, u16>) -> Vec<u8> {
    let mut ranges: Vec<(u16, u16, u16)> = Vec::new();
    for (g, c) in map {
        if *c == 0 {
            continue;
        }
        if let Some(last) = ranges.last_mut() {
            if last.2 == *c && last.1.checked_add(1) == Some(*g) {
                last.1 = *g;
                continue;
            }
        }
        ranges.push((*g, *g, *c));
    }
    let mut out = Vec::with_capacity(4 + ranges.len() * 6);
    p16(&mut out, 2);
    p16(&mut out, ranges.len() as u16);
    for (start, end, class) in ranges {
        p16(&mut out, start);
        p16(&mut out, end);
        p16(&mut out, class);
    }
    out
}

fn subset_coverage(data: &[u8], off: usize, mapping: &Mapping) -> Option<Vec<u8>> {
    let glyphs = read_coverage(data, off)?;
    let mut new = Vec::new();
    for g in glyphs {
        if let Some(ng) = mapping.new_id(u32::from(g)) {
            new.push(ng as u16);
        }
    }
    if new.is_empty() {
        return None;
    }
    Some(write_coverage(&new))
}

fn map_gid(mapping: &Mapping, gid: u16) -> Option<u16> {
    mapping.new_id(u32::from(gid)).map(|v| v as u16)
}

fn read_u16_array(data: &[u8], off: usize) -> Option<Vec<u16>> {
    let count = usize::from(u16be(data, off)?);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(u16be(data, off + 2 + i * 2)?);
    }
    Some(out)
}

/// `Layout.subset_lookup(data, mapping, is_gpos, {})`: standalone lookup
/// subsetting with no lookup-reference remapping (used by the JSTF strategy).
pub(crate) fn subset_lookup_standalone(
    data: &[u8],
    mapping: &Mapping,
    is_gpos: bool,
) -> Option<Vec<u8>> {
    let refs = LookupRefs {
        map: BTreeMap::new(),
    };
    subset_lookup(data, mapping, is_gpos, &refs)
}

pub(crate) fn subset_gsub(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    subset_layout(data, mapping, false)
}

pub(crate) fn subset_gpos(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    subset_layout(data, mapping, true)
}

struct LookupRefs {
    map: BTreeMap<u16, u16>,
}

impl LookupRefs {
    fn identity(alive: &BTreeSet<u16>) -> Self {
        Self {
            map: alive.iter().map(|i| (*i, *i)).collect(),
        }
    }

    fn rewrite(&self, data: &[u8], base: usize, count: usize, out: &mut Vec<u8>) -> Option<usize> {
        let mut kept = 0usize;
        for i in 0..count {
            let seq = u16be(data, base + i * 4)?;
            let idx = u16be(data, base + i * 4 + 2)?;
            if let Some(&new_idx) = self.map.get(&idx) {
                p16(out, seq);
                p16(out, new_idx);
                kept += 1;
            }
        }
        Some(kept)
    }
}

struct FeatureRec {
    tag: [u8; 4],
    lookups: Vec<u16>,
}

fn read_feature_records(data: &[u8], feature_off: usize) -> Option<Vec<FeatureRec>> {
    let count = usize::from(u16be(data, feature_off)?);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let rec = feature_off + 2 + i * 6;
        let tag: [u8; 4] = data.get(rec..rec + 4)?.try_into().ok()?;
        let off = usize::from(u16be(data, rec + 4)?);
        let feat = feature_off.checked_add(off)?;
        let lcount = usize::from(u16be(data, feat + 2)?);
        let mut lookups = Vec::with_capacity(lcount);
        for j in 0..lcount {
            lookups.push(u16be(data, feat + 4 + j * 2)?);
        }
        out.push(FeatureRec { tag, lookups });
    }
    Some(out)
}

fn collect_langsys_features(data: &[u8], abs: usize, out: &mut BTreeSet<u16>) -> Option<()> {
    let req = u16be(data, abs + 2)?;
    if req != 0xFFFF {
        out.insert(req);
    }
    let count = usize::from(u16be(data, abs + 4)?);
    for i in 0..count {
        out.insert(u16be(data, abs + 6 + i * 2)?);
    }
    Some(())
}

fn collect_script_features(data: &[u8], script_off: usize) -> Option<BTreeSet<u16>> {
    let count = usize::from(u16be(data, script_off)?);
    let mut out = BTreeSet::new();
    for i in 0..count {
        let rec = script_off + 2 + i * 6;
        let off = usize::from(u16be(data, rec + 4)?);
        let abs = script_off.checked_add(off)?;
        let default_off = usize::from(u16be(data, abs)?);
        if default_off != 0 {
            collect_langsys_features(data, abs.checked_add(default_off)?, &mut out)?;
        }
        let lang_count = usize::from(u16be(data, abs + 2)?);
        for j in 0..lang_count {
            let lrec = abs + 4 + j * 6;
            let loff = usize::from(u16be(data, lrec + 4)?);
            collect_langsys_features(data, abs.checked_add(loff)?, &mut out)?;
        }
    }
    Some(out)
}

fn context_rule_records_pos(data: &[u8], rule: usize) -> Option<(usize, usize)> {
    let glyph_count = usize::from(u16be(data, rule)?);
    let subst_count = usize::from(u16be(data, rule + 2)?);
    if glyph_count == 0 {
        return None;
    }
    Some((rule + 4 + (glyph_count - 1) * 2, subst_count))
}

fn chain_rule_records_pos(data: &[u8], rule: usize) -> Option<(usize, usize)> {
    let mut pos = rule;
    let bt = usize::from(u16be(data, pos)?);
    pos += 2 + bt * 2;
    let input_count = usize::from(u16be(data, pos)?);
    pos += 2;
    if input_count == 0 {
        return None;
    }
    pos += (input_count - 1) * 2;
    let lk = usize::from(u16be(data, pos)?);
    pos += 2 + lk * 2;
    let subst_count = usize::from(u16be(data, pos)?);
    pos += 2;
    Some((pos, subst_count))
}

fn collect_subtable_refs(lookup_type: u16, data: &[u8], is_gpos: bool, out: &mut BTreeSet<u16>) {
    let ext = if is_gpos { 9 } else { 7 };
    if lookup_type == ext {
        if u16be(data, 0) == Some(1) {
            if let (Some(inner), Some(off)) = (u16be(data, 2), u32be(data, 4)) {
                if let Some(d) = data.get(off as usize..) {
                    collect_subtable_refs(inner, d, is_gpos, out);
                }
            }
        }
        return;
    }
    let context_type = if is_gpos { 7 } else { 5 };
    let chain_type = if is_gpos { 8 } else { 6 };
    if lookup_type != context_type && lookup_type != chain_type {
        return;
    }
    let chain = lookup_type == chain_type;
    let Some(fmt) = u16be(data, 0) else {
        return;
    };
    let mut add_records = |pos: usize, count: usize| {
        for j in 0..count {
            if let Some(li) = u16be(data, pos + j * 4 + 2) {
                out.insert(li);
            }
        }
    };
    match fmt {
        1 => {
            let Some(set_count) = u16be(data, 4).map(usize::from) else {
                return;
            };
            for i in 0..set_count {
                let Some(set_off) = u16be(data, 6 + i * 2).map(usize::from) else {
                    return;
                };
                let Some(rule_count) = u16be(data, set_off).map(usize::from) else {
                    return;
                };
                for r in 0..rule_count {
                    let Some(rule_off) = u16be(data, set_off + 2 + r * 2).map(usize::from) else {
                        return;
                    };
                    let Some(rule) = set_off.checked_add(rule_off) else {
                        return;
                    };
                    let rec = if chain {
                        chain_rule_records_pos(data, rule)
                    } else {
                        context_rule_records_pos(data, rule)
                    };
                    if let Some((pos, count)) = rec {
                        add_records(pos, count);
                    }
                }
            }
        }
        2 => {
            let (base, set_count) = if chain {
                (12usize, u16be(data, 10).map(usize::from))
            } else {
                (8usize, u16be(data, 6).map(usize::from))
            };
            let Some(set_count) = set_count else {
                return;
            };
            for i in 0..set_count {
                let Some(set_off) = u16be(data, base + i * 2).map(usize::from) else {
                    continue;
                };
                if set_off == 0 {
                    continue;
                }
                let Some(rule_count) = u16be(data, set_off).map(usize::from) else {
                    continue;
                };
                for r in 0..rule_count {
                    let Some(rule_off) = u16be(data, set_off + 2 + r * 2).map(usize::from) else {
                        continue;
                    };
                    let Some(rule) = set_off.checked_add(rule_off) else {
                        continue;
                    };
                    let rec = if chain {
                        chain_rule_records_pos(data, rule)
                    } else {
                        context_rule_records_pos(data, rule)
                    };
                    if let Some((pos, count)) = rec {
                        add_records(pos, count);
                    }
                }
            }
        }
        3 => {
            let mut pos = 2usize;
            if chain {
                for _ in 0..2 {
                    let Some(count) = u16be(data, pos).map(usize::from) else {
                        return;
                    };
                    pos += 2 + count * 2;
                }
                let Some(lk_count) = u16be(data, pos).map(usize::from) else {
                    return;
                };
                pos += 2 + lk_count * 2;
            } else {
                let Some(input_count) = u16be(data, pos).map(usize::from) else {
                    return;
                };
                pos += 2 + input_count * 2;
            }
            let Some(rec_count) = u16be(data, pos).map(usize::from) else {
                return;
            };
            pos += 2;
            add_records(pos, rec_count);
        }
        _ => {}
    }
}

fn collect_reachable_lookups(
    data: &[u8],
    lookup_off: usize,
    roots: &BTreeSet<u16>,
    is_gpos: bool,
) -> Option<BTreeSet<u16>> {
    let ld = data.get(lookup_off..)?;
    let count = usize::from(u16be(ld, 0)?);
    let mut reach = roots.clone();
    let mut queue: Vec<u16> = roots.iter().copied().collect();
    while let Some(idx) = queue.pop() {
        let i = usize::from(idx);
        if i >= count {
            continue;
        }
        let off = usize::from(u16be(ld, 2 + i * 2)?);
        let lookup = ld.get(off..)?;
        let ltype = u16be(lookup, 0)?;
        let sub_count = usize::from(u16be(lookup, 4)?);
        let mut refs = BTreeSet::new();
        for s in 0..sub_count {
            let Some(soff) = u16be(lookup, 6 + s * 2).map(usize::from) else {
                continue;
            };
            if let Some(sub) = lookup.get(soff..) {
                collect_subtable_refs(ltype, sub, is_gpos, &mut refs);
            }
        }
        for r in refs {
            if reach.insert(r) {
                queue.push(r);
            }
        }
    }
    Some(reach)
}

fn rebuild_langsys(data: &[u8], abs: usize, feat_map: &BTreeMap<u16, u16>) -> Option<Vec<u8>> {
    let req = u16be(data, abs + 2)?;
    let count = usize::from(u16be(data, abs + 4)?);
    let mut feats = Vec::new();
    for i in 0..count {
        let fi = u16be(data, abs + 6 + i * 2)?;
        if let Some(nf) = feat_map.get(&fi) {
            feats.push(*nf);
        }
    }
    let req_new = if req == 0xFFFF {
        0xFFFF
    } else {
        feat_map.get(&req).copied().unwrap_or(0xFFFF)
    };
    if feats.is_empty() && req_new == 0xFFFF {
        return None;
    }
    let mut out = Vec::new();
    p16(&mut out, 0);
    p16(&mut out, req_new);
    p16(&mut out, u16::try_from(feats.len()).ok()?);
    for f in feats {
        p16(&mut out, f);
    }
    Some(out)
}

fn rebuild_scripts(
    data: &[u8],
    script_off: usize,
    feat_map: &BTreeMap<u16, u16>,
) -> Option<Vec<u8>> {
    let count = usize::from(u16be(data, script_off)?);
    let mut records: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for i in 0..count {
        let rec = script_off + 2 + i * 6;
        let tag: [u8; 4] = data.get(rec..rec + 4)?.try_into().ok()?;
        let off = usize::from(u16be(data, rec + 4)?);
        let abs = script_off.checked_add(off)?;
        let default_off = usize::from(u16be(data, abs)?);
        let default_ls = if default_off != 0 {
            rebuild_langsys(data, abs.checked_add(default_off)?, feat_map)
        } else {
            None
        };
        let lang_count = usize::from(u16be(data, abs + 2)?);
        let mut langs: Vec<([u8; 4], Vec<u8>)> = Vec::new();
        for j in 0..lang_count {
            let lrec = abs + 4 + j * 6;
            let ltag: [u8; 4] = data.get(lrec..lrec + 4)?.try_into().ok()?;
            let loff = usize::from(u16be(data, lrec + 4)?);
            if let Some(b) = rebuild_langsys(data, abs.checked_add(loff)?, feat_map) {
                langs.push((ltag, b));
            }
        }
        if default_ls.is_none() && langs.is_empty() {
            continue;
        }
        let header_len = 4 + langs.len() * 6;
        let mut pos = header_len;
        let mut default_pos = 0u16;
        let mut default_bytes = Vec::new();
        if let Some(d) = default_ls {
            default_pos = u16::try_from(pos).ok()?;
            pos += d.len();
            default_bytes = d;
        }
        let mut lang_offs = Vec::new();
        let mut lang_bytes = Vec::new();
        for (_, b) in &langs {
            lang_offs.push(u16::try_from(pos).ok()?);
            pos += b.len();
            lang_bytes.extend_from_slice(b);
        }
        let mut sb = Vec::new();
        p16(&mut sb, default_pos);
        p16(&mut sb, u16::try_from(langs.len()).ok()?);
        for ((ltag, _), off) in langs.iter().zip(lang_offs.iter()) {
            sb.extend_from_slice(ltag);
            p16(&mut sb, *off);
        }
        sb.extend(default_bytes);
        sb.extend(lang_bytes);
        records.push((tag, sb));
    }
    let mut out = Vec::new();
    let header_len = 2 + records.len() * 6;
    let mut pos = header_len;
    let mut offs = Vec::new();
    for (_, b) in &records {
        offs.push(u16::try_from(pos).ok()?);
        pos += b.len();
    }
    p16(&mut out, u16::try_from(records.len()).ok()?);
    for ((tag, _), off) in records.iter().zip(offs.iter()) {
        out.extend_from_slice(tag);
        p16(&mut out, *off);
    }
    for (_, b) in records {
        out.extend_from_slice(&b);
    }
    Some(out)
}

fn build_feature_list(kept: &[([u8; 4], Vec<u16>)]) -> Option<Vec<u8>> {
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for (tag, lookups) in kept {
        let mut t = Vec::new();
        p16(&mut t, 0);
        p16(&mut t, u16::try_from(lookups.len()).ok()?);
        for l in lookups {
            p16(&mut t, *l);
        }
        tables.push((*tag, t));
    }
    let header_len = 2 + tables.len() * 6;
    let mut pos = header_len;
    let mut offs = Vec::new();
    for (_, t) in &tables {
        offs.push(u16::try_from(pos).ok()?);
        pos += t.len();
    }
    let mut out = Vec::new();
    p16(&mut out, u16::try_from(tables.len()).ok()?);
    for ((tag, _), off) in tables.iter().zip(offs.iter()) {
        out.extend_from_slice(tag);
        p16(&mut out, *off);
    }
    for (_, t) in tables {
        out.extend_from_slice(&t);
    }
    Some(out)
}

fn subset_condition_set(data: &[u8], abs: usize) -> Option<Vec<u8>> {
    let count = usize::from(u16be(data, abs)?);
    let mut conds: Vec<Vec<u8>> = Vec::with_capacity(count);
    for i in 0..count {
        let off = u32be(data, abs + 2 + i * 4)? as usize;
        let cabs = abs.checked_add(off)?;
        // ConditionTable formats 1 and 2 are both 8 bytes.
        conds.push(data.get(cabs..cabs + 8)?.to_vec());
    }
    let header = 2 + count * 4;
    let mut pos = header;
    let mut offs = Vec::with_capacity(count);
    for c in &conds {
        offs.push(u32::try_from(pos).ok()?);
        pos += c.len();
    }
    let mut out = Vec::new();
    p16(&mut out, u16::try_from(count).ok()?);
    for o in offs {
        p32(&mut out, o);
    }
    for c in conds {
        out.extend_from_slice(&c);
    }
    Some(out)
}

fn subset_alternate_feature(
    data: &[u8],
    abs: usize,
    lookup_map: &BTreeMap<u16, u16>,
) -> Option<Vec<u8>> {
    let lookup_count = usize::from(u16be(data, abs + 2)?);
    let mut lookups = Vec::new();
    for i in 0..lookup_count {
        let old = u16be(data, abs + 4 + i * 2)?;
        if let Some(new) = lookup_map.get(&old) {
            lookups.push(*new);
        }
    }
    if lookups.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    p16(&mut out, 0);
    p16(&mut out, u16::try_from(lookups.len()).ok()?);
    for l in lookups {
        p16(&mut out, l);
    }
    Some(out)
}

fn subset_feature_table_substitution(
    data: &[u8],
    abs: usize,
    feat_map: &BTreeMap<u16, u16>,
    lookup_map: &BTreeMap<u16, u16>,
) -> Option<Vec<u8>> {
    let count = usize::from(u16be(data, abs + 4)?);
    let mut recs: Vec<(u16, Vec<u8>)> = Vec::new();
    for i in 0..count {
        let rec = abs + 6 + i * 6;
        let old_fi = u16be(data, rec)?;
        let Some(new_fi) = feat_map.get(&old_fi).copied() else {
            continue;
        };
        let feat_off = u32be(data, rec + 2)? as usize;
        let feat_abs = abs.checked_add(feat_off)?;
        let Some(bytes) = subset_alternate_feature(data, feat_abs, lookup_map) else {
            continue;
        };
        recs.push((new_fi, bytes));
    }
    if recs.is_empty() {
        return None;
    }
    let header = 6 + recs.len() * 6;
    let mut pos = header;
    let mut offs = Vec::with_capacity(recs.len());
    for (_, b) in &recs {
        offs.push(u32::try_from(pos).ok()?);
        pos += b.len();
    }
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, 0);
    p16(&mut out, u16::try_from(recs.len()).ok()?);
    for (i, (fi, _)) in recs.iter().enumerate() {
        p16(&mut out, *fi);
        p32(&mut out, offs[i]);
    }
    for (_, b) in recs {
        out.extend_from_slice(&b);
    }
    Some(out)
}

fn subset_feature_variations(
    data: &[u8],
    fv_off: usize,
    feat_map: &BTreeMap<u16, u16>,
    lookup_map: &BTreeMap<u16, u16>,
) -> Option<Vec<u8>> {
    let count = u32be(data, fv_off + 4)? as usize;
    let mut records: Vec<(Option<Vec<u8>>, Vec<u8>)> = Vec::new();
    for i in 0..count {
        let rec = fv_off.checked_add(8 + i * 8)?;
        let cond_off = u32be(data, rec)? as usize;
        let fts_off = u32be(data, rec + 4)? as usize;
        let Some(fts) = subset_feature_table_substitution(
            data,
            fv_off.checked_add(fts_off)?,
            feat_map,
            lookup_map,
        ) else {
            continue;
        };
        let cond = if cond_off != 0 {
            Some(subset_condition_set(data, fv_off.checked_add(cond_off)?)?)
        } else {
            None
        };
        records.push((cond, fts));
    }
    if records.is_empty() {
        return None;
    }
    let header = 8 + records.len() * 8;
    let mut pos = header;
    let mut entries = Vec::with_capacity(records.len());
    let mut bodies = Vec::new();
    for (cond, fts) in &records {
        let coff = if let Some(c) = cond {
            let at = u32::try_from(pos).ok()?;
            bodies.extend_from_slice(c);
            pos += c.len();
            at
        } else {
            0
        };
        let foff = u32::try_from(pos).ok()?;
        bodies.extend_from_slice(fts);
        pos += fts.len();
        entries.push((coff, foff));
    }
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, 0);
    p32(&mut out, u32::try_from(entries.len()).ok()?);
    for (c, f) in entries {
        p32(&mut out, c);
        p32(&mut out, f);
    }
    out.extend_from_slice(&bodies);
    Some(out)
}

fn subset_layout(data: &[u8], mapping: &Mapping, is_gpos: bool) -> Option<Vec<u8>> {
    if data.len() < 10 {
        return None;
    }
    let major = u16be(data, 0)?;
    let minor = u16be(data, 2)?;
    let script_off = usize::from(u16be(data, 4)?);
    let feature_off = usize::from(u16be(data, 6)?);
    let lookup_off = usize::from(u16be(data, 8)?);
    let feature_var_off = if minor >= 1 {
        u32be(data, 10).map(|v| v as usize).unwrap_or(0)
    } else {
        0
    };
    let features = read_feature_records(data, feature_off)?;
    let referenced = collect_script_features(data, script_off)?;
    let mut roots: BTreeSet<u16> = BTreeSet::new();
    for (i, rec) in features.iter().enumerate() {
        let Ok(i16) = u16::try_from(i) else {
            continue;
        };
        if !referenced.contains(&i16) {
            continue;
        }
        if !default_features().contains(&rec.tag.as_slice()) {
            continue;
        }
        for l in &rec.lookups {
            roots.insert(*l);
        }
    }
    let reachable = collect_reachable_lookups(data, lookup_off, &roots, is_gpos)?;
    let lookup_data = data.get(lookup_off..)?;
    let lookup_count = usize::from(u16be(lookup_data, 0)?);
    // Drop lookups whose subtables become empty and records pointing at them; repeat
    // because losing a nested lookup can empty a contextual lookup that calls it.
    let mut alive = reachable;
    loop {
        let refs = LookupRefs::identity(&alive);
        let mut next = BTreeSet::new();
        for old_idx in &alive {
            let i = usize::from(*old_idx);
            if i >= lookup_count {
                continue;
            }
            let off = usize::from(u16be(lookup_data, 2 + i * 2)?);
            if let Some(d) = lookup_data.get(off..) {
                if subset_lookup(d, mapping, is_gpos, &refs).is_some() {
                    next.insert(*old_idx);
                }
            }
        }
        if next == alive {
            break;
        }
        alive = next;
    }
    let mut lookup_map: BTreeMap<u16, u16> = BTreeMap::new();
    for (new_idx, old_idx) in alive.iter().enumerate() {
        lookup_map.insert(*old_idx, u16::try_from(new_idx).ok()?);
    }
    let refs = LookupRefs {
        map: lookup_map.clone(),
    };
    let mut kept_lookups = Vec::with_capacity(alive.len());
    for old_idx in &alive {
        let i = usize::from(*old_idx);
        let off = usize::from(u16be(lookup_data, 2 + i * 2)?);
        let d = lookup_data.get(off..)?;
        kept_lookups.push(subset_lookup(d, mapping, is_gpos, &refs)?);
    }
    let mut lookup_list = Vec::new();
    p16(&mut lookup_list, u16::try_from(kept_lookups.len()).ok()?);
    let mut pos = 2 + kept_lookups.len() * 2;
    let mut offs = Vec::new();
    for b in &kept_lookups {
        offs.push(u16::try_from(pos).ok()?);
        pos += b.len();
    }
    for o in offs {
        p16(&mut lookup_list, o);
    }
    for b in kept_lookups {
        lookup_list.extend_from_slice(&b);
    }
    let mut feat_map: BTreeMap<u16, u16> = BTreeMap::new();
    let mut kept_feats: Vec<([u8; 4], Vec<u16>)> = Vec::new();
    for (i, rec) in features.iter().enumerate() {
        let Ok(i16) = u16::try_from(i) else {
            continue;
        };
        if !referenced.contains(&i16) {
            continue;
        }
        if !default_features().contains(&rec.tag.as_slice()) {
            continue;
        }
        let lookups: Vec<u16> = rec
            .lookups
            .iter()
            .filter_map(|l| lookup_map.get(l).copied())
            .collect();
        if lookups.is_empty() {
            continue;
        }
        feat_map.insert(i16, u16::try_from(kept_feats.len()).ok()?);
        kept_feats.push((rec.tag, lookups));
    }
    let script_list = rebuild_scripts(data, script_off, &feat_map)?;
    let feature_list = build_feature_list(&kept_feats)?;
    let fv_bytes = if minor >= 1 && feature_var_off != 0 {
        subset_feature_variations(data, feature_var_off, &feat_map, &lookup_map)
    } else {
        None
    };
    let header_len = if minor >= 1 { 14 } else { 10 };
    let script_pos = header_len;
    let feature_pos = script_pos + script_list.len();
    let lookup_pos = feature_pos + feature_list.len();
    let fv_pos = lookup_pos + lookup_list.len();
    let mut out = Vec::new();
    p16(&mut out, major);
    p16(&mut out, minor);
    p16(&mut out, u16::try_from(script_pos).ok()?);
    p16(&mut out, u16::try_from(feature_pos).ok()?);
    p16(&mut out, u16::try_from(lookup_pos).ok()?);
    if minor >= 1 {
        let off = if fv_bytes.is_some() {
            u32::try_from(fv_pos).ok()?
        } else {
            0
        };
        p32(&mut out, off);
    }
    out.extend(script_list);
    out.extend(feature_list);
    out.extend(lookup_list);
    if let Some(fv) = fv_bytes {
        out.extend_from_slice(&fv);
    }
    Some(out)
}

fn subset_lookup(
    data: &[u8],
    mapping: &Mapping,
    is_gpos: bool,
    refs: &LookupRefs,
) -> Option<Vec<u8>> {
    let lookup_type = u16be(data, 0)?;
    let flag = u16be(data, 2)?;
    let sub_count = usize::from(u16be(data, 4)?);
    let has_mark_filter = (flag & 0x0010) != 0;
    let header_size = 6 + sub_count * 2 + usize::from(has_mark_filter);
    if data.len() < header_size {
        return None;
    }
    let mark_filter = if has_mark_filter {
        u16be(data, 6 + sub_count * 2)?
    } else {
        0
    };
    let mut subs = Vec::new();
    for i in 0..sub_count {
        let off = usize::from(u16be(data, 6 + i * 2)?);
        if let Some(b) = subset_subtable(lookup_type, data.get(off..)?, mapping, is_gpos, refs) {
            subs.push(b);
        }
    }
    if subs.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    p16(&mut out, lookup_type);
    p16(&mut out, flag);
    p16(&mut out, u16::try_from(subs.len()).ok()?);
    let mut pos = 6 + subs.len() * 2 + if has_mark_filter { 2 } else { 0 };
    let mut offsets = Vec::new();
    for s in &subs {
        offsets.push(u16::try_from(pos).ok()?);
        pos += s.len();
    }
    for off in offsets {
        p16(&mut out, off);
    }
    if has_mark_filter {
        p16(&mut out, mark_filter);
    }
    for s in subs {
        out.extend(s);
    }
    Some(out)
}

fn subset_subtable(
    lookup_type: u16,
    data: &[u8],
    mapping: &Mapping,
    is_gpos: bool,
    refs: &LookupRefs,
) -> Option<Vec<u8>> {
    let ext_type = if is_gpos { 9 } else { 7 };
    if lookup_type == ext_type {
        if u16be(data, 0)? != 1 {
            return None;
        }
        let inner_type = u16be(data, 2)?;
        let ext_off = u32be(data, 4)? as usize;
        let inner = subset_typed(inner_type, data.get(ext_off..)?, mapping, is_gpos, refs)?;
        let mut out = Vec::with_capacity(8 + inner.len());
        p16(&mut out, 1);
        p16(&mut out, inner_type);
        p32(&mut out, 8);
        out.extend(inner);
        return Some(out);
    }
    subset_typed(lookup_type, data, mapping, is_gpos, refs)
}

fn subset_typed(
    lookup_type: u16,
    data: &[u8],
    mapping: &Mapping,
    is_gpos: bool,
    refs: &LookupRefs,
) -> Option<Vec<u8>> {
    if is_gpos {
        match lookup_type {
            1 => subset_single_pos(data, mapping),
            2 => subset_pair_pos(data, mapping),
            3 => subset_cursive_pos(data, mapping),
            4 => subset_mark_base(data, mapping),
            5 => subset_mark_lig(data, mapping),
            6 => subset_mark_mark(data, mapping),
            7 => subset_context(data, mapping, refs),
            8 => subset_chain_context(data, mapping, refs),
            _ => None,
        }
    } else {
        match lookup_type {
            1 => subset_single_subst(data, mapping),
            2 => subset_multiple_subst(data, mapping),
            3 => subset_alternate_subst(data, mapping),
            4 => subset_ligature_subst(data, mapping),
            5 => subset_context(data, mapping, refs),
            6 => subset_chain_context(data, mapping, refs),
            8 => subset_reverse_chain_subst(data, mapping),
            _ => None,
        }
    }
}

fn subset_single_subst(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    let format = u16be(data, 0)?;
    let glyphs = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let mut cov = Vec::new();
    let mut subs = Vec::new();
    match format {
        1 => {
            let delta = i16be(data, 4)?;
            for g in glyphs {
                let target = g.wrapping_add(delta as u16);
                if let (Some(ng), Some(nt)) =
                    (mapping.new_id(u32::from(g)), map_gid(mapping, target))
                {
                    cov.push(ng as u16);
                    subs.push(nt);
                }
            }
        }
        2 => {
            let count = usize::from(u16be(data, 4)?);
            for (i, g) in glyphs.into_iter().take(count).enumerate() {
                let target = u16be(data, 6 + i * 2)?;
                if let (Some(ng), Some(nt)) =
                    (mapping.new_id(u32::from(g)), map_gid(mapping, target))
                {
                    cov.push(ng as u16);
                    subs.push(nt);
                }
            }
        }
        _ => return None,
    }
    if cov.is_empty() {
        return None;
    }
    let cov_bytes = write_coverage(&cov);
    let mut out = Vec::new();
    p16(&mut out, 2);
    p16(&mut out, u16::try_from(6 + subs.len() * 2).ok()?);
    p16(&mut out, subs.len() as u16);
    for s in subs {
        p16(&mut out, s);
    }
    out.extend(cov_bytes);
    Some(out)
}

fn subset_multiple_subst(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    if u16be(data, 0)? != 1 {
        return None;
    }
    let seq_count = usize::from(u16be(data, 4)?);
    let glyphs = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let mut cov = Vec::new();
    let mut seqs = Vec::new();
    for (i, g) in glyphs.iter().enumerate().take(seq_count.min(glyphs.len())) {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let seq = read_u16_array(data, usize::from(u16be(data, 6 + i * 2)?))?;
        let mut mapped = Vec::new();
        let mut ok = true;
        for s in seq {
            match map_gid(mapping, s) {
                Some(ns) => mapped.push(ns),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && !mapped.is_empty() {
            cov.push(ng as u16);
            seqs.push(mapped);
        }
    }
    if cov.is_empty() {
        return None;
    }
    write_sequence_subtable(&cov, &seqs)
}

fn write_sequence_subtable(cov_glyphs: &[u16], seqs: &[Vec<u16>]) -> Option<Vec<u8>> {
    let cov = write_coverage(cov_glyphs);
    let cov_pos = 6 + seqs.len() * 2;
    let mut body = Vec::new();
    let mut offsets = Vec::new();
    let mut pos = cov_pos + cov.len();
    for seq in seqs {
        let mut b = Vec::new();
        p16(&mut b, seq.len() as u16);
        for g in seq {
            p16(&mut b, *g);
        }
        offsets.push(u16::try_from(pos).ok()?);
        pos += b.len();
        body.extend(b);
    }
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, seqs.len() as u16);
    for off in offsets {
        p16(&mut out, off);
    }
    out.extend(cov);
    out.extend(body);
    Some(out)
}

fn subset_alternate_subst(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    if u16be(data, 0)? != 1 {
        return None;
    }
    let set_count = usize::from(u16be(data, 4)?);
    let glyphs = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let mut cov = Vec::new();
    let mut sets = Vec::new();
    for (i, g) in glyphs.iter().enumerate().take(set_count.min(glyphs.len())) {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let set = read_u16_array(data, usize::from(u16be(data, 6 + i * 2)?))?;
        let mapped: Vec<u16> = set
            .into_iter()
            .filter_map(|s| map_gid(mapping, s))
            .collect();
        if !mapped.is_empty() {
            cov.push(ng as u16);
            sets.push(mapped);
        }
    }
    if cov.is_empty() {
        return None;
    }
    write_sequence_subtable(&cov, &sets)
}

fn subset_ligature_subst(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    if u16be(data, 0)? != 1 {
        return None;
    }
    let set_count = usize::from(u16be(data, 4)?);
    let glyphs = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let mut cov = Vec::new();
    let mut lig_sets: Vec<Vec<(u16, Vec<u16>)>> = Vec::new();
    for (i, g) in glyphs.iter().enumerate().take(set_count.min(glyphs.len())) {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let set_off = usize::from(u16be(data, 6 + i * 2)?);
        let lig_count = usize::from(u16be(data, set_off)?);
        let mut ligs = Vec::new();
        for j in 0..lig_count {
            let lig_off = usize::from(u16be(data, set_off + 2 + j * 2)?) + set_off;
            let Some(lig_new) = map_gid(mapping, u16be(data, lig_off)?) else {
                continue;
            };
            let comp_count = usize::from(u16be(data, lig_off + 2)?);
            let mut comps = Vec::new();
            let mut ok = true;
            for k in 1..comp_count {
                let c = u16be(data, lig_off + 4 + (k - 1) * 2)?;
                match map_gid(mapping, c) {
                    Some(nc) => comps.push(nc),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                ligs.push((lig_new, comps));
            }
        }
        if !ligs.is_empty() {
            cov.push(ng as u16);
            lig_sets.push(ligs);
        }
    }
    if cov.is_empty() {
        return None;
    }
    let cov_bytes = write_coverage(&cov);
    let cov_pos = 6 + lig_sets.len() * 2;
    let mut body = Vec::new();
    let mut set_offsets = Vec::new();
    let mut pos = cov_pos + cov_bytes.len();
    for set in &lig_sets {
        let set_start = pos;
        let mut lig_body = Vec::new();
        let mut lig_offsets = Vec::new();
        let mut lig_pos = 2 + set.len() * 2;
        for (lig_glyph, comps) in set {
            let mut lb = Vec::new();
            p16(&mut lb, *lig_glyph);
            p16(&mut lb, (comps.len() + 1) as u16);
            for c in comps {
                p16(&mut lb, *c);
            }
            lig_offsets.push(u16::try_from(lig_pos).ok()?);
            lig_pos += lb.len();
            lig_body.extend(lb);
        }
        let mut set_bytes = Vec::new();
        p16(&mut set_bytes, set.len() as u16);
        for off in lig_offsets {
            p16(&mut set_bytes, off);
        }
        set_bytes.extend(lig_body);
        set_offsets.push(u16::try_from(set_start).ok()?);
        pos += set_bytes.len();
        body.extend(set_bytes);
    }
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, lig_sets.len() as u16);
    for off in set_offsets {
        p16(&mut out, off);
    }
    out.extend(cov_bytes);
    out.extend(body);
    Some(out)
}

fn remap_class_def(cd_old: &ClassDef, mapping: &Mapping) -> BTreeMap<u16, u16> {
    let mut new = BTreeMap::new();
    for g in &mapping.old_ids {
        let Ok(g16) = u16::try_from(*g) else {
            continue;
        };
        let Some(ng) = mapping.new_id(*g) else {
            continue;
        };
        let Ok(ng16) = u16::try_from(ng) else {
            continue;
        };
        let c = cd_old.get(g16);
        if c != 0 {
            new.insert(ng16, c);
        }
    }
    new
}

fn present_classes(cd: &ClassDef, mapping: &Mapping) -> BTreeSet<u16> {
    mapping.old_ids.iter().map(|g| class_of(cd, *g)).collect()
}

fn subset_context(data: &[u8], mapping: &Mapping, refs: &LookupRefs) -> Option<Vec<u8>> {
    match u16be(data, 0)? {
        1 => subset_context_fmt1(data, mapping, refs),
        2 => subset_context_fmt2(data, mapping, refs),
        3 => subset_context_fmt3(data, mapping, refs),
        _ => None,
    }
}

fn subset_context_fmt1(data: &[u8], mapping: &Mapping, refs: &LookupRefs) -> Option<Vec<u8>> {
    let cov_off = usize::from(u16be(data, 2)?);
    let set_count = usize::from(u16be(data, 4)?);
    let glyphs = read_coverage(data, cov_off)?;
    let mut kept_cov: Vec<u16> = Vec::new();
    let mut sets: Vec<Vec<u8>> = Vec::new();
    for (i, g) in glyphs.iter().enumerate().take(set_count.min(glyphs.len())) {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let Ok(ng16) = u16::try_from(ng) else {
            continue;
        };
        let set_off = usize::from(u16be(data, 6 + i * 2)?);
        let rule_count = usize::from(u16be(data, set_off)?);
        let mut rules: Vec<Vec<u8>> = Vec::new();
        for r in 0..rule_count {
            let rule_off = usize::from(u16be(data, set_off + 2 + r * 2)?);
            let rule = set_off.checked_add(rule_off)?;
            let glyph_count = usize::from(u16be(data, rule)?);
            let subst_count = usize::from(u16be(data, rule + 2)?);
            if glyph_count == 0 {
                continue;
            }
            let mut inputs = Vec::with_capacity(glyph_count - 1);
            let mut ok = true;
            for k in 0..glyph_count - 1 {
                let g = u16be(data, rule + 4 + k * 2)?;
                match map_gid(mapping, g) {
                    Some(x) => inputs.push(x),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let rec_base = rule + 4 + (glyph_count - 1) * 2;
            let mut recs = Vec::new();
            let kept = refs.rewrite(data, rec_base, subst_count, &mut recs)?;
            if kept == 0 {
                continue;
            }
            let mut rb = Vec::new();
            p16(&mut rb, u16::try_from(glyph_count).ok()?);
            p16(&mut rb, u16::try_from(kept).ok()?);
            for g in inputs {
                p16(&mut rb, g);
            }
            rb.extend_from_slice(&recs);
            rules.push(rb);
        }
        if rules.is_empty() {
            continue;
        }
        let mut sb = Vec::new();
        p16(&mut sb, u16::try_from(rules.len()).ok()?);
        let mut p = 2 + rules.len() * 2;
        let mut offs = Vec::new();
        for r in &rules {
            offs.push(u16::try_from(p).ok()?);
            p += r.len();
        }
        for o in offs {
            p16(&mut sb, o);
        }
        for r in rules {
            sb.extend_from_slice(&r);
        }
        kept_cov.push(ng16);
        sets.push(sb);
    }
    if kept_cov.is_empty() {
        return None;
    }
    let cov_bytes = write_coverage(&kept_cov);
    let cov_pos = 6 + sets.len() * 2;
    let mut pos = cov_pos + cov_bytes.len();
    let mut set_offs = Vec::new();
    for s in &sets {
        set_offs.push(u16::try_from(pos).ok()?);
        pos += s.len();
    }
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, u16::try_from(sets.len()).ok()?);
    for o in set_offs {
        p16(&mut out, o);
    }
    out.extend(cov_bytes);
    for s in sets {
        out.extend(s);
    }
    Some(out)
}

fn subset_context_fmt2(data: &[u8], mapping: &Mapping, refs: &LookupRefs) -> Option<Vec<u8>> {
    let cov_off = usize::from(u16be(data, 2)?);
    let cd_off = usize::from(u16be(data, 4)?);
    let set_count = usize::from(u16be(data, 6)?);
    let glyphs = read_coverage(data, cov_off)?;
    let cd = read_class_def(data, cd_off)?;
    let present = present_classes(&cd, mapping);
    let mut kept_cov: Vec<u16> = Vec::new();
    let mut class_sets: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    for g in glyphs {
        let Some(ng) = mapping.new_id(u32::from(g)) else {
            continue;
        };
        let Ok(ng16) = u16::try_from(ng) else {
            continue;
        };
        let class = usize::from(class_of(&cd, u32::from(g)));
        if class >= set_count {
            continue;
        }
        match class_sets.entry(class) {
            BTreeEntry::Vacant(entry) => {
                let set_off = usize::from(u16be(data, 8 + class * 2)?);
                let mut rules: Vec<Vec<u8>> = Vec::new();
                if set_off != 0 {
                    let rule_count = usize::from(u16be(data, set_off)?);
                    for r in 0..rule_count {
                        let rule_off = usize::from(u16be(data, set_off + 2 + r * 2)?);
                        let rule = set_off.checked_add(rule_off)?;
                        let glyph_count = usize::from(u16be(data, rule)?);
                        let subst_count = usize::from(u16be(data, rule + 2)?);
                        if glyph_count == 0 {
                            continue;
                        }
                        let mut ok = true;
                        for k in 0..glyph_count - 1 {
                            let c = u16be(data, rule + 4 + k * 2)?;
                            if !present.contains(&c) {
                                ok = false;
                                break;
                            }
                        }
                        if !ok {
                            continue;
                        }
                        let rec_base = rule + 4 + (glyph_count - 1) * 2;
                        let mut recs = Vec::new();
                        let kept = refs.rewrite(data, rec_base, subst_count, &mut recs)?;
                        if kept == 0 {
                            continue;
                        }
                        let mut rb = Vec::new();
                        p16(&mut rb, u16::try_from(glyph_count).ok()?);
                        p16(&mut rb, u16::try_from(kept).ok()?);
                        rb.extend_from_slice(data.get(rule + 4..rec_base)?);
                        rb.extend_from_slice(&recs);
                        rules.push(rb);
                    }
                }
                if rules.is_empty() {
                    continue;
                }
                let mut sb = Vec::new();
                p16(&mut sb, u16::try_from(rules.len()).ok()?);
                let mut p = 2 + rules.len() * 2;
                let mut offs = Vec::new();
                for r in &rules {
                    offs.push(u16::try_from(p).ok()?);
                    p += r.len();
                }
                for o in offs {
                    p16(&mut sb, o);
                }
                for r in rules {
                    sb.extend_from_slice(&r);
                }
                entry.insert(sb);
            }
            BTreeEntry::Occupied(_) => {}
        }
        kept_cov.push(ng16);
    }
    if kept_cov.is_empty() {
        return None;
    }
    let cov_bytes = write_coverage(&kept_cov);
    let new_cd = remap_class_def(&cd, mapping);
    let cd_bytes = write_class_def(&new_cd);
    let header_len = 8 + set_count * 2;
    let cov_pos = header_len;
    let cd_pos = cov_pos + cov_bytes.len();
    let mut pos = cd_pos + cd_bytes.len();
    let mut set_offs = vec![0u16; set_count];
    for (class, sb) in &class_sets {
        set_offs[*class] = u16::try_from(pos).ok()?;
        pos += sb.len();
    }
    let mut out = Vec::new();
    p16(&mut out, 2);
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, u16::try_from(cd_pos).ok()?);
    p16(&mut out, u16::try_from(set_count).ok()?);
    for o in set_offs {
        p16(&mut out, o);
    }
    out.extend(cov_bytes);
    out.extend(cd_bytes);
    for sb in class_sets.values() {
        out.extend_from_slice(sb);
    }
    Some(out)
}

fn subset_context_fmt3(data: &[u8], mapping: &Mapping, refs: &LookupRefs) -> Option<Vec<u8>> {
    let count = usize::from(u16be(data, 2)?);
    let mut covs = Vec::with_capacity(count);
    for i in 0..count {
        let off = usize::from(u16be(data, 4 + i * 2)?);
        covs.push(subset_coverage(data, off, mapping)?);
    }
    let rec_pos = 4 + count * 2;
    let subst_count = usize::from(u16be(data, rec_pos)?);
    let mut recs = Vec::new();
    let kept = refs.rewrite(data, rec_pos + 2, subst_count, &mut recs)?;
    if kept == 0 {
        return None;
    }
    let header_len = rec_pos + 2 + kept * 4;
    let mut pos = header_len;
    let mut offs = Vec::with_capacity(count);
    for c in &covs {
        offs.push(u16::try_from(pos).ok()?);
        pos += c.len();
    }
    let mut out = Vec::new();
    p16(&mut out, 3);
    p16(&mut out, u16::try_from(count).ok()?);
    for o in offs {
        p16(&mut out, o);
    }
    p16(&mut out, u16::try_from(kept).ok()?);
    out.extend_from_slice(&recs);
    for c in covs {
        out.extend(c);
    }
    Some(out)
}

fn subset_chain_context(data: &[u8], mapping: &Mapping, refs: &LookupRefs) -> Option<Vec<u8>> {
    match u16be(data, 0)? {
        1 => subset_chain_context_fmt1(data, mapping, refs),
        2 => subset_chain_context_fmt2(data, mapping, refs),
        3 => subset_chain_context_fmt3(data, mapping, refs),
        _ => None,
    }
}

fn subset_chain_context_fmt1(data: &[u8], mapping: &Mapping, refs: &LookupRefs) -> Option<Vec<u8>> {
    let cov_off = usize::from(u16be(data, 2)?);
    let set_count = usize::from(u16be(data, 4)?);
    let glyphs = read_coverage(data, cov_off)?;
    let mut kept_cov: Vec<u16> = Vec::new();
    let mut sets: Vec<Vec<u8>> = Vec::new();
    for (i, g) in glyphs.iter().enumerate().take(set_count.min(glyphs.len())) {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let Ok(ng16) = u16::try_from(ng) else {
            continue;
        };
        let set_off = usize::from(u16be(data, 6 + i * 2)?);
        let rule_count = usize::from(u16be(data, set_off)?);
        let mut rules: Vec<Vec<u8>> = Vec::new();
        for r in 0..rule_count {
            let rule_off = usize::from(u16be(data, set_off + 2 + r * 2)?);
            let rule = set_off.checked_add(rule_off)?;
            let mut p = rule;
            let bt_count = usize::from(u16be(data, p)?);
            p += 2;
            let mut bt = Vec::with_capacity(bt_count);
            let mut ok = true;
            for _ in 0..bt_count {
                let g = u16be(data, p)?;
                p += 2;
                match map_gid(mapping, g) {
                    Some(x) => bt.push(x),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let input_count = usize::from(u16be(data, p)?);
            p += 2;
            if input_count == 0 {
                continue;
            }
            let mut inputs = Vec::with_capacity(input_count - 1);
            for _ in 1..input_count {
                let g = u16be(data, p)?;
                p += 2;
                match map_gid(mapping, g) {
                    Some(x) => inputs.push(x),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let lk_count = usize::from(u16be(data, p)?);
            p += 2;
            let mut lk = Vec::with_capacity(lk_count);
            for _ in 0..lk_count {
                let g = u16be(data, p)?;
                p += 2;
                match map_gid(mapping, g) {
                    Some(x) => lk.push(x),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let subst_count = usize::from(u16be(data, p)?);
            p += 2;
            let mut recs = Vec::new();
            let kept = refs.rewrite(data, p, subst_count, &mut recs)?;
            if kept == 0 {
                continue;
            }
            let mut rb = Vec::new();
            p16(&mut rb, u16::try_from(bt.len()).ok()?);
            for g in bt {
                p16(&mut rb, g);
            }
            p16(&mut rb, u16::try_from(input_count).ok()?);
            for g in inputs {
                p16(&mut rb, g);
            }
            p16(&mut rb, u16::try_from(lk.len()).ok()?);
            for g in lk {
                p16(&mut rb, g);
            }
            p16(&mut rb, u16::try_from(kept).ok()?);
            rb.extend_from_slice(&recs);
            rules.push(rb);
        }
        if rules.is_empty() {
            continue;
        }
        let mut sb = Vec::new();
        p16(&mut sb, u16::try_from(rules.len()).ok()?);
        let mut p = 2 + rules.len() * 2;
        let mut offs = Vec::new();
        for r in &rules {
            offs.push(u16::try_from(p).ok()?);
            p += r.len();
        }
        for o in offs {
            p16(&mut sb, o);
        }
        for r in rules {
            sb.extend_from_slice(&r);
        }
        kept_cov.push(ng16);
        sets.push(sb);
    }
    if kept_cov.is_empty() {
        return None;
    }
    let cov_bytes = write_coverage(&kept_cov);
    let cov_pos = 6 + sets.len() * 2;
    let mut pos = cov_pos + cov_bytes.len();
    let mut set_offs = Vec::new();
    for s in &sets {
        set_offs.push(u16::try_from(pos).ok()?);
        pos += s.len();
    }
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, u16::try_from(sets.len()).ok()?);
    for o in set_offs {
        p16(&mut out, o);
    }
    out.extend(cov_bytes);
    for s in sets {
        out.extend(s);
    }
    Some(out)
}

fn subset_chain_context_fmt2(data: &[u8], mapping: &Mapping, refs: &LookupRefs) -> Option<Vec<u8>> {
    let cov_off = usize::from(u16be(data, 2)?);
    let bt_cd_off = usize::from(u16be(data, 4)?);
    let in_cd_off = usize::from(u16be(data, 6)?);
    let lk_cd_off = usize::from(u16be(data, 8)?);
    let set_count = usize::from(u16be(data, 10)?);
    let glyphs = read_coverage(data, cov_off)?;
    let bt_cd = read_class_def(data, bt_cd_off)?;
    let in_cd = read_class_def(data, in_cd_off)?;
    let lk_cd = read_class_def(data, lk_cd_off)?;
    let bt_present = present_classes(&bt_cd, mapping);
    let in_present = present_classes(&in_cd, mapping);
    let lk_present = present_classes(&lk_cd, mapping);
    let mut kept_cov: Vec<u16> = Vec::new();
    let mut class_sets: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    for g in glyphs {
        let Some(ng) = mapping.new_id(u32::from(g)) else {
            continue;
        };
        let Ok(ng16) = u16::try_from(ng) else {
            continue;
        };
        let class = usize::from(class_of(&in_cd, u32::from(g)));
        if class >= set_count {
            continue;
        }
        match class_sets.entry(class) {
            BTreeEntry::Vacant(entry) => {
                let set_off = usize::from(u16be(data, 12 + class * 2)?);
                let mut rules: Vec<Vec<u8>> = Vec::new();
                if set_off != 0 {
                    let rule_count = usize::from(u16be(data, set_off)?);
                    for r in 0..rule_count {
                        let rule_off = usize::from(u16be(data, set_off + 2 + r * 2)?);
                        let rule = set_off.checked_add(rule_off)?;
                        let mut p = rule;
                        let bt_count = usize::from(u16be(data, p)?);
                        p += 2;
                        let mut ok = true;
                        for _ in 0..bt_count {
                            let c = u16be(data, p)?;
                            p += 2;
                            if !bt_present.contains(&c) {
                                ok = false;
                                break;
                            }
                        }
                        if !ok {
                            continue;
                        }
                        let input_count = usize::from(u16be(data, p)?);
                        p += 2;
                        if input_count == 0 {
                            continue;
                        }
                        for _ in 1..input_count {
                            let c = u16be(data, p)?;
                            p += 2;
                            if !in_present.contains(&c) {
                                ok = false;
                                break;
                            }
                        }
                        if !ok {
                            continue;
                        }
                        let lk_count = usize::from(u16be(data, p)?);
                        p += 2;
                        for _ in 0..lk_count {
                            let c = u16be(data, p)?;
                            p += 2;
                            if !lk_present.contains(&c) {
                                ok = false;
                                break;
                            }
                        }
                        if !ok {
                            continue;
                        }
                        let subst_count = usize::from(u16be(data, p)?);
                        p += 2;
                        let mut recs = Vec::new();
                        let kept = refs.rewrite(data, p, subst_count, &mut recs)?;
                        if kept == 0 {
                            continue;
                        }
                        let mut rb = Vec::new();
                        rb.extend_from_slice(data.get(rule..p - 2)?);
                        p16(&mut rb, u16::try_from(kept).ok()?);
                        rb.extend_from_slice(&recs);
                        rules.push(rb);
                    }
                }
                if rules.is_empty() {
                    continue;
                }
                let mut sb = Vec::new();
                p16(&mut sb, u16::try_from(rules.len()).ok()?);
                let mut p = 2 + rules.len() * 2;
                let mut offs = Vec::new();
                for r in &rules {
                    offs.push(u16::try_from(p).ok()?);
                    p += r.len();
                }
                for o in offs {
                    p16(&mut sb, o);
                }
                for r in rules {
                    sb.extend_from_slice(&r);
                }
                entry.insert(sb);
            }
            BTreeEntry::Occupied(_) => {}
        }
        kept_cov.push(ng16);
    }
    if kept_cov.is_empty() {
        return None;
    }
    let cov_bytes = write_coverage(&kept_cov);
    let bt_bytes = write_class_def(&remap_class_def(&bt_cd, mapping));
    let in_bytes = write_class_def(&remap_class_def(&in_cd, mapping));
    let lk_bytes = write_class_def(&remap_class_def(&lk_cd, mapping));
    let header_len = 12 + set_count * 2;
    let cov_pos = header_len;
    let bt_pos = cov_pos + cov_bytes.len();
    let in_pos = bt_pos + bt_bytes.len();
    let lk_pos = in_pos + in_bytes.len();
    let mut pos = lk_pos + lk_bytes.len();
    let mut set_offs = vec![0u16; set_count];
    for (class, sb) in &class_sets {
        set_offs[*class] = u16::try_from(pos).ok()?;
        pos += sb.len();
    }
    let mut out = Vec::new();
    p16(&mut out, 2);
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, u16::try_from(bt_pos).ok()?);
    p16(&mut out, u16::try_from(in_pos).ok()?);
    p16(&mut out, u16::try_from(lk_pos).ok()?);
    p16(&mut out, u16::try_from(set_count).ok()?);
    for o in set_offs {
        p16(&mut out, o);
    }
    out.extend(cov_bytes);
    out.extend(bt_bytes);
    out.extend(in_bytes);
    out.extend(lk_bytes);
    for sb in class_sets.values() {
        out.extend_from_slice(sb);
    }
    Some(out)
}

fn subset_chain_context_fmt3(data: &[u8], mapping: &Mapping, refs: &LookupRefs) -> Option<Vec<u8>> {
    let mut pos = 2;
    let mut groups: Vec<Vec<Vec<u8>>> = Vec::new();
    for _ in 0..3 {
        let count = usize::from(u16be(data, pos)?);
        pos += 2;
        let mut offs = Vec::new();
        for i in 0..count {
            offs.push(usize::from(u16be(data, pos + i * 2)?));
        }
        pos += count * 2;
        let mut bytes = Vec::new();
        for off in offs {
            bytes.push(subset_coverage(data, off, mapping)?);
        }
        groups.push(bytes);
    }
    let subst_count = usize::from(u16be(data, pos)?);
    pos += 2;
    let mut recs = Vec::new();
    let kept = refs.rewrite(data, pos, subst_count, &mut recs)?;
    if kept == 0 {
        return None;
    }
    let mut out = Vec::new();
    p16(&mut out, 3);
    let header_len = 2
        + 2
        + groups[0].len() * 2
        + 2
        + groups[1].len() * 2
        + 2
        + groups[2].len() * 2
        + 2
        + kept * 4;
    let mut pos_out = header_len;
    let mut group_offsets = Vec::new();
    for group in &groups {
        let mut offs = Vec::new();
        for b in group {
            offs.push(u16::try_from(pos_out).ok()?);
            pos_out += b.len();
        }
        group_offsets.push(offs);
    }
    for (i, offs) in group_offsets.iter().enumerate() {
        p16(&mut out, groups[i].len() as u16);
        for off in offs {
            p16(&mut out, *off);
        }
    }
    p16(&mut out, u16::try_from(kept).ok()?);
    out.extend_from_slice(&recs);
    for group in groups {
        for b in group {
            out.extend(b);
        }
    }
    Some(out)
}

fn subset_reverse_chain_subst(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    if u16be(data, 0)? != 1 {
        return None;
    }
    let cov_off = usize::from(u16be(data, 2)?);
    let cov = read_coverage(data, cov_off)?;
    let mut pos = 4;
    let bt_count = usize::from(u16be(data, pos)?);
    pos += 2;
    let mut bt_covs = Vec::with_capacity(bt_count);
    for _ in 0..bt_count {
        let off = usize::from(u16be(data, pos)?);
        pos += 2;
        bt_covs.push(subset_coverage(data, off, mapping)?);
    }
    let lk_count = usize::from(u16be(data, pos)?);
    pos += 2;
    let mut lk_covs = Vec::with_capacity(lk_count);
    for _ in 0..lk_count {
        let off = usize::from(u16be(data, pos)?);
        pos += 2;
        lk_covs.push(subset_coverage(data, off, mapping)?);
    }
    let glyph_count = usize::from(u16be(data, pos)?);
    pos += 2;
    let mut kept_cov = Vec::new();
    let mut subs = Vec::new();
    for (i, g) in cov.into_iter().take(glyph_count).enumerate() {
        let Some(ng) = mapping.new_id(u32::from(g)) else {
            continue;
        };
        let Ok(ng16) = u16::try_from(ng) else {
            continue;
        };
        let target = u16be(data, pos + i * 2)?;
        let Some(nt) = map_gid(mapping, target) else {
            continue;
        };
        kept_cov.push(ng16);
        subs.push(nt);
    }
    if kept_cov.is_empty() {
        return None;
    }
    let main_cov = write_coverage(&kept_cov);
    let header_len = 10 + bt_covs.len() * 2 + lk_covs.len() * 2 + subs.len() * 2;
    let mut next = header_len;
    let main_pos = next;
    next += main_cov.len();
    let mut bt_offs = Vec::with_capacity(bt_covs.len());
    for c in &bt_covs {
        bt_offs.push(u16::try_from(next).ok()?);
        next += c.len();
    }
    let mut lk_offs = Vec::with_capacity(lk_covs.len());
    for c in &lk_covs {
        lk_offs.push(u16::try_from(next).ok()?);
        next += c.len();
    }
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(main_pos).ok()?);
    p16(&mut out, u16::try_from(bt_covs.len()).ok()?);
    for o in bt_offs {
        p16(&mut out, o);
    }
    p16(&mut out, u16::try_from(lk_covs.len()).ok()?);
    for o in lk_offs {
        p16(&mut out, o);
    }
    p16(&mut out, u16::try_from(subs.len()).ok()?);
    for s in subs {
        p16(&mut out, s);
    }
    out.extend(main_cov);
    for c in bt_covs {
        out.extend(c);
    }
    for c in lk_covs {
        out.extend(c);
    }
    Some(out)
}

fn value_size(format: u16) -> usize {
    (format & 0x00FF).count_ones() as usize * 2
}

fn is_variation_index(data: &[u8], abs: usize) -> bool {
    u16be(data, abs + 4) == Some(0x8000)
}

fn read_device(data: &[u8], abs: usize) -> Option<Vec<u8>> {
    let start = usize::from(u16be(data, abs)?);
    let end = usize::from(u16be(data, abs + 2)?);
    let format = u16be(data, abs + 4)?;
    if format == 0x8000 {
        return Some(data.get(abs..abs + 6)?.to_vec());
    }
    if (1..=3).contains(&format) {
        if end < start {
            return None;
        }
        let count = end - start + 1;
        let bits = match format {
            1 => 2,
            2 => 4,
            _ => 8,
        };
        let words = (count * bits).div_ceil(16);
        let len = 6 + words * 2;
        return Some(data.get(abs..abs + len)?.to_vec());
    }
    None
}

struct DeviceWriter<'a> {
    data: &'a [u8],
    src_sub: usize,
    tables: Vec<Vec<u8>>,
    refs: Vec<(usize, usize)>,
}

impl<'a> DeviceWriter<'a> {
    fn new(data: &'a [u8], src_sub: usize) -> Self {
        Self {
            data,
            src_sub,
            tables: Vec::new(),
            refs: Vec::new(),
        }
    }

    fn copy_value(&mut self, vf: u16, src_off: usize, out: &mut Vec<u8>) -> Option<()> {
        let mut p = src_off;
        for bit in 0..8u16 {
            if vf & (1 << bit) == 0 {
                continue;
            }
            let b = self.data.get(p..p + 2)?;
            p += 2;
            if bit < 4 {
                out.extend_from_slice(b);
            } else {
                let v = u16::from_be_bytes([b[0], b[1]]);
                if v == 0 {
                    out.extend_from_slice(&[0, 0]);
                } else {
                    let abs = self.src_sub.checked_add(usize::from(v))?;
                    if is_variation_index(self.data, abs) {
                        // No variation tables survive the web profile; drop the
                        // VariationIndex offset rather than leaving a dangling reference.
                        out.extend_from_slice(&[0, 0]);
                    } else {
                        let bytes = read_device(self.data, abs)?;
                        let idx = self.tables.len();
                        self.tables.push(bytes);
                        let pos = out.len();
                        out.extend_from_slice(&[0, 0]);
                        self.refs.push((pos, idx));
                    }
                }
            }
        }
        Some(())
    }

    fn finish(self, out: &mut Vec<u8>) -> Option<()> {
        let mut base = out.len();
        let mut offs = Vec::with_capacity(self.tables.len());
        for t in &self.tables {
            offs.push(u16::try_from(base).ok()?);
            base += t.len();
        }
        for (pos, idx) in &self.refs {
            out[*pos..*pos + 2].copy_from_slice(&offs[*idx].to_be_bytes());
        }
        for t in &self.tables {
            out.extend_from_slice(t);
        }
        Some(())
    }
}

fn copy_anchor(data: &[u8], abs: usize) -> Option<Vec<u8>> {
    match u16be(data, abs)? {
        1 => Some(data.get(abs..abs + 6)?.to_vec()),
        2 => Some(data.get(abs..abs + 8)?.to_vec()),
        3 => {
            let mut out = data.get(abs..abs + 10)?.to_vec();
            for field in [6usize, 8usize] {
                let off = usize::from(u16be(data, abs + field)?);
                if off != 0 {
                    if is_variation_index(data, abs + off) {
                        out[field..field + 2].fill(0);
                    } else {
                        let bytes = read_device(data, abs + off)?;
                        let new_off = u16::try_from(out.len()).ok()?;
                        out[field..field + 2].copy_from_slice(&new_off.to_be_bytes());
                        out.extend_from_slice(&bytes);
                    }
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn subset_pair_pos(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    match u16be(data, 0)? {
        1 => subset_pair_pos_format1(data, mapping),
        2 => subset_pair_pos_format2(data, mapping),
        _ => None,
    }
}

fn subset_pair_pos_format1(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    let glyphs = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let vf1 = u16be(data, 4)?;
    let vf2 = u16be(data, 6)?;
    let count = usize::from(u16be(data, 8)?);
    let size1 = value_size(vf1);
    let size2 = value_size(vf2);
    let mut entries = Vec::new();
    for (i, g) in glyphs.iter().enumerate().take(count.min(glyphs.len())) {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let Ok(ng16) = u16::try_from(ng) else {
            continue;
        };
        let set_off = usize::from(u16be(data, 10 + i * 2)?);
        let rec_count = usize::from(u16be(data, set_off)?);
        let mut recs = Vec::new();
        let mut p = set_off + 2;
        for _ in 0..rec_count {
            let second = u16be(data, p)?;
            p += 2;
            let v1 = p;
            p += size1;
            let v2 = p;
            p += size2;
            if let Some(ns) = map_gid(mapping, second) {
                recs.push((ns, v1, v2));
            }
        }
        if !recs.is_empty() {
            entries.push((ng16, recs));
        }
    }
    if entries.is_empty() {
        return None;
    }
    let cov: Vec<u16> = entries.iter().map(|(g, _)| *g).collect();
    let cov_bytes = write_coverage(&cov);
    let cov_pos = 10 + entries.len() * 2;
    let mut offsets = Vec::new();
    let mut pos = cov_pos + cov_bytes.len();
    for (_, recs) in &entries {
        offsets.push(u16::try_from(pos).ok()?);
        pos += 2 + recs.len() * (2 + size1 + size2);
    }
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, vf1);
    p16(&mut out, vf2);
    p16(&mut out, u16::try_from(entries.len()).ok()?);
    for off in offsets {
        p16(&mut out, off);
    }
    out.extend(cov_bytes);
    let mut dev = DeviceWriter::new(data, 0);
    for (_, recs) in &entries {
        p16(&mut out, u16::try_from(recs.len()).ok()?);
        for (ns, v1, v2) in recs {
            p16(&mut out, *ns);
            dev.copy_value(vf1, *v1, &mut out)?;
            dev.copy_value(vf2, *v2, &mut out)?;
        }
    }
    dev.finish(&mut out)?;
    Some(out)
}

fn subset_pair_pos_format2(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    let glyphs = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let vf1 = u16be(data, 4)?;
    let vf2 = u16be(data, 6)?;
    let cd1 = read_class_def(data, usize::from(u16be(data, 8)?))?;
    let cd2 = read_class_def(data, usize::from(u16be(data, 10)?))?;
    let c1_count = usize::from(u16be(data, 12)?);
    let c2_count = usize::from(u16be(data, 14)?);
    let retained: Vec<u16> = mapping
        .old_ids
        .iter()
        .filter_map(|g| u16::try_from(*g).ok())
        .collect();
    let mut cov_old = Vec::new();
    let mut cov_new = Vec::new();
    for g in glyphs {
        if let Some(ng) = mapping.new_id(u32::from(g)) {
            cov_old.push(g);
            cov_new.push(ng as u16);
        }
    }
    if cov_old.is_empty() {
        return None;
    }
    let c1 = |g: u16| usize::from(cd1.get(g));
    let c2 = |g: u16| usize::from(cd2.get(g));
    let used1: BTreeSet<usize> = cov_old.iter().map(|g| c1(*g)).collect();
    let used2: BTreeSet<usize> = retained.iter().map(|g| c2(*g)).collect();
    let map1: BTreeMap<usize, usize> = used1.iter().enumerate().map(|(n, o)| (*o, n)).collect();
    let map2: BTreeMap<usize, usize> = used2.iter().enumerate().map(|(n, o)| (*o, n)).collect();
    let cell = value_size(vf1) + value_size(vf2);
    let matrix_start = 16;
    if data.len() < matrix_start + c1_count * c2_count * cell {
        return None;
    }
    let mut new_cd1 = BTreeMap::new();
    for (old, new) in cov_old.iter().zip(cov_new.iter()) {
        if let Some(nc) = map1.get(&c1(*old)) {
            new_cd1.insert(*new, *nc as u16);
        }
    }
    let mut new_cd2 = BTreeMap::new();
    for g in &retained {
        let Some(new) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        if let Some(nc) = map2.get(&c2(*g)) {
            new_cd2.insert(new as u16, *nc as u16);
        }
    }
    let cov_bytes = write_coverage(&cov_new);
    let cd1_bytes = write_class_def(&new_cd1);
    let cd2_bytes = write_class_def(&new_cd2);
    let size1 = value_size(vf1);
    let n1 = map1.len() as u16;
    let n2 = map2.len() as u16;
    // PairPos format 2 keeps the class matrix inline at offset 16; the coverage and
    // class definitions follow it and are reached through their header offsets.
    let cov_pos = 16 + map1.len() * map2.len() * cell;
    let cd1_pos = cov_pos + cov_bytes.len();
    let cd2_pos = cd1_pos + cd1_bytes.len();
    let mut out = Vec::new();
    p16(&mut out, 2);
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, vf1);
    p16(&mut out, vf2);
    p16(&mut out, u16::try_from(cd1_pos).ok()?);
    p16(&mut out, u16::try_from(cd2_pos).ok()?);
    p16(&mut out, n1);
    p16(&mut out, n2);
    let mut dev = DeviceWriter::new(data, 0);
    for old1 in map1.keys() {
        if *old1 >= c1_count {
            return None;
        }
        for old2 in map2.keys() {
            if *old2 >= c2_count {
                return None;
            }
            let src = matrix_start + (*old1 * c2_count + *old2) * cell;
            dev.copy_value(vf1, src, &mut out)?;
            dev.copy_value(vf2, src + size1, &mut out)?;
        }
    }
    out.extend(cov_bytes);
    out.extend(cd1_bytes);
    out.extend(cd2_bytes);
    dev.finish(&mut out)?;
    Some(out)
}

fn subset_mark_base(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    if u16be(data, 0)? != 1 {
        return None;
    }
    let mark_cov = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let base_cov = read_coverage(data, usize::from(u16be(data, 4)?))?;
    let class_count = usize::from(u16be(data, 6)?);
    let mark_arr = usize::from(u16be(data, 8)?);
    let base_arr = usize::from(u16be(data, 10)?);
    let mark_count = usize::from(u16be(data, mark_arr)?);
    let base_count = usize::from(u16be(data, base_arr)?);
    let mut new_mark_cov = Vec::new();
    let mut mark_records = Vec::new();
    for (i, g) in mark_cov
        .iter()
        .enumerate()
        .take(mark_count.min(mark_cov.len()))
    {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let rec = mark_arr + 2 + i * 4;
        let class = u16be(data, rec)?;
        let off = usize::from(u16be(data, rec + 2)?);
        let anchor = if off == 0 {
            Vec::new()
        } else {
            copy_anchor(data, mark_arr + off)?
        };
        new_mark_cov.push(ng as u16);
        mark_records.push((class, anchor));
    }
    let mut new_base_cov = Vec::new();
    let mut base_rows = Vec::new();
    for (i, g) in base_cov
        .iter()
        .enumerate()
        .take(base_count.min(base_cov.len()))
    {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let rec = base_arr + 2 + i * class_count * 2;
        let mut anchors = Vec::new();
        for c in 0..class_count {
            let off = usize::from(u16be(data, rec + c * 2)?);
            anchors.push(if off == 0 {
                Vec::new()
            } else {
                copy_anchor(data, base_arr + off)?
            });
        }
        new_base_cov.push(ng as u16);
        base_rows.push(anchors);
    }
    if new_mark_cov.is_empty() || new_base_cov.is_empty() {
        return None;
    }
    let mark_cov_bytes = write_coverage(&new_mark_cov);
    let base_cov_bytes = write_coverage(&new_base_cov);
    let mut mark_body = Vec::new();
    let mut mark_offsets = Vec::new();
    let mut p = 2 + mark_records.len() * 4;
    for (_, anchor) in &mark_records {
        if anchor.is_empty() {
            mark_offsets.push(0);
        } else {
            mark_offsets.push(u16::try_from(p).ok()?);
            p += anchor.len();
            mark_body.extend_from_slice(anchor);
        }
    }
    let mut mark_array = Vec::new();
    p16(&mut mark_array, mark_records.len() as u16);
    for (i, (class, _)) in mark_records.iter().enumerate() {
        p16(&mut mark_array, *class);
        p16(&mut mark_array, mark_offsets[i]);
    }
    mark_array.extend(mark_body);
    let mut base_body = Vec::new();
    let mut base_rows_offs = Vec::new();
    let mut p = 2 + base_rows.len() * class_count * 2;
    for row in &base_rows {
        let mut offs = Vec::new();
        for a in row {
            if a.is_empty() {
                offs.push(0);
            } else {
                offs.push(u16::try_from(p).ok()?);
                p += a.len();
                base_body.extend_from_slice(a);
            }
        }
        base_rows_offs.push(offs);
    }
    let mut base_array = Vec::new();
    p16(&mut base_array, base_rows.len() as u16);
    for row in base_rows_offs {
        for off in row {
            p16(&mut base_array, off);
        }
    }
    base_array.extend(base_body);
    let mark_cov_pos = 12;
    let base_cov_pos = mark_cov_pos + mark_cov_bytes.len();
    let mark_arr_pos = base_cov_pos + base_cov_bytes.len();
    let base_arr_pos = mark_arr_pos + mark_array.len();
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(mark_cov_pos).ok()?);
    p16(&mut out, u16::try_from(base_cov_pos).ok()?);
    p16(&mut out, class_count as u16);
    p16(&mut out, u16::try_from(mark_arr_pos).ok()?);
    p16(&mut out, u16::try_from(base_arr_pos).ok()?);
    out.extend(mark_cov_bytes);
    out.extend(base_cov_bytes);
    out.extend(mark_array);
    out.extend(base_array);
    Some(out)
}

fn subset_mark_mark(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    if u16be(data, 0)? != 1 {
        return None;
    }
    let m1_cov = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let m2_cov = read_coverage(data, usize::from(u16be(data, 4)?))?;
    let class_count = usize::from(u16be(data, 6)?);
    let m1_arr = usize::from(u16be(data, 8)?);
    let m2_arr = usize::from(u16be(data, 10)?);
    let m1_count = usize::from(u16be(data, m1_arr)?);
    let m2_count = usize::from(u16be(data, m2_arr)?);
    let mut new_m1_cov = Vec::new();
    let mut m1_records = Vec::new();
    for (i, g) in m1_cov.iter().enumerate().take(m1_count.min(m1_cov.len())) {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let rec = m1_arr + 2 + i * 4;
        let class = u16be(data, rec)?;
        let off = usize::from(u16be(data, rec + 2)?);
        let anchor = if off == 0 {
            Vec::new()
        } else {
            copy_anchor(data, m1_arr + off)?
        };
        new_m1_cov.push(ng as u16);
        m1_records.push((class, anchor));
    }
    let mut new_m2_cov = Vec::new();
    let mut m2_rows = Vec::new();
    for (i, g) in m2_cov.iter().enumerate().take(m2_count.min(m2_cov.len())) {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let rec = m2_arr + 2 + i * class_count * 2;
        let mut anchors = Vec::new();
        for c in 0..class_count {
            let off = usize::from(u16be(data, rec + c * 2)?);
            anchors.push(if off == 0 {
                Vec::new()
            } else {
                copy_anchor(data, m2_arr + off)?
            });
        }
        new_m2_cov.push(ng as u16);
        m2_rows.push(anchors);
    }
    if new_m1_cov.is_empty() || new_m2_cov.is_empty() {
        return None;
    }
    let m1_cov_bytes = write_coverage(&new_m1_cov);
    let m2_cov_bytes = write_coverage(&new_m2_cov);
    let mut m1_body = Vec::new();
    let mut m1_offs = Vec::new();
    let mut p = 2 + m1_records.len() * 4;
    for (_, anchor) in &m1_records {
        if anchor.is_empty() {
            m1_offs.push(0);
        } else {
            m1_offs.push(u16::try_from(p).ok()?);
            p += anchor.len();
            m1_body.extend_from_slice(anchor);
        }
    }
    let mut m1_array = Vec::new();
    p16(&mut m1_array, m1_records.len() as u16);
    for (i, (class, _)) in m1_records.iter().enumerate() {
        p16(&mut m1_array, *class);
        p16(&mut m1_array, m1_offs[i]);
    }
    m1_array.extend(m1_body);
    let mut m2_body = Vec::new();
    let mut m2_offs = Vec::new();
    let mut p = 2 + m2_rows.len() * class_count * 2;
    for row in &m2_rows {
        let mut offs = Vec::new();
        for a in row {
            if a.is_empty() {
                offs.push(0);
            } else {
                offs.push(u16::try_from(p).ok()?);
                p += a.len();
                m2_body.extend_from_slice(a);
            }
        }
        m2_offs.push(offs);
    }
    let mut m2_array = Vec::new();
    p16(&mut m2_array, m2_rows.len() as u16);
    for row in m2_offs {
        for off in row {
            p16(&mut m2_array, off);
        }
    }
    m2_array.extend(m2_body);
    let m1_cov_pos = 12;
    let m2_cov_pos = m1_cov_pos + m1_cov_bytes.len();
    let m1_arr_pos = m2_cov_pos + m2_cov_bytes.len();
    let m2_arr_pos = m1_arr_pos + m1_array.len();
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(m1_cov_pos).ok()?);
    p16(&mut out, u16::try_from(m2_cov_pos).ok()?);
    p16(&mut out, class_count as u16);
    p16(&mut out, u16::try_from(m1_arr_pos).ok()?);
    p16(&mut out, u16::try_from(m2_arr_pos).ok()?);
    out.extend(m1_cov_bytes);
    out.extend(m2_cov_bytes);
    out.extend(m1_array);
    out.extend(m2_array);
    Some(out)
}

fn subset_single_pos(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    let fmt = u16be(data, 0)?;
    let glyphs = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let vf = u16be(data, 4)?;
    let size = value_size(vf);
    match fmt {
        1 => {
            let mut cov = Vec::new();
            for g in glyphs {
                if let Some(ng) = mapping.new_id(u32::from(g)) {
                    cov.push(ng as u16);
                }
            }
            if cov.is_empty() {
                return None;
            }
            let cov_bytes = write_coverage(&cov);
            let cov_pos = 6 + size;
            let mut out = Vec::new();
            p16(&mut out, 1);
            p16(&mut out, u16::try_from(cov_pos).ok()?);
            p16(&mut out, vf);
            let mut dev = DeviceWriter::new(data, 0);
            dev.copy_value(vf, 6, &mut out)?;
            out.extend(cov_bytes);
            dev.finish(&mut out)?;
            Some(out)
        }
        2 => {
            let count = usize::from(u16be(data, 6)?);
            let mut kept_cov = Vec::new();
            let mut srcs = Vec::new();
            for (i, g) in glyphs.into_iter().take(count).enumerate() {
                if let Some(ng) = mapping.new_id(u32::from(g)) {
                    kept_cov.push(ng as u16);
                    srcs.push(8 + i * size);
                }
            }
            if kept_cov.is_empty() {
                return None;
            }
            let cov_bytes = write_coverage(&kept_cov);
            let cov_pos = 8 + srcs.len() * size;
            let mut out = Vec::new();
            p16(&mut out, 2);
            p16(&mut out, u16::try_from(cov_pos).ok()?);
            p16(&mut out, vf);
            p16(&mut out, u16::try_from(srcs.len()).ok()?);
            let mut dev = DeviceWriter::new(data, 0);
            for s in &srcs {
                dev.copy_value(vf, *s, &mut out)?;
            }
            out.extend(cov_bytes);
            dev.finish(&mut out)?;
            Some(out)
        }
        _ => None,
    }
}

fn subset_cursive_pos(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    if u16be(data, 0)? != 1 {
        return None;
    }
    let glyphs = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let count = usize::from(u16be(data, 4)?);
    let mut entries: Vec<(u16, u16, u16)> = Vec::new();
    for (i, g) in glyphs.iter().enumerate().take(count.min(glyphs.len())) {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let rec = 6 + i * 4;
        let entry = u16be(data, rec)?;
        let exit = u16be(data, rec + 2)?;
        entries.push((ng as u16, entry, exit));
    }
    if entries.is_empty() {
        return None;
    }
    let cov: Vec<u16> = entries.iter().map(|(g, _, _)| *g).collect();
    let cov_bytes = write_coverage(&cov);
    let cov_pos = 6 + entries.len() * 4;
    let mut pos = cov_pos + cov_bytes.len();
    let mut rec_offsets = Vec::new();
    let mut anchors: Vec<Vec<u8>> = Vec::new();
    for (_, entry, exit) in &entries {
        let mut pair = Vec::new();
        for off in [*entry, *exit] {
            if off == 0 {
                pair.push(0u16);
            } else {
                let a = copy_anchor(data, usize::from(off))?;
                pair.push(u16::try_from(pos).ok()?);
                pos += a.len();
                anchors.push(a);
            }
        }
        rec_offsets.push(pair);
    }
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, u16::try_from(entries.len()).ok()?);
    for pair in rec_offsets {
        p16(&mut out, pair[0]);
        p16(&mut out, pair[1]);
    }
    out.extend(cov_bytes);
    for a in anchors {
        out.extend(a);
    }
    Some(out)
}

fn subset_mark_lig(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    if u16be(data, 0)? != 1 {
        return None;
    }
    let mark_cov = read_coverage(data, usize::from(u16be(data, 2)?))?;
    let lig_cov = read_coverage(data, usize::from(u16be(data, 4)?))?;
    let class_count = usize::from(u16be(data, 6)?);
    let mark_arr = usize::from(u16be(data, 8)?);
    let lig_arr = usize::from(u16be(data, 10)?);
    let mark_count = usize::from(u16be(data, mark_arr)?);
    let lig_count = usize::from(u16be(data, lig_arr)?);
    let mut new_mark_cov = Vec::new();
    let mut mark_records: Vec<(u16, Vec<u8>)> = Vec::new();
    for (i, g) in mark_cov
        .iter()
        .enumerate()
        .take(mark_count.min(mark_cov.len()))
    {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let rec = mark_arr + 2 + i * 4;
        let class = u16be(data, rec)?;
        let off = usize::from(u16be(data, rec + 2)?);
        let anchor = if off == 0 {
            Vec::new()
        } else {
            copy_anchor(data, mark_arr + off)?
        };
        new_mark_cov.push(ng as u16);
        mark_records.push((class, anchor));
    }
    let mut new_lig_cov = Vec::new();
    let mut lig_components: Vec<Vec<Vec<Vec<u8>>>> = Vec::new();
    for (i, g) in lig_cov
        .iter()
        .enumerate()
        .take(lig_count.min(lig_cov.len()))
    {
        let Some(ng) = mapping.new_id(u32::from(*g)) else {
            continue;
        };
        let attach_off = usize::from(u16be(data, lig_arr + 2 + i * 2)?);
        let attach_abs = lig_arr + attach_off;
        let comp_count = usize::from(u16be(data, attach_abs)?);
        let mut rows: Vec<Vec<Vec<u8>>> = Vec::new();
        for c in 0..comp_count {
            let mut anchors = Vec::new();
            for cl in 0..class_count {
                let off = usize::from(u16be(data, attach_abs + 2 + (c * class_count + cl) * 2)?);
                anchors.push(if off == 0 {
                    Vec::new()
                } else {
                    copy_anchor(data, attach_abs + off)?
                });
            }
            rows.push(anchors);
        }
        new_lig_cov.push(ng as u16);
        lig_components.push(rows);
    }
    if new_mark_cov.is_empty() || new_lig_cov.is_empty() {
        return None;
    }
    let mark_cov_bytes = write_coverage(&new_mark_cov);
    let lig_cov_bytes = write_coverage(&new_lig_cov);
    let mut mark_body = Vec::new();
    let mut mark_offs = Vec::new();
    let mut p = 2 + mark_records.len() * 4;
    for (_, anchor) in &mark_records {
        if anchor.is_empty() {
            mark_offs.push(0);
        } else {
            mark_offs.push(u16::try_from(p).ok()?);
            p += anchor.len();
            mark_body.extend_from_slice(anchor);
        }
    }
    let mut mark_array = Vec::new();
    p16(&mut mark_array, u16::try_from(mark_records.len()).ok()?);
    for (i, (class, _)) in mark_records.iter().enumerate() {
        p16(&mut mark_array, *class);
        p16(&mut mark_array, mark_offs[i]);
    }
    mark_array.extend(mark_body);
    let mut attach_blobs = Vec::new();
    for rows in &lig_components {
        let mut body = Vec::new();
        let mut offs = Vec::new();
        let mut p = 2 + rows.len() * class_count * 2;
        for row in rows {
            let mut row_offs = Vec::new();
            for a in row {
                if a.is_empty() {
                    row_offs.push(0);
                } else {
                    row_offs.push(u16::try_from(p).ok()?);
                    p += a.len();
                    body.extend_from_slice(a);
                }
            }
            offs.push(row_offs);
        }
        let mut att = Vec::new();
        p16(&mut att, u16::try_from(rows.len()).ok()?);
        for row_offs in offs {
            for o in row_offs {
                p16(&mut att, o);
            }
        }
        att.extend(body);
        attach_blobs.push(att);
    }
    let mut lig_array = Vec::new();
    p16(&mut lig_array, u16::try_from(attach_blobs.len()).ok()?);
    let mut p = 2 + attach_blobs.len() * 2;
    let mut attach_offs = Vec::new();
    for b in &attach_blobs {
        attach_offs.push(u16::try_from(p).ok()?);
        p += b.len();
    }
    for o in attach_offs {
        p16(&mut lig_array, o);
    }
    for b in attach_blobs {
        lig_array.extend(b);
    }
    let mark_cov_pos = 12;
    let lig_cov_pos = mark_cov_pos + mark_cov_bytes.len();
    let mark_arr_pos = lig_cov_pos + lig_cov_bytes.len();
    let lig_arr_pos = mark_arr_pos + mark_array.len();
    let mut out = Vec::new();
    p16(&mut out, 1);
    p16(&mut out, u16::try_from(mark_cov_pos).ok()?);
    p16(&mut out, u16::try_from(lig_cov_pos).ok()?);
    p16(&mut out, u16::try_from(class_count).ok()?);
    p16(&mut out, u16::try_from(mark_arr_pos).ok()?);
    p16(&mut out, u16::try_from(lig_arr_pos).ok()?);
    out.extend(mark_cov_bytes);
    out.extend(lig_cov_bytes);
    out.extend(mark_array);
    out.extend(lig_array);
    Some(out)
}

fn subset_attach_list(data: &[u8], off: usize, mapping: &Mapping) -> Option<Vec<u8>> {
    let cov_off = usize::from(u16be(data, off)?);
    let count = usize::from(u16be(data, off + 2)?);
    let glyphs = read_coverage(data, off.checked_add(cov_off)?)?;
    let mut kept_cov = Vec::new();
    let mut points: Vec<Vec<u8>> = Vec::new();
    for (i, g) in glyphs.into_iter().take(count).enumerate() {
        let Some(ng) = mapping.new_id(u32::from(g)) else {
            continue;
        };
        let pt_off = usize::from(u16be(data, off + 4 + i * 2)?);
        let pt = off.checked_add(pt_off)?;
        let pcount = usize::from(u16be(data, pt)?);
        let mut pbytes = Vec::new();
        p16(&mut pbytes, u16::try_from(pcount).ok()?);
        for k in 0..pcount {
            p16(&mut pbytes, u16be(data, pt + 2 + k * 2)?);
        }
        kept_cov.push(u16::try_from(ng).ok()?);
        points.push(pbytes);
    }
    if kept_cov.is_empty() {
        return None;
    }
    let cov_bytes = write_coverage(&kept_cov);
    let cov_pos = 4 + kept_cov.len() * 2;
    let mut pos = cov_pos + cov_bytes.len();
    let mut offs = Vec::new();
    for b in &points {
        offs.push(u16::try_from(pos).ok()?);
        pos += b.len();
    }
    let mut out = Vec::new();
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, u16::try_from(kept_cov.len()).ok()?);
    for o in offs {
        p16(&mut out, o);
    }
    out.extend(cov_bytes);
    for b in points {
        out.extend(b);
    }
    Some(out)
}

fn subset_lig_caret_list(data: &[u8], off: usize, mapping: &Mapping) -> Option<Vec<u8>> {
    let cov_off = usize::from(u16be(data, off)?);
    let count = usize::from(u16be(data, off + 2)?);
    let glyphs = read_coverage(data, off.checked_add(cov_off)?)?;
    let mut kept_cov = Vec::new();
    let mut ligs: Vec<Vec<u8>> = Vec::new();
    for (i, g) in glyphs.into_iter().take(count).enumerate() {
        let Some(ng) = mapping.new_id(u32::from(g)) else {
            continue;
        };
        let lg_off = usize::from(u16be(data, off + 4 + i * 2)?);
        let lg = off.checked_add(lg_off)?;
        let caret_count = usize::from(u16be(data, lg)?);
        let mut caret_blobs: Vec<Vec<u8>> = Vec::new();
        for k in 0..caret_count {
            let cv_off = usize::from(u16be(data, lg + 2 + k * 2)?);
            let cv = lg.checked_add(cv_off)?;
            let blob = match u16be(data, cv)? {
                1 | 2 => data.get(cv..cv + 4)?.to_vec(),
                3 => {
                    let coord = data.get(cv + 2..cv + 4)?.to_vec();
                    let dv_off = usize::from(u16be(data, cv + 4)?);
                    if dv_off == 0 || is_variation_index(data, cv.checked_add(dv_off)?) {
                        // Drop the variation device and emit CaretValue format 1.
                        let mut b = Vec::with_capacity(4);
                        p16(&mut b, 1);
                        b.extend_from_slice(&coord);
                        b
                    } else {
                        let mut b = data.get(cv..cv + 6)?.to_vec();
                        let bytes = read_device(data, cv.checked_add(dv_off)?)?;
                        let new_off = u16::try_from(b.len()).ok()?;
                        b[4..6].copy_from_slice(&new_off.to_be_bytes());
                        b.extend_from_slice(&bytes);
                        b
                    }
                }
                _ => return None,
            };
            caret_blobs.push(blob);
        }
        let mut lgb = Vec::new();
        p16(&mut lgb, u16::try_from(caret_blobs.len()).ok()?);
        let mut p = 2 + caret_blobs.len() * 2;
        let mut coffs = Vec::new();
        for cb in &caret_blobs {
            coffs.push(u16::try_from(p).ok()?);
            p += cb.len();
        }
        for o in coffs {
            p16(&mut lgb, o);
        }
        for cb in caret_blobs {
            lgb.extend_from_slice(&cb);
        }
        kept_cov.push(u16::try_from(ng).ok()?);
        ligs.push(lgb);
    }
    if kept_cov.is_empty() {
        return None;
    }
    let cov_bytes = write_coverage(&kept_cov);
    let cov_pos = 4 + kept_cov.len() * 2;
    let mut pos = cov_pos + cov_bytes.len();
    let mut offs = Vec::new();
    for lg in &ligs {
        offs.push(u16::try_from(pos).ok()?);
        pos += lg.len();
    }
    let mut out = Vec::new();
    p16(&mut out, u16::try_from(cov_pos).ok()?);
    p16(&mut out, u16::try_from(kept_cov.len()).ok()?);
    for o in offs {
        p16(&mut out, o);
    }
    out.extend(cov_bytes);
    for lg in ligs {
        out.extend(lg);
    }
    Some(out)
}

pub(crate) fn subset_gdef(data: &[u8], mapping: &Mapping) -> Option<Vec<u8>> {
    if data.len() < 12 {
        return None;
    }
    let version = u32be(data, 0)?;
    let class_off = usize::from(u16be(data, 4)?);
    let attach_list_off = usize::from(u16be(data, 6)?);
    let lig_caret_off = usize::from(u16be(data, 8)?);
    let mark_attach_off = usize::from(u16be(data, 10)?);
    let mark_sets_off = if version >= 0x0001_0002 {
        usize::from(u16be(data, 12)?)
    } else {
        0
    };
    let classes = if class_off != 0 {
        let old = read_class_def(data, class_off)?;
        let mut new = BTreeMap::new();
        for g in &mapping.old_ids {
            let g16 = u16::try_from(*g).ok()?;
            let Some(ng) = mapping.new_id(*g) else {
                continue;
            };
            let c = old.get(g16);
            if c != 0 {
                new.insert(ng as u16, c);
            }
        }
        Some(new)
    } else {
        None
    };
    let mark_attach = if mark_attach_off != 0 {
        let old = read_class_def(data, mark_attach_off)?;
        let mut new = BTreeMap::new();
        for g in &mapping.old_ids {
            let g16 = u16::try_from(*g).ok()?;
            let Some(ng) = mapping.new_id(*g) else {
                continue;
            };
            let c = old.get(g16);
            if c != 0 {
                new.insert(ng as u16, c);
            }
        }
        Some(new)
    } else {
        None
    };
    let mark_sets = if version >= 0x0001_0002 && mark_sets_off != 0 {
        if u16be(data, mark_sets_off)? != 1 {
            return None;
        }
        let count = usize::from(u16be(data, mark_sets_off + 2)?);
        let mut sets = Vec::new();
        for i in 0..count {
            let cov_off = u32be(data, mark_sets_off + 4 + i * 4)? as usize + mark_sets_off;
            let glyphs = read_coverage(data, cov_off)?;
            let new_glyphs: Vec<u16> = glyphs
                .into_iter()
                .filter_map(|g| mapping.new_id(u32::from(g)).map(|n| n as u16))
                .collect();
            sets.push(write_coverage(&new_glyphs));
        }
        Some(sets)
    } else {
        None
    };
    // The layout subsetter is only used by the web profile, which drops the
    // variation tables; retain no ItemVariationStore (its VariationIndex
    // references are dropped above).
    let item_store: Option<Vec<u8>> = None;
    let attach_list = if attach_list_off != 0 {
        subset_attach_list(data, attach_list_off, mapping)
    } else {
        None
    };
    let lig_caret = if lig_caret_off != 0 {
        subset_lig_caret_list(data, lig_caret_off, mapping)
    } else {
        None
    };
    build_gdef(
        classes.as_ref(),
        mark_attach.as_ref(),
        mark_sets.as_ref(),
        item_store.as_deref(),
        attach_list.as_deref(),
        lig_caret.as_deref(),
    )
}

fn build_gdef(
    classes: Option<&BTreeMap<u16, u16>>,
    mark_attach: Option<&BTreeMap<u16, u16>>,
    mark_sets: Option<&Vec<Vec<u8>>>,
    item_store: Option<&[u8]>,
    attach_list: Option<&[u8]>,
    lig_caret: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let class_bytes = classes.map(write_class_def);
    let attach_bytes = mark_attach.map(write_class_def);
    let use_v13 = item_store.is_some();
    let use_v12 = use_v13 || mark_sets.is_some();
    let header_len = if use_v13 {
        18
    } else if use_v12 {
        14
    } else {
        12
    };
    let mut pos = header_len;
    let class_pos = class_bytes.as_ref().map(|b| {
        let at = pos;
        pos += b.len();
        at
    });
    let attach_pos = attach_bytes.as_ref().map(|b| {
        let at = pos;
        pos += b.len();
        at
    });
    let attach_list_pos = attach_list.map(|b| {
        let at = pos;
        pos += b.len();
        at
    });
    let lig_caret_pos = lig_caret.map(|b| {
        let at = pos;
        pos += b.len();
        at
    });
    let mark_sets_pos = mark_sets.map(|sets| {
        let at = pos;
        let mut block_len = 4 + sets.len() * 4;
        for s in sets {
            block_len += s.len();
        }
        pos += block_len;
        at
    });
    let item_pos = item_store.map(|b| {
        let at = pos;
        pos += b.len();
        at
    });
    let version = if use_v13 {
        0x0001_0003
    } else if use_v12 {
        0x0001_0002
    } else {
        0x0001_0000
    };
    let mut out = Vec::new();
    p32(&mut out, version);
    p16(&mut out, class_pos.map_or(0, |v| v as u16));
    p16(&mut out, attach_list_pos.map_or(0, |v| v as u16));
    p16(&mut out, lig_caret_pos.map_or(0, |v| v as u16));
    p16(&mut out, attach_pos.map_or(0, |v| v as u16));
    if use_v12 {
        p16(&mut out, mark_sets_pos.map_or(0, |v| v as u16));
    }
    if use_v13 {
        p32(&mut out, u32::try_from(item_pos.unwrap_or(0)).ok()?);
    }
    if let Some(b) = class_bytes {
        out.extend(b);
    }
    if let Some(b) = attach_bytes {
        out.extend(b);
    }
    if let Some(b) = attach_list {
        out.extend_from_slice(b);
    }
    if let Some(b) = lig_caret {
        out.extend_from_slice(b);
    }
    if let Some(sets) = mark_sets {
        let mut body = Vec::new();
        let mut offsets = Vec::new();
        let mut p = 4 + sets.len() * 4;
        for s in sets {
            offsets.push(u32::try_from(p).ok()?);
            p += s.len();
            body.extend_from_slice(s);
        }
        p16(&mut out, 1);
        p16(&mut out, sets.len() as u16);
        for off in offsets {
            p32(&mut out, off);
        }
        out.extend(body);
    }
    if let Some(b) = item_store {
        out.extend_from_slice(b);
    }
    Some(out)
}

#[cfg(test)]
pub(crate) fn subset_post_v3(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    p32(&mut out, 0x0003_0000);
    if data.len() >= 32 {
        out.extend_from_slice(&data[4..32]);
    } else {
        out.extend_from_slice(&[0u8; 28]);
    }
    out
}

#[allow(dead_code)]
pub(crate) fn subset_name(data: &[u8]) -> Vec<u8> {
    subset_name_with_ids(data, &[])
}

/// `Layout.subset_name(data, keep_ids)`: name IDs 0-6 plus the kept variation
/// names (fvar axis/instance names and STAT axis/value names).
pub(crate) fn subset_name_with_ids(data: &[u8], keep_ids: &[u16]) -> Vec<u8> {
    if data.len() < 6 {
        return data.to_vec();
    }
    let format = u16be(data, 0).unwrap_or(1);
    if format != 0 {
        return data.to_vec();
    }
    let count = usize::from(u16be(data, 2).unwrap_or(0));
    let storage_start = usize::from(u16be(data, 4).unwrap_or(0));
    if 6 + count * 12 > data.len() || storage_start > data.len() {
        return data.to_vec();
    }
    let storage = &data[storage_start..];
    let mut records = Vec::new();
    let mut strings = Vec::new();
    for i in 0..count {
        let rec = &data[6 + i * 12..6 + i * 12 + 12];
        let name_id = u16::from_be_bytes([rec[6], rec[7]]);
        if name_id > 6 && !keep_ids.contains(&name_id) {
            continue;
        }
        let len = usize::from(u16::from_be_bytes([rec[8], rec[9]]));
        let off = usize::from(u16::from_be_bytes([rec[10], rec[11]]));
        let Some(raw) = storage.get(off..off + len) else {
            continue;
        };
        let mut new_rec = rec.to_vec();
        let new_off = u16::try_from(strings.len()).unwrap_or(0);
        new_rec[10..12].copy_from_slice(&new_off.to_be_bytes());
        records.push(new_rec);
        strings.extend_from_slice(raw);
    }
    let mut out = Vec::with_capacity(6 + records.len() * 12 + strings.len());
    p16(&mut out, 0);
    p16(&mut out, records.len() as u16);
    p16(&mut out, (6 + records.len() * 12) as u16);
    for r in records {
        out.extend(r);
    }
    out.extend(strings);
    out
}

// ---------- GSUB glyph closure ----------

fn accepted(g: u32, targets: Option<&BTreeSet<u32>>, glyphs: &BTreeSet<u32>) -> bool {
    glyphs.contains(&g) && targets.is_none_or(|t| t.contains(&g))
}

fn class_of(cd: &ClassDef, g: u32) -> u16 {
    u16::try_from(g).map(|g| cd.get(g)).unwrap_or(0)
}

fn retained_classes(cd: &ClassDef, glyphs: &BTreeSet<u32>) -> BTreeSet<u16> {
    glyphs.iter().map(|g| class_of(cd, *g)).collect()
}

fn retained_in_class(cd: &ClassDef, glyphs: &BTreeSet<u32>, class: u16) -> Vec<u32> {
    glyphs
        .iter()
        .copied()
        .filter(|g| class_of(cd, *g) == class)
        .collect()
}

struct GsubReader<'a> {
    data: &'a [u8],
    lookups: Vec<usize>,
}

impl<'a> GsubReader<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        if data.len() < 10 {
            return None;
        }
        let lookup_off = usize::from(u16be(data, 8)?);
        if lookup_off >= data.len() {
            return None;
        }
        let count = usize::from(u16be(data, lookup_off)?);
        let mut lookups = Vec::with_capacity(count);
        for i in 0..count {
            let off = usize::from(u16be(data, lookup_off + 2 + i * 2)?);
            lookups.push(lookup_off.checked_add(off)?);
        }
        Some(Self { data, lookups })
    }

    fn close_on(
        &self,
        lookup_idx: u16,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) {
        if depth > 8 {
            return;
        }
        let Some(&abs) = self.lookups.get(usize::from(lookup_idx)) else {
            return;
        };
        let Some(lookup_type) = u16be(self.data, abs) else {
            return;
        };
        let Some(sub_count) = u16be(self.data, abs + 4).map(usize::from) else {
            return;
        };
        for i in 0..sub_count {
            let Some(off) = u16be(self.data, abs + 6 + i * 2).map(usize::from) else {
                return;
            };
            if let Some(sub_abs) = abs.checked_add(off) {
                self.close_subtable(lookup_type, sub_abs, targets, glyphs, depth);
            }
        }
    }

    fn close_subtable(
        &self,
        lookup_type: u16,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) {
        let data = self.data;
        if lookup_type == 7 {
            if u16be(data, abs) == Some(1) {
                if let (Some(inner_type), Some(ext_off)) =
                    (u16be(data, abs + 2), u32be(data, abs + 4))
                {
                    if let Some(inner_abs) = abs.checked_add(ext_off as usize) {
                        self.close_subtable(inner_type, inner_abs, targets, glyphs, depth);
                    }
                }
            }
            return;
        }
        match lookup_type {
            1 => self.close_single(abs, targets, glyphs),
            2 => self.close_multiple(abs, targets, glyphs),
            3 => self.close_alternate(abs, targets, glyphs),
            4 => self.close_ligature(abs, targets, glyphs),
            5 => self.close_context(abs, targets, glyphs, depth),
            6 => self.close_chain_context(abs, targets, glyphs, depth),
            8 => self.close_reverse_chain(abs, targets, glyphs),
            _ => {}
        }
    }

    fn close_single(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
    ) {
        let data = self.data;
        let Some(fmt) = u16be(data, abs) else {
            return;
        };
        let Some(cov_off) = u16be(data, abs + 2).map(usize::from) else {
            return;
        };
        let Some(cov) = read_coverage(data, abs + cov_off) else {
            return;
        };
        let mut additions = Vec::new();
        match fmt {
            1 => {
                let Some(delta) = i16be(data, abs + 4) else {
                    return;
                };
                for g in cov {
                    if accepted(u32::from(g), targets, glyphs) {
                        additions.push(u32::from(g.wrapping_add(delta as u16)));
                    }
                }
            }
            2 => {
                let Some(count) = u16be(data, abs + 4).map(usize::from) else {
                    return;
                };
                for (i, g) in cov.into_iter().take(count).enumerate() {
                    if let Some(sub) = u16be(data, abs + 6 + i * 2) {
                        if accepted(u32::from(g), targets, glyphs) {
                            additions.push(u32::from(sub));
                        }
                    }
                }
            }
            _ => {}
        }
        glyphs.extend(additions);
    }

    fn close_multiple(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
    ) {
        let data = self.data;
        if u16be(data, abs) != Some(1) {
            return;
        }
        let Some(cov_off) = u16be(data, abs + 2).map(usize::from) else {
            return;
        };
        let Some(count) = u16be(data, abs + 4).map(usize::from) else {
            return;
        };
        let Some(cov) = read_coverage(data, abs + cov_off) else {
            return;
        };
        for (i, g) in cov.into_iter().take(count).enumerate() {
            let Some(seq_off) = u16be(data, abs + 6 + i * 2).map(usize::from) else {
                return;
            };
            if accepted(u32::from(g), targets, glyphs) {
                if let Some(seq) = read_u16_array(data, abs + seq_off) {
                    glyphs.extend(seq.into_iter().map(u32::from));
                }
            }
        }
    }

    fn close_alternate(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
    ) {
        let data = self.data;
        if u16be(data, abs) != Some(1) {
            return;
        }
        let Some(cov_off) = u16be(data, abs + 2).map(usize::from) else {
            return;
        };
        let Some(count) = u16be(data, abs + 4).map(usize::from) else {
            return;
        };
        let Some(cov) = read_coverage(data, abs + cov_off) else {
            return;
        };
        for (i, g) in cov.into_iter().take(count).enumerate() {
            let Some(set_off) = u16be(data, abs + 6 + i * 2).map(usize::from) else {
                return;
            };
            if accepted(u32::from(g), targets, glyphs) {
                if let Some(alts) = read_u16_array(data, abs + set_off) {
                    glyphs.extend(alts.into_iter().map(u32::from));
                }
            }
        }
    }

    fn close_ligature(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
    ) {
        let data = self.data;
        if u16be(data, abs) != Some(1) {
            return;
        }
        let Some(cov_off) = u16be(data, abs + 2).map(usize::from) else {
            return;
        };
        let Some(set_count) = u16be(data, abs + 4).map(usize::from) else {
            return;
        };
        let Some(cov) = read_coverage(data, abs + cov_off) else {
            return;
        };
        let mut additions = Vec::new();
        for (i, g) in cov.into_iter().take(set_count).enumerate() {
            if !accepted(u32::from(g), targets, glyphs) {
                continue;
            }
            let Some(set_off) = u16be(data, abs + 6 + i * 2).map(usize::from) else {
                return;
            };
            let Some(set_abs) = abs.checked_add(set_off) else {
                return;
            };
            let Some(lig_count) = u16be(data, set_abs).map(usize::from) else {
                return;
            };
            for j in 0..lig_count {
                let Some(lig_off) = u16be(data, set_abs + 2 + j * 2).map(usize::from) else {
                    return;
                };
                let Some(lig_abs) = set_abs.checked_add(lig_off) else {
                    return;
                };
                let Some(lig) = u16be(data, lig_abs) else {
                    return;
                };
                let Some(comp_count) = u16be(data, lig_abs + 2).map(usize::from) else {
                    return;
                };
                let mut ok = comp_count >= 1;
                for k in 1..comp_count {
                    let Some(c) = u16be(data, lig_abs + 4 + (k - 1) * 2) else {
                        ok = false;
                        break;
                    };
                    if !glyphs.contains(&u32::from(c)) {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    additions.push(u32::from(lig));
                }
            }
        }
        glyphs.extend(additions);
    }

    fn close_context(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) {
        let data = self.data;
        let Some(fmt) = u16be(data, abs) else {
            return;
        };
        match fmt {
            1 => if let Some(()) = self.close_context_format1(abs, targets, glyphs, depth) {},
            2 => if let Some(()) = self.close_context_format2(abs, targets, glyphs, depth) {},
            3 => if let Some(()) = self.close_context_format3(abs, targets, glyphs, depth) {},
            _ => {}
        }
    }

    fn close_context_format1(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) -> Option<()> {
        let data = self.data;
        let cov_off = usize::from(u16be(data, abs + 2)?);
        let set_count = usize::from(u16be(data, abs + 4)?);
        let cov = read_coverage(data, abs + cov_off)?;
        for (i, g) in cov.into_iter().take(set_count).enumerate() {
            if !accepted(u32::from(g), targets, glyphs) {
                continue;
            }
            let set_off = usize::from(u16be(data, abs + 6 + i * 2)?);
            let set_abs = abs.checked_add(set_off)?;
            let rule_count = usize::from(u16be(data, set_abs)?);
            for r in 0..rule_count {
                let rule_off = usize::from(u16be(data, set_abs + 2 + r * 2)?);
                let rule = set_abs.checked_add(rule_off)?;
                let glyph_count = usize::from(u16be(data, rule)?);
                let subst_count = usize::from(u16be(data, rule + 2)?);
                if glyph_count == 0 {
                    continue;
                }
                let mut inputs = Vec::with_capacity(glyph_count);
                inputs.push(vec![u32::from(g)]);
                let mut ok = true;
                for k in 1..glyph_count {
                    let Some(x) = u16be(data, rule + 4 + (k - 1) * 2) else {
                        ok = false;
                        break;
                    };
                    if !glyphs.contains(&u32::from(x)) {
                        ok = false;
                        break;
                    }
                    inputs.push(vec![u32::from(x)]);
                }
                if !ok {
                    continue;
                }
                let rec_base = rule + 4 + (glyph_count - 1) * 2;
                self.apply_records(rec_base, subst_count, &inputs, glyphs, depth);
            }
        }
        Some(())
    }

    fn close_context_format2(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) -> Option<()> {
        let data = self.data;
        let cov_off = usize::from(u16be(data, abs + 2)?);
        let cd_off = usize::from(u16be(data, abs + 4)?);
        let set_count = usize::from(u16be(data, abs + 6)?);
        let cov = read_coverage(data, abs + cov_off)?;
        let cd = read_class_def(data, abs + cd_off)?;
        let present = retained_classes(&cd, glyphs);
        for g in cov {
            if !accepted(u32::from(g), targets, glyphs) {
                continue;
            }
            let class = class_of(&cd, u32::from(g));
            if usize::from(class) >= set_count {
                continue;
            }
            let Some(set_off) = u16be(data, abs + 8 + usize::from(class) * 2) else {
                continue;
            };
            if set_off == 0 {
                continue;
            }
            let set_abs = abs.checked_add(usize::from(set_off))?;
            let rule_count = usize::from(u16be(data, set_abs)?);
            for r in 0..rule_count {
                let rule_off = usize::from(u16be(data, set_abs + 2 + r * 2)?);
                let rule = set_abs.checked_add(rule_off)?;
                let glyph_count = usize::from(u16be(data, rule)?);
                let subst_count = usize::from(u16be(data, rule + 2)?);
                if glyph_count == 0 {
                    continue;
                }
                let mut inputs = Vec::with_capacity(glyph_count);
                inputs.push(vec![u32::from(g)]);
                let mut ok = true;
                for k in 1..glyph_count {
                    let Some(cid) = u16be(data, rule + 4 + (k - 1) * 2) else {
                        ok = false;
                        break;
                    };
                    if !present.contains(&cid) {
                        ok = false;
                        break;
                    }
                    inputs.push(retained_in_class(&cd, glyphs, cid));
                }
                if !ok {
                    continue;
                }
                let rec_base = rule + 4 + (glyph_count - 1) * 2;
                self.apply_records(rec_base, subst_count, &inputs, glyphs, depth);
            }
        }
        Some(())
    }

    fn close_context_format3(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) -> Option<()> {
        let data = self.data;
        let glyph_count = usize::from(u16be(data, abs + 2)?);
        let mut cov_offs = Vec::with_capacity(glyph_count);
        for i in 0..glyph_count {
            cov_offs.push(usize::from(u16be(data, abs + 4 + i * 2)?));
        }
        let rec_pos = abs + 4 + glyph_count * 2;
        let subst_count = usize::from(u16be(data, rec_pos)?);
        let rec_base = rec_pos + 2;
        let mut inputs = Vec::with_capacity(glyph_count);
        for (pos, off) in cov_offs.into_iter().enumerate() {
            let cov = read_coverage(data, abs + off)?;
            let retained: Vec<u32> = cov
                .into_iter()
                .map(u32::from)
                .filter(|g| {
                    glyphs.contains(g) && (pos != 0 || targets.is_none_or(|t| t.contains(g)))
                })
                .collect();
            if retained.is_empty() {
                return None;
            }
            inputs.push(retained);
        }
        self.apply_records(rec_base, subst_count, &inputs, glyphs, depth);
        Some(())
    }

    fn close_chain_context(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) {
        let data = self.data;
        let Some(fmt) = u16be(data, abs) else {
            return;
        };
        match fmt {
            1 => {
                self.close_chain_format1(abs, targets, glyphs, depth);
            }
            2 => {
                self.close_chain_format2(abs, targets, glyphs, depth);
            }
            3 => {
                let _ = self.close_chain_format3(abs, targets, glyphs, depth);
            }
            _ => {}
        }
    }

    fn close_chain_format1(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) {
        let data = self.data;
        let Some(cov_off) = u16be(data, abs + 2).map(usize::from) else {
            return;
        };
        let Some(set_count) = u16be(data, abs + 4).map(usize::from) else {
            return;
        };
        let Some(cov) = read_coverage(data, abs + cov_off) else {
            return;
        };
        for (i, g) in cov.into_iter().take(set_count).enumerate() {
            if !accepted(u32::from(g), targets, glyphs) {
                continue;
            }
            let Some(set_off) = u16be(data, abs + 6 + i * 2).map(usize::from) else {
                return;
            };
            let Some(set_abs) = abs.checked_add(set_off) else {
                return;
            };
            let Some(rule_count) = u16be(data, set_abs).map(usize::from) else {
                return;
            };
            for r in 0..rule_count {
                let Some(rule_off) = u16be(data, set_abs + 2 + r * 2).map(usize::from) else {
                    return;
                };
                let Some(rule) = set_abs.checked_add(rule_off) else {
                    return;
                };
                let Some(()) = self.close_chain_rule1(rule, u32::from(g), glyphs, depth) else {
                    return;
                };
            }
        }
    }

    fn close_chain_rule1(
        &self,
        rule: usize,
        first: u32,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) -> Option<()> {
        let data = self.data;
        let mut pos = rule;
        let bt = usize::from(u16be(data, pos)?);
        pos += 2;
        for _ in 0..bt {
            let g = u16be(data, pos)?;
            pos += 2;
            if !glyphs.contains(&u32::from(g)) {
                return Some(());
            }
        }
        let input_count = usize::from(u16be(data, pos)?);
        pos += 2;
        if input_count == 0 {
            return Some(());
        }
        let mut inputs = Vec::with_capacity(input_count);
        inputs.push(vec![first]);
        for _ in 1..input_count {
            let g = u16be(data, pos)?;
            pos += 2;
            if !glyphs.contains(&u32::from(g)) {
                return Some(());
            }
            inputs.push(vec![u32::from(g)]);
        }
        let lk = usize::from(u16be(data, pos)?);
        pos += 2;
        for _ in 0..lk {
            let g = u16be(data, pos)?;
            pos += 2;
            if !glyphs.contains(&u32::from(g)) {
                return Some(());
            }
        }
        let subst_count = usize::from(u16be(data, pos)?);
        pos += 2;
        self.apply_records(pos, subst_count, &inputs, glyphs, depth);
        Some(())
    }

    fn close_chain_format2(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) {
        let data = self.data;
        let Some(cov_off) = u16be(data, abs + 2).map(usize::from) else {
            return;
        };
        let Some(bt_cd_off) = u16be(data, abs + 4).map(usize::from) else {
            return;
        };
        let Some(in_cd_off) = u16be(data, abs + 6).map(usize::from) else {
            return;
        };
        let Some(lk_cd_off) = u16be(data, abs + 8).map(usize::from) else {
            return;
        };
        let Some(set_count) = u16be(data, abs + 10).map(usize::from) else {
            return;
        };
        let Some(cov) = read_coverage(data, abs + cov_off) else {
            return;
        };
        let Some(bt_cd) = read_class_def(data, abs + bt_cd_off) else {
            return;
        };
        let Some(in_cd) = read_class_def(data, abs + in_cd_off) else {
            return;
        };
        let Some(lk_cd) = read_class_def(data, abs + lk_cd_off) else {
            return;
        };
        let bt_present = retained_classes(&bt_cd, glyphs);
        let in_present = retained_classes(&in_cd, glyphs);
        let lk_present = retained_classes(&lk_cd, glyphs);
        for g in cov {
            if !accepted(u32::from(g), targets, glyphs) {
                continue;
            }
            let class = class_of(&in_cd, u32::from(g));
            if usize::from(class) >= set_count {
                continue;
            }
            let Some(set_off) = u16be(data, abs + 12 + usize::from(class) * 2) else {
                return;
            };
            if set_off == 0 {
                continue;
            }
            let Some(set_abs) = abs.checked_add(usize::from(set_off)) else {
                return;
            };
            let Some(rule_count) = u16be(data, set_abs).map(usize::from) else {
                return;
            };
            for r in 0..rule_count {
                let Some(rule_off) = u16be(data, set_abs + 2 + r * 2).map(usize::from) else {
                    return;
                };
                let Some(rule) = set_abs.checked_add(rule_off) else {
                    return;
                };
                let _ = self.close_chain_rule2(
                    rule,
                    u32::from(g),
                    &bt_cd,
                    &in_cd,
                    &lk_cd,
                    &bt_present,
                    &in_present,
                    &lk_present,
                    glyphs,
                    depth,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn close_chain_rule2(
        &self,
        rule: usize,
        first: u32,
        bt_cd: &ClassDef,
        in_cd: &ClassDef,
        lk_cd: &ClassDef,
        bt_present: &BTreeSet<u16>,
        in_present: &BTreeSet<u16>,
        lk_present: &BTreeSet<u16>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) -> Option<()> {
        let data = self.data;
        let mut pos = rule;
        let bt = usize::from(u16be(data, pos)?);
        pos += 2;
        for _ in 0..bt {
            let c = u16be(data, pos)?;
            pos += 2;
            if !bt_present.contains(&c) {
                return Some(());
            }
        }
        let input_count = usize::from(u16be(data, pos)?);
        pos += 2;
        if input_count == 0 {
            return Some(());
        }
        let mut inputs = Vec::with_capacity(input_count);
        inputs.push(vec![first]);
        for _ in 1..input_count {
            let c = u16be(data, pos)?;
            pos += 2;
            if !in_present.contains(&c) {
                return Some(());
            }
            inputs.push(retained_in_class(in_cd, glyphs, c));
        }
        let lk = usize::from(u16be(data, pos)?);
        pos += 2;
        for _ in 0..lk {
            let c = u16be(data, pos)?;
            pos += 2;
            if !lk_present.contains(&c) {
                return Some(());
            }
        }
        let subst_count = usize::from(u16be(data, pos)?);
        pos += 2;
        let _ = (bt_cd, lk_cd);
        self.apply_records(pos, subst_count, &inputs, glyphs, depth);
        Some(())
    }

    fn close_chain_format3(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) -> Option<()> {
        let data = self.data;
        let mut pos = abs + 2;
        let bt = usize::from(u16be(data, pos)?);
        pos += 2;
        for _ in 0..bt {
            let off = usize::from(u16be(data, pos)?);
            pos += 2;
            let cov = read_coverage(data, abs + off)?;
            if !cov.iter().any(|g| glyphs.contains(&u32::from(*g))) {
                return None;
            }
        }
        let input_count = usize::from(u16be(data, pos)?);
        pos += 2;
        let mut inputs = Vec::with_capacity(input_count);
        for i in 0..input_count {
            let off = usize::from(u16be(data, pos)?);
            pos += 2;
            let cov = read_coverage(data, abs + off)?;
            let retained: Vec<u32> = cov
                .into_iter()
                .map(u32::from)
                .filter(|g| glyphs.contains(g) && (i != 0 || targets.is_none_or(|t| t.contains(g))))
                .collect();
            if retained.is_empty() {
                return None;
            }
            inputs.push(retained);
        }
        let lk = usize::from(u16be(data, pos)?);
        pos += 2;
        for _ in 0..lk {
            let off = usize::from(u16be(data, pos)?);
            pos += 2;
            let cov = read_coverage(data, abs + off)?;
            if !cov.iter().any(|g| glyphs.contains(&u32::from(*g))) {
                return None;
            }
        }
        let subst_count = usize::from(u16be(data, pos)?);
        pos += 2;
        self.apply_records(pos, subst_count, &inputs, glyphs, depth);
        Some(())
    }

    fn apply_records(
        &self,
        rec_base: usize,
        subst_count: usize,
        inputs: &[Vec<u32>],
        glyphs: &mut BTreeSet<u32>,
        depth: u8,
    ) {
        let data = self.data;
        for i in 0..subst_count {
            let Some(seq) = u16be(data, rec_base + i * 4).map(usize::from) else {
                return;
            };
            let Some(lookup_idx) = u16be(data, rec_base + i * 4 + 2) else {
                return;
            };
            let Some(seq_glyphs) = inputs.get(seq) else {
                continue;
            };
            let targets: BTreeSet<u32> = seq_glyphs
                .iter()
                .copied()
                .filter(|g| glyphs.contains(g))
                .collect();
            if targets.is_empty() {
                continue;
            }
            self.close_on(lookup_idx, Some(&targets), glyphs, depth + 1);
        }
    }

    fn close_reverse_chain(
        &self,
        abs: usize,
        targets: Option<&BTreeSet<u32>>,
        glyphs: &mut BTreeSet<u32>,
    ) {
        let data = self.data;
        let Some(fmt) = u16be(data, abs) else {
            return;
        };
        if fmt != 1 {
            return;
        }
        let Some(cov_off) = u16be(data, abs + 2).map(usize::from) else {
            return;
        };
        let Some(cov) = read_coverage(data, abs + cov_off) else {
            return;
        };
        let mut pos = abs + 4;
        let Some(bt) = u16be(data, pos).map(usize::from) else {
            return;
        };
        pos += 2;
        for _ in 0..bt {
            let Some(off) = u16be(data, pos).map(usize::from) else {
                return;
            };
            pos += 2;
            let Some(c) = read_coverage(data, abs + off) else {
                return;
            };
            if !c.iter().any(|g| glyphs.contains(&u32::from(*g))) {
                return;
            }
        }
        let Some(lk) = u16be(data, pos).map(usize::from) else {
            return;
        };
        pos += 2;
        for _ in 0..lk {
            let Some(off) = u16be(data, pos).map(usize::from) else {
                return;
            };
            pos += 2;
            let Some(c) = read_coverage(data, abs + off) else {
                return;
            };
            if !c.iter().any(|g| glyphs.contains(&u32::from(*g))) {
                return;
            }
        }
        let Some(glyph_count) = u16be(data, pos).map(usize::from) else {
            return;
        };
        pos += 2;
        let mut additions = Vec::new();
        for (i, g) in cov.into_iter().take(glyph_count).enumerate() {
            if accepted(u32::from(g), targets, glyphs) {
                if let Some(sub) = u16be(data, pos + i * 2) {
                    additions.push(u32::from(sub));
                }
            }
        }
        glyphs.extend(additions);
    }
}

/// Expand the glyph set with every glyph reachable through GSUB substitutions.
/// Closure follows the default shaping features (matching the standard shaping
/// feature set); stylistic-only features (`salt`, `ssXX`, `cvXX`, ...) do not
/// grow the glyph set.
pub(crate) fn gsub_closure(data: &[u8], glyphs: &mut BTreeSet<u32>) {
    let Some(reader) = GsubReader::parse(data) else {
        return;
    };
    let allowed = default_feature_lookups(data);
    let indices: Vec<u16> = match &allowed {
        Some(set) => set.iter().copied().collect(),
        None => (0..reader.lookups.len())
            .filter_map(|i| u16::try_from(i).ok())
            .collect(),
    };
    loop {
        let before = glyphs.len();
        for idx in &indices {
            reader.close_on(*idx, None, glyphs, 0);
        }
        if glyphs.len() == before {
            break;
        }
    }
}

fn default_features() -> &'static [&'static [u8]] {
    &[
        b"BUZZ", b"Buzz", b"HARF", b"Harf", b"abvf", b"abvm", b"abvs", b"akhn", b"blwf", b"blwm",
        b"blws", b"calt", b"ccmp", b"cfar", b"chws", b"cjct", b"clig", b"cswh", b"curs", b"dist",
        b"dnom", b"fin2", b"fin3", b"fina", b"frac", b"half", b"haln", b"halt", b"init", b"isol",
        b"jalt", b"kern", b"liga", b"ljmo", b"locl", b"ltra", b"ltrm", b"mark", b"med2", b"medi",
        b"mkmk", b"mset", b"nukt", b"numr", b"pref", b"pres", b"pstf", b"psts", b"rand", b"rclt",
        b"rkrf", b"rlig", b"rphf", b"rtla", b"rtlm", b"rvrn", b"stch", b"tjmo", b"valt", b"vatu",
        b"vchw", b"vert", b"vhal", b"vjmo", b"vkrn", b"vpal", b"vrt2",
    ]
}

fn default_feature_lookups(data: &[u8]) -> Option<BTreeSet<u16>> {
    if data.len() < 10 {
        return None;
    }
    let feature_off = usize::from(u16be(data, 6)?);
    let count = usize::from(u16be(data, feature_off)?);
    let mut lookups = BTreeSet::new();
    for i in 0..count {
        let rec = feature_off + 2 + i * 6;
        let tag = data.get(rec..rec + 4)?;
        if !default_features().contains(&tag) {
            continue;
        }
        let off = usize::from(u16be(data, rec + 4)?);
        let feat = feature_off.checked_add(off)?;
        let lcount = usize::from(u16be(data, feat + 2)?);
        for j in 0..lcount {
            if let Some(li) = u16be(data, feat + 4 + j * 2) {
                lookups.insert(li);
            }
        }
    }
    Some(lookups)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coverage1(glyphs: &[u16]) -> Vec<u8> {
        write_coverage(glyphs)
    }

    fn wrap_lookup(lookup_type: u16, sub: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        p16(&mut out, lookup_type);
        p16(&mut out, 0);
        p16(&mut out, 1);
        p16(&mut out, 8);
        out.extend_from_slice(sub);
        out
    }

    fn build_layout(tag: &[u8; 4], lookups: &[Vec<u8>]) -> Vec<u8> {
        let mut script = Vec::new();
        p16(&mut script, 1);
        script.extend_from_slice(b"DFLT");
        p16(&mut script, 8);
        p16(&mut script, 4);
        p16(&mut script, 0);
        p16(&mut script, 0);
        p16(&mut script, 0xFFFF);
        p16(&mut script, 1);
        p16(&mut script, 0);

        let mut feature = Vec::new();
        p16(&mut feature, 1);
        feature.extend_from_slice(tag);
        p16(&mut feature, 8);
        p16(&mut feature, 0);
        p16(&mut feature, 1);
        p16(&mut feature, 0);

        let mut lookup_list = Vec::new();
        p16(&mut lookup_list, lookups.len() as u16);
        let mut pos = 2 + lookups.len() * 2;
        let mut offs = Vec::new();
        for l in lookups {
            offs.push(pos as u16);
            pos += l.len();
        }
        for off in offs {
            p16(&mut lookup_list, off);
        }
        for l in lookups {
            lookup_list.extend_from_slice(l);
        }

        let mut out = Vec::new();
        p16(&mut out, 1);
        p16(&mut out, 0);
        let script_off = 10u16;
        let feature_off = script_off + script.len() as u16;
        let lookup_off = feature_off + feature.len() as u16;
        p16(&mut out, script_off);
        p16(&mut out, feature_off);
        p16(&mut out, lookup_off);
        out.extend_from_slice(&script);
        out.extend_from_slice(&feature);
        out.extend_from_slice(&lookup_list);
        out
    }

    fn single_subst(glyphs: &[u16], subs: &[u16]) -> Vec<u8> {
        let cov_off = 6 + subs.len() * 2;
        let mut sub = Vec::new();
        p16(&mut sub, 2);
        p16(&mut sub, cov_off as u16);
        p16(&mut sub, subs.len() as u16);
        for s in subs {
            p16(&mut sub, *s);
        }
        sub.extend(coverage1(glyphs));
        sub
    }

    #[test]
    fn coverage_and_classdef_roundtrip() {
        let cov = write_coverage(&[3, 7, 9]);
        assert_eq!(read_coverage(&cov, 0), Some(vec![3, 7, 9]));

        let mut range_cov = Vec::new();
        p16(&mut range_cov, 2);
        p16(&mut range_cov, 1);
        p16(&mut range_cov, 5);
        p16(&mut range_cov, 7);
        p16(&mut range_cov, 0);
        assert_eq!(read_coverage(&range_cov, 0), Some(vec![5, 6, 7]));

        let map: BTreeMap<u16, u16> = [(1, 2), (2, 2), (5, 3)].into_iter().collect();
        let bytes = write_class_def(&map);
        assert_eq!(read_class_def(&bytes, 0).map(|cd| cd.to_map()), Some(map));

        let mut fmt1 = Vec::new();
        p16(&mut fmt1, 1);
        p16(&mut fmt1, 10);
        p16(&mut fmt1, 3);
        p16(&mut fmt1, 1);
        p16(&mut fmt1, 0);
        p16(&mut fmt1, 2);
        let got = read_class_def(&fmt1, 0).unwrap();
        assert_eq!(got.get(10), 1);
        assert_eq!(got.get(11), 0);
        assert_eq!(got.get(12), 2);
    }

    #[test]
    fn subsets_single_subst_and_remaps_glyphs() {
        let gsub = build_layout(
            b"liga",
            &[wrap_lookup(1, &single_subst(&[1, 2, 3], &[4, 5, 6]))],
        );
        let mapping = Mapping {
            old_ids: vec![0, 1, 4],
        };
        let out = subset_gsub(&gsub, &mapping).expect("subset");
        let lo = usize::from(u16be(&out, 8).unwrap());
        assert_eq!(u16be(&out, lo), Some(1));
        let lk = lo + usize::from(u16be(&out, lo + 2).unwrap());
        assert_eq!(u16be(&out, lk), Some(1));
        assert_eq!(u16be(&out, lk + 4), Some(1));
        let sub = lk + usize::from(u16be(&out, lk + 6).unwrap());
        assert_eq!(u16be(&out, sub), Some(2));
        assert_eq!(u16be(&out, sub + 4), Some(1));
        assert_eq!(u16be(&out, sub + 6), Some(2));
        let cov_off = usize::from(u16be(&out, sub + 2).unwrap());
        assert_eq!(read_coverage(&out, sub + cov_off), Some(vec![1]));
        assert!(out.windows(4).any(|w| w == b"liga"));
    }

    #[test]
    fn prunes_non_default_features() {
        let gsub = build_layout(b"salt", &[wrap_lookup(1, &single_subst(&[1], &[4]))]);
        let mapping = Mapping {
            old_ids: vec![0, 1, 4],
        };
        let out = subset_gsub(&gsub, &mapping).expect("subset");
        assert_eq!(out.len(), 16);
        assert_eq!(u16be(&out, 10), Some(0));
        assert_eq!(u16be(&out, 12), Some(0));
        assert_eq!(u16be(&out, 14), Some(0));
    }

    #[test]
    fn ligature_closure_adds_only_reachable_glyphs() {
        let f = 5u16;
        let t = 10u16;
        let ff = 20u16;
        let ft = 21u16;
        let mut sub = Vec::new();
        p16(&mut sub, 1);
        p16(&mut sub, 8);
        p16(&mut sub, 1);
        p16(&mut sub, 14);
        sub.extend(coverage1(&[f]));
        p16(&mut sub, 2);
        p16(&mut sub, 6);
        p16(&mut sub, 12);
        p16(&mut sub, ff);
        p16(&mut sub, 2);
        p16(&mut sub, f);
        p16(&mut sub, ft);
        p16(&mut sub, 2);
        p16(&mut sub, t);
        let gsub = build_layout(b"liga", &[wrap_lookup(4, &sub)]);

        let mut glyphs: BTreeSet<u32> = [0u32, u32::from(f)].into_iter().collect();
        gsub_closure(&gsub, &mut glyphs);
        assert!(glyphs.contains(&u32::from(ff)));
        assert!(!glyphs.contains(&u32::from(ft)));

        let mut glyphs: BTreeSet<u32> = [0u32, u32::from(f), u32::from(t)].into_iter().collect();
        gsub_closure(&gsub, &mut glyphs);
        assert!(glyphs.contains(&u32::from(ff)));
        assert!(glyphs.contains(&u32::from(ft)));
    }

    fn context_fmt3_subtable() -> Vec<u8> {
        let mut sub = Vec::new();
        p16(&mut sub, 3);
        p16(&mut sub, 1);
        p16(&mut sub, 12);
        p16(&mut sub, 1);
        p16(&mut sub, 0);
        p16(&mut sub, 1);
        sub.extend(coverage1(&[5]));
        sub
    }

    #[test]
    fn context_records_remap_and_drop_with_nested_lookup() {
        let gsub = build_layout(
            b"ccmp",
            &[
                wrap_lookup(5, &context_fmt3_subtable()),
                wrap_lookup(1, &single_subst(&[5], &[9])),
            ],
        );
        let kept = Mapping {
            old_ids: vec![0, 5, 9],
        };
        let out = subset_gsub(&gsub, &kept).expect("subset");
        let lo = usize::from(u16be(&out, 8).unwrap());
        assert_eq!(u16be(&out, lo), Some(2));
        let lk0 = lo + usize::from(u16be(&out, lo + 2).unwrap());
        assert_eq!(u16be(&out, lk0), Some(5));
        let sub = lk0 + usize::from(u16be(&out, lk0 + 6).unwrap());
        assert_eq!(u16be(&out, sub), Some(3));
        // header: fmt, glyphCount, covOff, substCount, seq=0, lookup=1
        assert_eq!(u16be(&out, sub + 6), Some(1));
        assert_eq!(u16be(&out, sub + 8), Some(0));
        assert_eq!(u16be(&out, sub + 10), Some(1));
        let cov_off = usize::from(u16be(&out, sub + 4).unwrap());
        assert_eq!(read_coverage(&out, sub + cov_off), Some(vec![1]));

        let dropped = Mapping {
            old_ids: vec![0, 5],
        };
        let out = subset_gsub(&gsub, &dropped).expect("subset");
        assert_eq!(out.len(), 16);
    }

    #[test]
    fn single_pos_drops_variation_index_device_offsets() {
        let varidx = [0x00, 0x00, 0x00, 0x03, 0x80, 0x00];
        let mut sub = Vec::new();
        p16(&mut sub, 1);
        p16(&mut sub, 10);
        p16(&mut sub, 0x44);
        p16(&mut sub, 10);
        p16(&mut sub, 16);
        sub.extend(coverage1(&[1]));
        sub.extend_from_slice(&varidx);
        let gpos = build_layout(b"kern", &[wrap_lookup(1, &sub)]);
        let mapping = Mapping {
            old_ids: vec![0, 1],
        };
        let out = subset_gpos(&gpos, &mapping).expect("subset");
        let lo = usize::from(u16be(&out, 8).unwrap());
        let lk = lo + usize::from(u16be(&out, lo + 2).unwrap());
        let s = lk + usize::from(u16be(&out, lk + 6).unwrap());
        assert_eq!(u16be(&out, s), Some(1));
        assert_eq!(u16be(&out, s + 4), Some(0x44));
        assert_eq!(u16be(&out, s + 6), Some(10));
        assert_eq!(u16be(&out, s + 8), Some(0));
        // header 6 + value record 4 + coverage 6, no device table kept.
        assert_eq!(out.len() - s, 16);
    }

    #[test]
    fn gdef_drops_item_var_store_when_no_variations() {
        let map: BTreeMap<u16, u16> = [(1, 1), (2, 2)].into_iter().collect();
        let class_bytes = write_class_def(&map);
        let mut gdef = Vec::new();
        let class_pos = 18usize;
        let item_pos = class_pos + class_bytes.len();
        let item = [0x00u8, 0x01, 0x00, 0x00, 0x00, 0x08, 0x00, 0x02];
        p32(&mut gdef, 0x0001_0003);
        p16(&mut gdef, class_pos as u16);
        p16(&mut gdef, 0);
        p16(&mut gdef, 0);
        p16(&mut gdef, 0);
        p16(&mut gdef, 0);
        p32(&mut gdef, item_pos as u32);
        gdef.extend_from_slice(&class_bytes);
        gdef.extend_from_slice(&item);
        let mapping = Mapping {
            old_ids: vec![0, 1, 5],
        };
        let out = subset_gdef(&gdef, &mapping).expect("subset");
        assert_eq!(u32be(&out, 0), Some(0x0001_0000));
        let class_out = usize::from(u16be(&out, 4).unwrap());
        let got = read_class_def(&out, class_out).unwrap();
        assert_eq!(got.get(1), 1);
        assert_eq!(got.get(5), 0);
        assert_eq!(out.len(), 22);
        assert!(!out.windows(8).any(|w| w == item));
    }

    #[test]
    fn gdef_preserves_attach_list_and_lig_caret_list() {
        let mut attach = Vec::new();
        p16(&mut attach, 6);
        p16(&mut attach, 1);
        p16(&mut attach, 12);
        attach.extend(coverage1(&[1]));
        p16(&mut attach, 2);
        p16(&mut attach, 3);
        p16(&mut attach, 7);

        let mut lig = Vec::new();
        p16(&mut lig, 6);
        p16(&mut lig, 1);
        p16(&mut lig, 12);
        lig.extend(coverage1(&[1]));
        p16(&mut lig, 1);
        p16(&mut lig, 4);
        p16(&mut lig, 1);
        p16(&mut lig, 500);

        let mut gdef = Vec::new();
        p32(&mut gdef, 0x0001_0000);
        p16(&mut gdef, 0);
        p16(&mut gdef, 12);
        p16(&mut gdef, 12 + attach.len() as u16);
        p16(&mut gdef, 0);
        gdef.extend(&attach);
        gdef.extend(&lig);
        let mapping = Mapping {
            old_ids: vec![0, 1],
        };
        let out = subset_gdef(&gdef, &mapping).expect("subset");
        assert_eq!(u16be(&out, 6), Some(12));
        assert_eq!(u16be(&out, 8), Some(12 + attach.len() as u16));
        assert_eq!(&out[12..12 + attach.len()], &attach[..]);
        assert_eq!(&out[12 + attach.len()..], &lig[..]);
    }

    #[test]
    fn feature_variations_are_kept_and_remapped() {
        let base = build_layout(
            b"ccmp",
            &[wrap_lookup(1, &single_subst(&[1, 2, 3], &[4, 5, 6]))],
        );
        let script_off = usize::from(u16be(&base, 4).unwrap());
        let feature_off = usize::from(u16be(&base, 6).unwrap());
        let lookup_off = usize::from(u16be(&base, 8).unwrap());
        let body = base[10..].to_vec();
        let fv_off = 14 + body.len();
        let cond = {
            let mut c = Vec::new();
            p16(&mut c, 1);
            p32(&mut c, 6);
            p16(&mut c, 1); // format 1
            p16(&mut c, 0); // axis index
            p16(&mut c, 0xC000);
            p16(&mut c, 0x4000);
            c
        };
        let fts = {
            let mut f = Vec::new();
            p16(&mut f, 1);
            p16(&mut f, 0);
            p16(&mut f, 1);
            p16(&mut f, 0);
            p32(&mut f, 12);
            p16(&mut f, 0);
            p16(&mut f, 1);
            p16(&mut f, 0);
            f
        };
        let cond_off = 16u32;
        let fts_off = cond_off + cond.len() as u32;
        let mut fv = Vec::new();
        p16(&mut fv, 1);
        p16(&mut fv, 0);
        p32(&mut fv, 1);
        p32(&mut fv, cond_off);
        p32(&mut fv, fts_off);
        fv.extend_from_slice(&cond);
        fv.extend_from_slice(&fts);
        let mut gsub = Vec::new();
        p16(&mut gsub, 1);
        p16(&mut gsub, 1);
        p16(&mut gsub, (script_off + 4) as u16);
        p16(&mut gsub, (feature_off + 4) as u16);
        p16(&mut gsub, (lookup_off + 4) as u16);
        p32(&mut gsub, fv_off as u32);
        gsub.extend_from_slice(&body);
        gsub.extend_from_slice(&fv);

        let mapping = Mapping {
            old_ids: vec![0, 1, 4],
        };
        let out = subset_gsub(&gsub, &mapping).expect("subset");
        assert_eq!(u16be(&out, 2), Some(1));
        let off = u32be(&out, 10).unwrap() as usize;
        assert_ne!(off, 0);
        assert_eq!(u32be(&out, off + 4), Some(1));
        let cond_out = u32be(&out, off + 8).unwrap() as usize;
        assert_ne!(cond_out, 0);
        let cond_abs = off + cond_out;
        assert_eq!(u16be(&out, cond_abs), Some(1));
        let fts_out = u32be(&out, off + 12).unwrap() as usize;
        let fts_abs = off + fts_out;
        assert_eq!(u16be(&out, fts_abs + 4), Some(1));
        assert_eq!(u16be(&out, fts_abs + 6), Some(0)); // remapped feature index
        let alt = fts_abs + u32be(&out, fts_abs + 8).unwrap() as usize;
        assert_eq!(u16be(&out, alt), Some(0));
        assert_eq!(u16be(&out, alt + 2), Some(1));
        assert_eq!(u16be(&out, alt + 4), Some(0)); // remapped lookup index

        let dropped = Mapping {
            old_ids: vec![0, 1],
        };
        let out = subset_gsub(&gsub, &dropped).expect("subset");
        assert_eq!(u16be(&out, 2), Some(1));
        assert_eq!(u32be(&out, 10), Some(0));
    }

    #[test]
    fn post_v3_and_name_pruning() {
        let mut post = Vec::new();
        p32(&mut post, 0x0002_0000);
        for b in 1u8..=28 {
            post.push(b);
        }
        post.extend_from_slice(b"glyphnames");
        let p3 = subset_post_v3(&post);
        assert_eq!(p3.len(), 32);
        assert_eq!(u32be(&p3, 0), Some(0x0003_0000));
        assert_eq!(&p3[4..], &post[4..32]);

        let mut name = Vec::new();
        p16(&mut name, 0);
        p16(&mut name, 2);
        p16(&mut name, 30);
        // nameID 1 -> "Test"
        p16(&mut name, 3);
        p16(&mut name, 1);
        p16(&mut name, 0x0409);
        p16(&mut name, 1);
        p16(&mut name, 4);
        p16(&mut name, 0);
        // nameID 16 -> "Typo"
        p16(&mut name, 3);
        p16(&mut name, 1);
        p16(&mut name, 0x0409);
        p16(&mut name, 16);
        p16(&mut name, 4);
        p16(&mut name, 4);
        name.extend_from_slice(b"TestTypo");
        let out = subset_name(&name);
        assert_eq!(u16be(&out, 0), Some(0));
        assert_eq!(u16be(&out, 2), Some(1));
        assert_eq!(u16be(&out, 4), Some(18));
        assert_eq!(u16be(&out, 12), Some(1));
        assert_eq!(u16be(&out, 14), Some(4));
        assert_eq!(u16be(&out, 16), Some(0));
        assert_eq!(&out[18..], b"Test");

        // Variation-referenced name IDs stay (fontisan#534).
        let out = subset_name_with_ids(&name, &[16]);
        assert_eq!(u16be(&out, 2), Some(2));
        assert_eq!(u16be(&out, 4), Some(30));
        assert_eq!(u16be(&out, 12), Some(1));
        assert_eq!(u16be(&out, 24), Some(16));
        assert_eq!(u16be(&out, 26), Some(4));
        assert_eq!(u16be(&out, 28), Some(4));
        assert_eq!(&out[30..], b"TestTypo");
    }
}
