//! Table readers shared by the GSUB and GPOS shaping paths: big-endian field
//! access, Coverage / ClassDef lookup, GDEF glyph properties, lookup headers,
//! and script / language / feature resolution (including FeatureVariations).

use super::super::gdef::{ClassDef, Coverage};
use super::super::layout::Tag;
use super::varstore::VarStore;
use super::{ShapeOptions, ShapeTableInfo, TableKind};

#[inline]
pub(super) fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

#[inline]
pub(super) fn i16_at(d: &[u8], o: usize) -> Option<i16> {
    u16_at(d, o).map(|v| v as i16)
}

#[inline]
pub(super) fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// The coverage index of `glyph` in a Coverage table (format 1 or 2), or
/// `None` when it is not covered or the table is malformed.
#[inline]
pub(super) fn coverage_index(cov: &[u8], glyph: u16) -> Option<usize> {
    match u16_at(cov, 0)? {
        1 => {
            let count = usize::from(u16_at(cov, 2)?);
            let run = cov.get(4..4 + count.checked_mul(2)?)?;
            // The specification requires sorted glyph IDs; binary search on a
            // malformed unsorted table may miss, never panic.
            let mut lo = 0usize;
            let mut hi = count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let g = u16::from_be_bytes([run[mid * 2], run[mid * 2 + 1]]);
                match g.cmp(&glyph) {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => return Some(mid),
                }
            }
            None
        }
        2 => {
            let count = usize::from(u16_at(cov, 2)?);
            let run = cov.get(4..4 + count.checked_mul(6)?)?;
            let mut lo = 0usize;
            let mut hi = count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let at = mid * 6;
                let start = u16::from_be_bytes([run[at], run[at + 1]]);
                let end = u16::from_be_bytes([run[at + 2], run[at + 3]]);
                if glyph < start {
                    hi = mid;
                } else if glyph > end {
                    lo = mid + 1;
                } else {
                    let base = usize::from(u16::from_be_bytes([run[at + 4], run[at + 5]]));
                    return Some(base + usize::from(glyph - start));
                }
            }
            None
        }
        _ => None,
    }
}

/// A coverage slice at `offset` relative to `base`, if the offset is non-zero
/// and in range.
#[inline]
pub(super) fn coverage_slice(base: &[u8], offset: u16) -> Option<&[u8]> {
    if offset == 0 {
        return None;
    }
    base.get(usize::from(offset)..)
}

/// Parse a ClassDef at `offset` relative to `base`. `Ok(None)` means the offset
/// is zero (all glyphs in class 0); `Err(())` means the table is malformed.
#[inline]
pub(super) fn class_def_at(base: &[u8], offset: u16) -> Result<Option<ClassDef>, ()> {
    if offset == 0 {
        return Ok(None);
    }
    let data = base.get(usize::from(offset)..).ok_or(())?;
    ClassDef::parse(data).map(Some).map_err(|_| ())
}

/// `ClassDef#class_of` with a binary search on format 2 ranges.
#[inline]
pub(super) fn class_of(class_def: Option<&ClassDef>, glyph: u16) -> u16 {
    let Some(cd) = class_def else {
        return 0;
    };
    match cd {
        ClassDef::Format1 {
            start_glyph_id,
            classes,
        } => glyph
            .checked_sub(*start_glyph_id)
            .and_then(|i| classes.get(usize::from(i)).copied())
            .unwrap_or(0),
        ClassDef::Format2 { ranges } => {
            let mut lo = 0usize;
            let mut hi = ranges.len();
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let (first, _, _) = ranges[mid];
                if glyph < first {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            if lo == 0 {
                return 0;
            }
            let (_, last, class) = ranges[lo - 1];
            if glyph <= last { class } else { 0 }
        }
    }
}

/// GDEF glyph properties and the ItemVariationStore offset, read tolerantly.
#[derive(Default)]
pub(super) struct GdefInfo {
    pub(super) glyph_class: Option<ClassDef>,
    pub(super) mark_attach_class: Option<ClassDef>,
    pub(super) mark_sets: Vec<Coverage>,
    pub(super) var_store_offset: Option<usize>,
}

impl GdefInfo {
    pub(super) fn parse(data: Option<&[u8]>) -> Self {
        let mut info = Self::default();
        let Some(data) = data else {
            return info;
        };
        let Some(major) = u16_at(data, 0) else {
            return info;
        };
        let Some(minor) = u16_at(data, 2) else {
            return info;
        };
        if major != 1 {
            return info;
        }
        let glyph_class_off = u16_at(data, 4).unwrap_or(0);
        let mark_attach_off = u16_at(data, 10).unwrap_or(0);
        let mark_sets_off = if minor >= 2 {
            u16_at(data, 12).unwrap_or(0)
        } else {
            0
        };
        let var_store_off = if minor >= 3 {
            u32_at(data, 14).unwrap_or(0)
        } else {
            0
        };
        if glyph_class_off != 0 {
            info.glyph_class = class_def_at(data, glyph_class_off).ok().flatten();
        }
        if mark_attach_off != 0 {
            info.mark_attach_class = class_def_at(data, mark_attach_off).ok().flatten();
        }
        if mark_sets_off != 0 {
            info.mark_sets = parse_mark_glyph_sets(data, usize::from(mark_sets_off));
        }
        if var_store_off != 0 {
            info.var_store_offset = Some(var_store_off as usize);
        }
        info
    }

    pub(super) fn has_glyph_classes(&self) -> bool {
        self.glyph_class.is_some()
    }

    /// Internal glyph class: 0 unclassified (including GDEF class 4 component),
    /// 1 base, 2 ligature, 3 mark.
    pub(super) fn glyph_class(&self, glyph: u16) -> u8 {
        match class_of(self.glyph_class.as_ref(), glyph) {
            1 => 1,
            2 => 2,
            3 => 3,
            _ => 0,
        }
    }

    pub(super) fn mark_attach_class(&self, glyph: u16) -> u8 {
        let class = class_of(self.mark_attach_class.as_ref(), glyph);
        class.min(255) as u8
    }

    pub(super) fn in_mark_set(&self, index: usize, glyph: u16) -> bool {
        self.mark_sets
            .get(index)
            .is_some_and(|coverage| coverage.contains(glyph))
    }

    pub(super) fn var_store<'a>(&self, gdef: Option<&'a [u8]>) -> Option<VarStore<'a>> {
        let offset = self.var_store_offset?;
        VarStore::parse(gdef?, offset)
    }
}

/// MarkGlyphSetsDef format 1: count, Offset32 coverage offsets.
fn parse_mark_glyph_sets(gdef: &[u8], offset: usize) -> Vec<Coverage> {
    let Some(table) = gdef.get(offset..) else {
        return vec![];
    };
    if u16_at(table, 0) != Some(1) {
        return vec![];
    }
    let Some(count) = u16_at(table, 2).map(usize::from) else {
        return vec![];
    };
    let Some(run) = table.get(4..4 + count.saturating_mul(4)) else {
        return vec![];
    };
    run.chunks_exact(4)
        .map(|b| {
            let off = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
            table
                .get(off..)
                .and_then(|c| Coverage::parse(c).ok())
                .unwrap_or_default()
        })
        .collect()
}

/// Sanitized lookup flags plus the mark filtering set index.
#[derive(Clone, Copy, Default)]
pub(super) struct LookupProps {
    pub(super) flag: u16,
    mark_filtering_set: u16,
    use_mark_filtering_set: bool,
}

impl LookupProps {
    pub(super) fn new(flag: u16, mark_filtering_set: Option<u16>, gdef: &GdefInfo) -> Self {
        let set = mark_filtering_set.unwrap_or(0);
        let use_set = flag & 0x0010 != 0 && usize::from(set) < gdef.mark_sets.len();
        Self {
            flag,
            mark_filtering_set: set,
            use_mark_filtering_set: use_set,
        }
    }

    /// Flags with `IgnoreMarks` forced on (what mark-to-base/ligature use for
    /// their backwards base search).
    pub(super) fn ignore_marks_only() -> Self {
        Self {
            flag: 0x0008,
            mark_filtering_set: 0,
            use_mark_filtering_set: false,
        }
    }

    /// The lookup flags with the Ignore* bits cleared (mark-to-mark search).
    pub(super) fn without_ignore_flags(self) -> Self {
        Self {
            flag: self.flag & !0x000E,
            ..self
        }
    }

    pub(super) fn right_to_left(&self) -> bool {
        self.flag & 0x0001 != 0
    }

    /// Whether the lookup flags can skip any glyph at all (ignore base /
    /// ligature / mark, mark filtering set or mark attachment type). A lookup
    /// with none of those bits set skips nothing, so the per-glyph skip check
    /// is unnecessary.
    #[inline]
    pub(super) fn skips_glyphs(&self) -> bool {
        self.flag & 0xFF1E != 0
    }

    fn mark_attach_type(&self) -> u8 {
        (self.flag >> 8) as u8
    }
}

/// Whether a glyph with the given internal class is skipped when matching
/// under `props` (HarfBuzz `check_glyph_property` / `match_properties_mark`).
#[inline]
pub(super) fn glyph_skipped(gdef: &GdefInfo, glyph: u16, class: u8, props: LookupProps) -> bool {
    let ignore = props.flag & 0x000E;
    let class_bit = match class {
        1 => 0x0002,
        2 => 0x0004,
        3 => 0x0008,
        _ => 0,
    };
    if class_bit & ignore != 0 {
        return true;
    }
    if class == 3 {
        if props.use_mark_filtering_set {
            return !gdef.in_mark_set(usize::from(props.mark_filtering_set), glyph);
        }
        let attach = props.mark_attach_type();
        if attach != 0 {
            return gdef.mark_attach_class(glyph) != attach;
        }
    }
    false
}

/// The GSUB/GPOS header fields the shaper reads, plus the full table bytes.
#[derive(Clone, Copy)]
pub(super) struct LayoutTableInfo<'a> {
    pub(super) data: &'a [u8],
    pub(super) minor_version: u16,
    pub(super) script_list_offset: u16,
    pub(super) feature_list_offset: u16,
    pub(super) lookup_list_offset: u16,
    pub(super) feature_variations_offset: u32,
}

impl<'a> LayoutTableInfo<'a> {
    pub(super) fn parse(data: &'a [u8]) -> Option<Self> {
        if data.len() < 10 {
            return None;
        }
        let major = u16_at(data, 0)?;
        if major != 1 {
            return None;
        }
        let minor_version = u16_at(data, 2)?;
        let script_list_offset = u16_at(data, 4)?;
        let feature_list_offset = u16_at(data, 6)?;
        let lookup_list_offset = u16_at(data, 8)?;
        let feature_variations_offset = if minor_version >= 1 {
            u32_at(data, 10).unwrap_or(0)
        } else {
            0
        };
        Some(Self {
            data,
            minor_version,
            script_list_offset,
            feature_list_offset,
            lookup_list_offset,
            feature_variations_offset,
        })
    }

    pub(super) fn script_list(&self) -> Option<&'a [u8]> {
        if self.script_list_offset == 0 {
            return None;
        }
        self.data.get(usize::from(self.script_list_offset)..)
    }

    pub(super) fn feature_list(&self) -> Option<&'a [u8]> {
        if self.feature_list_offset == 0 {
            return None;
        }
        self.data.get(usize::from(self.feature_list_offset)..)
    }

    pub(super) fn lookup_list(&self) -> Option<(&'a [u8], u16)> {
        if self.lookup_list_offset == 0 {
            return None;
        }
        let list = self.data.get(usize::from(self.lookup_list_offset)..)?;
        let count = u16_at(list, 0)?;
        // The offset array must fit; a hostile count yields `None`.
        list.get(2..2 + usize::from(count).checked_mul(2)?)?;
        Some((list, count))
    }
}

/// A parsed lookup header borrowing the layout table bytes.
pub(super) struct LookupInfo<'a> {
    /// The lookup table starting at its own first byte.
    pub(super) data: &'a [u8],
    pub(super) lookup_type: u16,
    pub(super) flag: u16,
    pub(super) mark_filtering_set: Option<u16>,
    /// The raw subtable offset array (`subtable_count * 2` bytes).
    pub(super) subtables: &'a [u8],
}

/// Parse lookup `index` from the LookupList at `lookup_list_offset`.
pub(super) fn parse_lookup(
    layout: &[u8],
    lookup_list_offset: u16,
    index: u16,
) -> Option<LookupInfo<'_>> {
    if lookup_list_offset == 0 {
        return None;
    }
    let list = layout.get(usize::from(lookup_list_offset)..)?;
    let count = u16_at(list, 0)?;
    if index >= count {
        return None;
    }
    let at = 2 + usize::from(index) * 2;
    let offset = usize::from(u16_at(list, at)?);
    let lookup = list.get(offset..)?;
    let lookup_type = u16_at(lookup, 0)?;
    let flag = u16_at(lookup, 2)?;
    let subtable_count = usize::from(u16_at(lookup, 4)?);
    let subtables = lookup.get(6..6 + subtable_count.checked_mul(2)?)?;
    let mark_filtering_set = if flag & 0x0010 != 0 {
        u16_at(lookup, 6 + subtable_count * 2)
    } else {
        None
    };
    Some(LookupInfo {
        data: lookup,
        lookup_type,
        flag,
        mark_filtering_set,
        subtables,
    })
}

/// A value to match against a glyph in a context rule.
#[derive(Clone, Copy)]
pub(super) enum Matcher<'a> {
    Glyph(u16),
    Class(Option<&'a ClassDef>, u16),
    Coverage(&'a [u8]),
}

/// Lookup-list bytes and offsets for the feature tables.
pub(super) struct FeatureRecord {
    pub(super) tag: Tag,
    pub(super) offset: u16,
}

pub(super) fn feature_record(
    feature_list: &[u8],
    count: usize,
    index: u16,
) -> Option<FeatureRecord> {
    let index = usize::from(index);
    if index >= count {
        return None;
    }
    let at = 2 + index * 6;
    let r = feature_list.get(at..at + 6)?;
    Some(FeatureRecord {
        tag: [r[0], r[1], r[2], r[3]],
        offset: u16::from_be_bytes([r[4], r[5]]),
    })
}

/// Append a Feature table's lookup indices (`featureParamsOffset` skipped),
/// keeping only indices inside the LookupList.
pub(super) fn append_feature_lookups(feature: &[u8], lookup_count: u16, out: &mut Vec<u16>) {
    let Some(count) = u16_at(feature, 2).map(usize::from) else {
        return;
    };
    let Some(run) = feature.get(4..4 + count.checked_mul(2).unwrap_or(0)) else {
        return;
    };
    for r in run.chunks_exact(2) {
        let lookup = u16::from_be_bytes([r[0], r[1]]);
        if lookup < lookup_count {
            out.push(lookup);
        }
    }
}

/// Resolve one feature index through FeatureVariations: the first matching
/// variation record selects its FeatureTableSubstitution entry for
/// `feature_index`, when present. Returns the substituted Feature table.
pub(super) fn varied_feature_lookups<'a>(
    layout: &LayoutTableInfo<'a>,
    feature_index: u16,
    coords: &[i32],
) -> Option<&'a [u8]> {
    if layout.minor_version < 1 || layout.feature_variations_offset == 0 {
        return None;
    }
    let fv = layout
        .data
        .get(layout.feature_variations_offset as usize..)?;
    if u16_at(fv, 0) != Some(1) {
        return None;
    }
    let record_count = u32_at(fv, 4)? as usize;
    let records = fv.get(8..8 + record_count.checked_mul(8)?)?;
    for rec in records.chunks_exact(8) {
        let cond_off = u32::from_be_bytes([rec[0], rec[1], rec[2], rec[3]]) as usize;
        let subst_off = u32::from_be_bytes([rec[4], rec[5], rec[6], rec[7]]) as usize;
        if !conditions_match(fv, cond_off, coords) {
            continue;
        }
        return feature_substitution(fv, subst_off, feature_index);
    }
    None
}

fn conditions_match(fv: &[u8], offset: usize, coords: &[i32]) -> bool {
    if offset == 0 {
        // A NULL ConditionSet has no conditions and always matches.
        return true;
    }
    let Some(set) = fv.get(offset..) else {
        return false;
    };
    let Some(count) = u16_at(set, 0).map(usize::from) else {
        return false;
    };
    let Some(run) = set.get(2..2 + count.saturating_mul(4)) else {
        return false;
    };
    for chunk in run.chunks_exact(4) {
        let off = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize;
        let Some(cond) = set.get(off..) else {
            return false;
        };
        if u16_at(cond, 0) != Some(1) {
            // Condition format 2 (variable conditions) needs an instancer and
            // is outside this shaper's scope: treat the record as unmatched.
            return false;
        }
        let Some(axis) = u16_at(cond, 2).map(usize::from) else {
            return false;
        };
        let (Some(min), Some(max)) = (
            i16_at(cond, 4).map(i32::from),
            i16_at(cond, 6).map(i32::from),
        ) else {
            return false;
        };
        let coord = coords.get(axis).copied().unwrap_or(0);
        if coord < min || coord > max {
            return false;
        }
    }
    true
}

fn feature_substitution(fv: &[u8], offset: usize, feature_index: u16) -> Option<&[u8]> {
    if offset == 0 {
        return None;
    }
    let subst = fv.get(offset..)?;
    if u32_at(subst, 0)? != 0x0001_0000 {
        return None;
    }
    let count = usize::from(u16_at(subst, 4)?);
    let run = subst.get(6..6 + count.checked_mul(6)?)?;
    for rec in run.chunks_exact(6) {
        let index = u16::from_be_bytes([rec[0], rec[1]]);
        if index != feature_index {
            continue;
        }
        let off = u32::from_be_bytes([rec[2], rec[3], rec[4], rec[5]]) as usize;
        return subst.get(off..);
    }
    None
}

const DEFAULT_LTR: [Tag; 15] = [
    *b"rvrn", *b"ltra", *b"ltrm", *b"ccmp", *b"locl", *b"rlig", *b"calt", *b"clig", *b"curs",
    *b"dist", *b"kern", *b"liga", *b"rclt", *b"mark", *b"mkmk",
];

fn default_enabled(tag: &Tag, _kind: TableKind) -> bool {
    // `rvrn` is enabled in both tables by HarfBuzz; without lookup data the
    // tag simply resolves to nothing.
    DEFAULT_LTR.iter().any(|t| t == tag)
}

/// The default feature tags, in the order resolved (exposed for tests/docs).
pub const DEFAULT_FEATURES: &[Tag] = &DEFAULT_LTR;

/// Resolve script, language, features and lookup order for one layout table.
pub(super) fn resolve_layout(
    data: Option<&[u8]>,
    options: &ShapeOptions,
    coords: &[i32],
    kind: TableKind,
) -> ShapeTableInfo {
    let mut info = ShapeTableInfo::default();
    let Some(data) = data else {
        return info;
    };
    let Some(layout) = LayoutTableInfo::parse(data) else {
        return info;
    };
    let Some(script_list) = layout.script_list() else {
        return info;
    };
    let Some((script_tag, script_offset)) = select_script(script_list, options.script) else {
        return info;
    };
    info.script = Some(script_tag);
    let Some(script) = script_list.get(usize::from(script_offset)..) else {
        return info;
    };
    let default_lang_off = u16_at(script, 0).unwrap_or(0);
    let lang_count = usize::from(u16_at(script, 2).unwrap_or(0));
    let mut lang_off = if default_lang_off != 0 {
        Some(default_lang_off)
    } else {
        None
    };
    let mut chosen_language = None;
    if let Some(want) = options.language {
        if let Some(run) = script.get(4..4 + lang_count.checked_mul(6).unwrap_or(0)) {
            for rec in run.chunks_exact(6) {
                let tag = [rec[0], rec[1], rec[2], rec[3]];
                if tag == want {
                    lang_off = Some(u16::from_be_bytes([rec[4], rec[5]]));
                    chosen_language = Some(want);
                    break;
                }
            }
        }
    }
    info.language = chosen_language;
    let Some(lang_off) = lang_off else {
        return info;
    };
    let Some(lang_sys) = script.get(usize::from(lang_off)..) else {
        return info;
    };
    let required_index = u16_at(lang_sys, 2).unwrap_or(0xFFFF);
    let feature_count = usize::from(u16_at(lang_sys, 4).unwrap_or(0));
    let Some(feature_indices_bytes) = lang_sys.get(6..6 + feature_count.saturating_mul(2)) else {
        return info;
    };
    let Some(feature_list) = layout.feature_list() else {
        return info;
    };
    let Some(feature_count) = u16_at(feature_list, 0).map(usize::from) else {
        return info;
    };
    if feature_list
        .get(2..2usize.saturating_add(feature_count.saturating_mul(6)))
        .is_none()
    {
        return info;
    }
    let lookup_count = layout.lookup_list().map(|(_, c)| c).unwrap_or(0);

    let feature_lookups = |index: u16, out: &mut Vec<u16>| {
        let Some(rec) = feature_record(feature_list, feature_count, index) else {
            return;
        };
        let Some(table) = feature_list.get(usize::from(rec.offset)..) else {
            return;
        };
        match varied_feature_lookups(&layout, index, coords) {
            Some(varied) => append_feature_lookups(varied, lookup_count, out),
            None => append_feature_lookups(table, lookup_count, out),
        }
    };

    let user_setting = |tag: &Tag| -> Option<bool> {
        options
            .features
            .iter()
            .rev()
            .find(|f| f.tag == *tag)
            .map(|f| f.enabled)
    };

    let mut rvrn_lookups: Vec<u16> = Vec::new();
    let mut lookups: Vec<u16> = Vec::new();
    let mut seen_tags: Vec<Tag> = Vec::new();

    // The required feature always applies, even when a user setting disables
    // its tag.
    if required_index != 0xFFFF {
        if let Some(rec) = feature_record(feature_list, feature_count, required_index) {
            let tag = rec.tag;
            if !seen_tags.contains(&tag) {
                seen_tags.push(tag);
                info.features.push(tag);
                if tag == *b"rvrn" {
                    feature_lookups(required_index, &mut rvrn_lookups);
                } else {
                    feature_lookups(required_index, &mut lookups);
                }
            }
        }
    }
    for chunk in feature_indices_bytes.chunks_exact(2) {
        let index = u16::from_be_bytes([chunk[0], chunk[1]]);
        let Some(rec) = feature_record(feature_list, feature_count, index) else {
            continue;
        };
        let tag = rec.tag;
        if seen_tags.contains(&tag) {
            continue;
        }
        seen_tags.push(tag);
        let enabled = user_setting(&tag).unwrap_or_else(|| default_enabled(&tag, kind));
        if !enabled {
            continue;
        }
        info.features.push(tag);
        if tag == *b"rvrn" {
            feature_lookups(index, &mut rvrn_lookups);
        } else {
            feature_lookups(index, &mut lookups);
        }
    }
    // HarfBuzz's vertical shaping enables `vert` with a global search: the
    // feature applies even when the chosen script's LangSys does not list it.
    if options.vertical && !seen_tags.contains(b"vert") {
        let vert_enabled = options
            .features
            .iter()
            .rev()
            .find(|f| f.tag == *b"vert")
            .is_none_or(|f| f.enabled);
        if vert_enabled {
            if let Some(index) = (0..feature_count).find(|&i| {
                feature_record(feature_list, feature_count, i as u16)
                    .is_some_and(|r| r.tag == *b"vert")
            }) {
                let tag = *b"vert";
                seen_tags.push(tag);
                info.features.push(tag);
                feature_lookups(index as u16, &mut lookups);
            }
        }
    }
    lookups.sort_unstable();
    lookups.dedup();
    rvrn_lookups.sort_unstable();
    rvrn_lookups.dedup();
    if kind == TableKind::Gsub {
        // HarfBuzz applies `rvrn` in its own stage before all other GSUB
        // features.
        rvrn_lookups.extend(lookups);
        info.lookups = rvrn_lookups;
    } else {
        let mut all = lookups;
        all.extend(rvrn_lookups);
        all.sort_unstable();
        all.dedup();
        info.lookups = all;
    }
    info
}

/// Script selection: requested tag, then `DFLT`, `dflt`, `latn`.
fn select_script(script_list: &[u8], requested: Option<Tag>) -> Option<(Tag, u16)> {
    let count = usize::from(u16_at(script_list, 0)?);
    let run = script_list.get(2..2 + count.checked_mul(6)?)?;
    for want in requested.into_iter().chain([*b"DFLT", *b"dflt", *b"latn"]) {
        for rec in run.chunks_exact(6) {
            let tag = [rec[0], rec[1], rec[2], rec[3]];
            if tag == want {
                return Some((tag, u16::from_be_bytes([rec[4], rec[5]])));
            }
        }
    }
    None
}
