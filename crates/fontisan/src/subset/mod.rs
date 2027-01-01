//! `Subset::Builder` with the web / pdf / minimal / full profiles and the
//! glyph-aware table strategies mirroring Ruby (fontist/fontisan#535).
//!
//! Takes a glyph id list (the facade's unicode/text to gid step stays in the
//! facade) and a profile, and reproduces `Fontisan::Subset::Builder#build` byte
//! for byte: closure over composite glyphs and glyph-indexed color/MATH/sbix
//! tables, compacted glyph ids, per-table strategies (metrics, layout, native
//! CFF/CFF2, vertical metrics, kern, BASE, JSTF, VORG, MATH, COLR/CPAL, SVG,
//! sbix, variation tables), `FontWriter` assembly, and fail-closed output
//! validation by re-parsing the assembled font. `head.modified` is preserved.
//! Collections are decoded to face 0.

mod base;
mod cff;
mod cmap;
mod color_bitmap;
mod colr;
mod cpal;
mod glyf;
mod jstf;
mod kern;
mod layout;
mod layout_validator;
mod math;
mod post;
mod raw_bytes;
mod sbix;
mod svg;
mod validator;
mod variation;
mod vhea;
mod vmtx;
mod vorg;

use std::collections::BTreeSet;
use std::fmt;

use crate::convert::{Tables, tables_of_lenient, write_font, write_font_alphabetical};
use crate::sfnt::{self, Format};

pub use crate::convert::UNSUPPORTED_CLASS;

/// A subset failure: Ruby class name plus message (as raised by Ruby).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubsetError {
    pub class: &'static str,
    pub message: String,
}

impl SubsetError {
    /// The machine-readable kind; switch on this, not on the message.
    pub fn kind(&self) -> crate::ErrorKind {
        crate::ErrorKind::from_class(self.class)
    }
    pub(crate) fn new(class: &'static str, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
        }
    }
    pub(crate) fn arg(message: impl Into<String>) -> Self {
        Self::new("ArgumentError", message)
    }
    pub(crate) fn corrupted(message: impl Into<String>) -> Self {
        Self::new("Fontisan::CorruptedTableError", message)
    }
}

impl fmt::Display for SubsetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.class, self.message)
    }
}

impl std::error::Error for SubsetError {}

const PDF: [&str; 19] = [
    "cmap", "head", "hhea", "hmtx", "maxp", "name", "post", "loca", "glyf", "CFF ", "CFF2", "fvar",
    "avar", "gvar", "cvar", "HVAR", "VVAR", "MVAR", "STAT",
];
const MINIMAL: [&str; 8] = [
    "cmap", "head", "hhea", "hmtx", "maxp", "name", "OS/2", "post",
];
const WEB: [&str; 36] = [
    "cmap", "head", "hhea", "hmtx", "maxp", "name", "OS/2", "post", "loca", "glyf", "CFF ", "CFF2",
    "GSUB", "GPOS", "GDEF", "CBDT", "CBLC", "BASE", "JSTF", "VORG", "MATH", "COLR", "CPAL", "SVG ",
    "sbix", "kern", "vhea", "vmtx", "fvar", "avar", "gvar", "cvar", "HVAR", "VVAR", "MVAR", "STAT",
];
const WEB_LAYOUT: [&str; 36] = WEB;
const FULL: [&str; 38] = [
    "cmap", "head", "hhea", "hmtx", "maxp", "name", "OS/2", "post", "loca", "glyf", "cvt", "fpgm",
    "prep", "gasp", "GSUB", "GPOS", "GDEF", "BASE", "JSTF", "CFF ", "CFF2", "VORG", "kern", "vhea",
    "vmtx", "MATH", "COLR", "CPAL", "SVG ", "sbix", "fvar", "avar", "gvar", "cvar", "HVAR", "VVAR",
    "MVAR", "STAT",
];

/// `Options#validate!` then `Profile.for_name`.
fn profile_tables(
    profile: &str,
    layout_subset: bool,
) -> Result<&'static [&'static str], SubsetError> {
    if !["pdf", "web", "minimal", "full", "custom"].contains(&profile) {
        return Err(SubsetError::arg(format!(
            "Invalid profile '{profile}'. Must be one of: pdf, web, minimal, full, custom"
        )));
    }
    match profile {
        "pdf" => Ok(&PDF),
        "web" => Ok(if layout_subset { &WEB_LAYOUT } else { &WEB }),
        "minimal" => Ok(&MINIMAL),
        "full" => Ok(&FULL),
        _ => Err(SubsetError::arg(format!(
            "Unknown profile '{profile}'. Valid profiles: full, minimal, pdf, web"
        ))),
    }
}

pub(crate) fn find<'a>(tables: &'a Tables, tag: &str) -> Option<&'a [u8]> {
    tables
        .iter()
        .find(|(t, _)| t == tag.as_bytes())
        .map(|(_, d)| d.as_slice())
}

/// Old glyph id to new glyph id (`GlyphMapping`, compacted).
pub(crate) struct Mapping {
    pub old_ids: Vec<u32>,
}

impl Mapping {
    pub fn new_id(&self, old: u32) -> Option<u32> {
        self.old_ids.binary_search(&old).ok().map(|i| i as u32)
    }
    pub fn old_id(&self, new_id: u32) -> Option<u32> {
        self.old_ids.get(new_id as usize).copied()
    }
    pub fn size(&self) -> usize {
        self.old_ids.len()
    }
}

/// `Subset::Builder.new(font, glyph_ids, Options.new(profile:)).build` over the
/// font file bytes (face 0; woff and woff2 are decoded first). The web profile
/// is layout-aware by default (GSUB/GPOS/GDEF rewritten, post v3, name IDs
/// 0-6); use [`subset_with_layout`] with `false` for the legacy pass-through.
pub fn subset(input: &[u8], glyph_ids: &[u32], profile: &str) -> Result<Vec<u8>, SubsetError> {
    subset_with_layout(input, glyph_ids, profile, true)
}

/// Subset with an explicit layout-aware switch: when true, GSUB/GPOS/GDEF are
/// rewritten for the retained glyphs (with GSUB glyph closure), and the web
/// profile drops glyph names (`post` v3) and prunes `name` to IDs 0-6.
pub fn subset_with_layout(
    input: &[u8],
    glyph_ids: &[u32],
    profile: &str,
    layout_subset: bool,
) -> Result<Vec<u8>, SubsetError> {
    subset_with_axes(input, glyph_ids, profile, layout_subset, &[])
}

/// Subset retaining only the listed variation axes (tags such as `"wght"`):
/// `Subset::Options#axes` / `Reference.subset(axes:)`. An empty list keeps
/// every axis of the source variable font.
pub fn subset_with_axes(
    input: &[u8],
    glyph_ids: &[u32],
    profile: &str,
    layout_subset: bool,
    axes: &[String],
) -> Result<Vec<u8>, SubsetError> {
    let axes_raw: Vec<Vec<u8>> = axes.iter().map(|a| a.as_bytes().to_vec()).collect();
    subset_with_axes_raw(input, glyph_ids, profile, layout_subset, &axes_raw)
}

/// [`subset_with_axes`] with raw 4-byte axis tags (the C ABI's payload form).
pub(crate) fn subset_with_axes_raw(
    input: &[u8],
    glyph_ids: &[u32],
    profile: &str,
    layout_subset: bool,
    axes: &[Vec<u8>],
) -> Result<Vec<u8>, SubsetError> {
    let raw = decode(input)?;
    let (_version, tables) =
        tables_of_lenient(&raw).map_err(|e| SubsetError::new(e.class, e.message))?;
    build(&tables, glyph_ids, profile, layout_subset, axes)
}

fn decode(input: &[u8]) -> Result<Vec<u8>, SubsetError> {
    let wrap = |e: String| {
        SubsetError::new(
            "Fontisan::Error",
            format!("Conversion failed: Transformation failed: {e}"),
        )
    };
    match sfnt::detect_format(input) {
        Some(Format::Ttf | Format::Otf) => Ok(input.to_vec()),
        Some(Format::Woff) => crate::woff::decode_woff(input).map_err(|e| wrap(e.to_string())),
        Some(Format::Woff2) => {
            // Ruby's own WOFF2 rebuild (as convert does): it accepts a file whose last
            // block lacks the 4-byte padding, which the strict decoder rejects.
            crate::sfnt::woff2_view::single(input).map_err(|e| wrap(format!("{e:?}")))
        }
        // Ruby loads face 0 of a collection and subsets it as a single font.
        Some(Format::Ttc | Format::Otc) => crate::convert::first_face(input).map_err(|e| {
            wrap(
                e.message
                    .trim_start_matches("Conversion failed: Transformation failed: ")
                    .to_string(),
            )
        }),
        Some(Format::Woff2Collection) => crate::sfnt::woff2_view::collection(input, 0)
            .map_err(|e| wrap(format!("{e:?}")))?
            .map_err(|_| wrap("collection index out of range".to_string())),
        Some(Format::Pfb | Format::Pfa) => {
            let parsed = match sfnt::detect_format(input) {
                Some(Format::Pfb) => crate::t1read::parse_pfb_parts(input).map(|_| ()),
                _ => crate::t1read::parse_pfa_parts(input).map(|_| ()),
            };
            parsed.map_err(|e| SubsetError::new(e.class.ruby_name(), e.message))?;
            let e = crate::t1::op_error("table");
            Err(SubsetError::new(e.class.ruby_name(), e.message))
        }
        _ => Err(SubsetError::new(
            "Fontisan::InvalidFontError",
            "unrecognised font format",
        )),
    }
}

fn be16(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn build(
    tables: &Tables,
    glyph_ids: &[u32],
    profile: &str,
    layout_subset: bool,
    axes: &[Vec<u8>],
) -> Result<Vec<u8>, SubsetError> {
    let layout = layout_subset && profile == "web";
    let profile_tables = profile_tables(profile, layout)?;
    if glyph_ids.is_empty() {
        return Err(SubsetError::arg("At least one glyph ID must be provided"));
    }
    // Ruby's `font.table(tag)` parses each required table in this order, so a short
    // one raises BinData's EOFError / IOError (a field with no bytes left / only some
    // bytes left) before the next tag is looked at, before anything is built.
    let mut num_glyphs = 0;
    for tag in ["head", "hhea", "maxp"] {
        let Some(data) = find(tables, tag) else {
            return Err(SubsetError::new(
                "Fontisan::MissingTableError",
                format!("Required table '{tag}' not found in font"),
            ));
        };
        let parsed = match tag {
            "head" => sfnt::Head::parse(data).map(|_| ()),
            "hhea" => sfnt::Hhea::parse(data).map(|_| ()),
            _ => sfnt::Maxp::parse(data).map(|m| num_glyphs = u32::from(m.num_glyphs)),
        };
        parsed.map_err(|e| SubsetError::new(e.class.ruby_name(), e.message))?;
    }
    for &g in glyph_ids {
        if g >= num_glyphs {
            return Err(SubsetError::arg(format!(
                "Glyph ID {g} exceeds font's glyph count ({num_glyphs})"
            )));
        }
    }

    // calculate_closure (include_notdef, not retain_gids). The layout path runs
    // GSUB closure on the requested glyphs before glyf component expansion, so
    // components that happen to be GSUB inputs (e.g. the dot of `i`) do not grow
    // the glyph set. Glyph-indexed color/math/bitmap tables may reference other
    // glyphs (COLR layers, MATH variants, sbix dupes); apply their closures
    // before the composite closure, like `Builder#apply_table_closures`.
    let mut seed: BTreeSet<u32> = if layout {
        let mut seed: BTreeSet<u32> = glyph_ids
            .iter()
            .copied()
            .filter(|g| *g < num_glyphs)
            .collect();
        seed.insert(0);
        if let Some(gsub) = find(tables, "GSUB") {
            layout::gsub_closure(gsub, &mut seed);
        }
        seed
    } else {
        let mut seed: BTreeSet<u32> = glyph_ids.iter().copied().collect();
        seed.insert(0);
        seed
    };
    if profile_tables.contains(&"COLR") {
        if let Some(raw) = find(tables, "COLR") {
            colr::closure_glyphs(raw, &mut seed, num_glyphs)?;
        }
    }
    if profile_tables.contains(&"MATH") {
        if let Some(raw) = find(tables, "MATH") {
            math::closure_glyphs(raw, &mut seed, num_glyphs)?;
        }
    }
    if profile_tables.contains(&"sbix") {
        if let Some(raw) = find(tables, "sbix") {
            sbix::closure_glyphs(raw, &mut seed, num_glyphs)?;
        }
    }
    let seed_vec: Vec<u32> = seed.into_iter().collect();
    let closure = glyf::closure(tables, &seed_vec, num_glyphs)?;
    let mapping = Mapping {
        old_ids: closure.into_iter().collect(),
    };

    // `Builder#axis_selection`: resolved after closure and mapping, before the
    // table loop (an invalid profile already failed above).
    let requested: Vec<Vec<u8>> = axes.iter().filter(|a| !a.is_empty()).cloned().collect();
    let axis_selection = if requested.is_empty() {
        None
    } else {
        let Some(fvar_raw) = find(tables, "fvar") else {
            return Err(SubsetError::arg(
                "Cannot subset axes: font has no fvar table",
            ));
        };
        let sel = variation::AxisSelection::from_fvar(fvar_raw, &requested)?;
        if sel.keep_indices.is_empty() {
            let names: Vec<String> = requested
                .iter()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .collect();
            return Err(SubsetError::arg(format!(
                "None of the requested axes ({}) exist in the font",
                names.join(", ")
            )));
        }
        Some(sel)
    };

    let mut st = glyf::State::default();
    let mut out: Tables = Vec::new();
    for &tag in profile_tables {
        let Some(data) = find(tables, tag) else {
            continue;
        };
        // `font.table(tag)` parses the table before it is subset; a body too short for
        // its header leaks BinData's EOFError (not wrapped in SubsettingError).
        parse_like_ruby(tag, data).map_err(|e| {
            SubsetError::new(
                "Fontisan::SubsettingError",
                format!("Failed to subset table '{tag}': {}", e.message),
            )
        })?;
        if tag == "fvar" {
            check_fvar_header(data)?;
        }
        let sub = strategy(
            tables,
            &mapping,
            &mut st,
            tag,
            data,
            num_glyphs,
            layout,
            axis_selection.as_ref(),
        )
        .map_err(|e| {
            if e.class == UNSUPPORTED_CLASS || e.class == "Fontisan::SubsettingError" {
                e
            } else {
                SubsetError::new(
                    "Fontisan::SubsettingError",
                    format!("Failed to subset table '{tag}': {}", e.message),
                )
            }
        })?;
        if let Some(sub) = sub {
            out.push((tag_bytes(tag), sub));
        }
    }
    let is_cff = out.iter().any(|(t, _)| t == b"CFF " || t == b"CFF2");
    let has_fvar = out.iter().any(|(t, _)| t == b"fvar");
    let version = if is_cff { 0x4F54_544F } else { 0x0001_0000 };
    let bytes = if has_fvar {
        write_font_alphabetical(&out, version)
    } else {
        write_font(&out, version)
    };
    validator::validate(&bytes, mapping.size() as u32)?;
    Ok(bytes)
}

/// The parse `font.table(tag)` does for the profile tables the builder does not otherwise
/// parse (head, hhea and maxp are checked up front). Only the failure matters here.
fn parse_like_ruby(tag: &str, data: &[u8]) -> Result<(), sfnt::Error> {
    match tag {
        "name" => sfnt::Name::parse(data).map(|_| ()),
        "OS/2" => sfnt::Os2::parse(data).map(|_| ()),
        "post" => sfnt::Post::parse(data).map(|_| ()),
        "GSUB" | "GPOS" => sfnt::LayoutTable::from_bytes(data).map(|_| ()),
        _ => Ok(()),
    }
}

/// `Tables::Fvar.read`: eight sequential uint16 header fields (BinData's
/// EOFError/IOError rule) before the strategy runs.
fn check_fvar_header(data: &[u8]) -> Result<(), SubsetError> {
    let mut pos = 0usize;
    for _ in 0..8 {
        let remaining = data.len().saturating_sub(pos);
        if remaining == 0 {
            return Err(SubsetError::new("EOFError", "End of file reached"));
        }
        if remaining < 2 {
            return Err(SubsetError::new("IOError", "data truncated"));
        }
        pos += 2;
    }
    Ok(())
}

fn tag_bytes(tag: &str) -> [u8; 4] {
    let b = tag.as_bytes();
    let mut t = [b' '; 4];
    t[..b.len()].copy_from_slice(b);
    t
}

#[allow(clippy::too_many_arguments)]
fn strategy(
    tables: &Tables,
    mapping: &Mapping,
    st: &mut glyf::State,
    tag: &str,
    data: &[u8],
    num_glyphs: u32,
    layout: bool,
    axis_selection: Option<&variation::AxisSelection>,
) -> Result<Option<Vec<u8>>, SubsetError> {
    match tag {
        "maxp" => {
            let version = data
                .get(..4)
                .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
            let len = if version == Some(0x0001_0000) { 32 } else { 6 };
            let mut d = data
                .get(..len)
                .ok_or_else(|| SubsetError::corrupted("maxp table is too short"))?
                .to_vec();
            d[4..6].copy_from_slice(&(mapping.size() as u16).to_be_bytes());
            Ok(Some(d))
        }
        "hhea" => glyf::hhea(tables, mapping, data, num_glyphs).map(Some),
        "hmtx" => glyf::hmtx(mapping, data, tables, num_glyphs).map(Some),
        "glyf" => {
            st.build(tables, mapping, num_glyphs)?;
            Ok(Some(st.glyf.clone()))
        }
        "loca" => {
            st.build(tables, mapping, num_glyphs)?;
            Ok(Some(st.loca(tables)))
        }
        "head" => {
            if find(tables, "glyf").is_some() {
                st.build(tables, mapping, num_glyphs)?;
            }
            let mut d = data.to_vec();
            if let Some(b) = st.bbox {
                if d.len() < 44 {
                    return Err(SubsetError::corrupted("head table is too short"));
                }
                for (i, v) in b.iter().enumerate() {
                    d[36 + 2 * i..38 + 2 * i].copy_from_slice(&(*v as u16).to_be_bytes());
                }
            }
            Ok(Some(d))
        }
        "cmap" => cmap::subset(data, mapping).map(Some),
        "CFF " => cff::subset(mapping, data).map(Some),
        "CBDT" | "CBLC" => {
            let (cbdt, cblc) =
                color_bitmap::subset(find(tables, "CBDT"), find(tables, "CBLC"), mapping)?;
            Ok(Some(if tag == "CBDT" { cbdt } else { cblc }))
        }
        "CFF2" => {
            let raw = raw_bytes::fetch("CFF2", data)?;
            let order = variation::GlyphOrder::from_mapping(mapping);
            let result =
                variation::Cff2Table::new(raw).and_then(|t| t.subset(Some(&order), axis_selection));
            match result {
                Ok(bytes) => Ok(Some(bytes)),
                Err(e) if e.class == "Fontisan::SubsettingError" => Err(e),
                Err(e) => Err(SubsetError::new(
                    "Fontisan::SubsettingError",
                    format!("CFF2: {}", e.message),
                )),
            }
        }
        "GSUB" | "GPOS" | "GDEF" => {
            let raw = raw_bytes::fetch(tag, data)?;
            if !layout {
                return Err(raw_bytes::fail(
                    tag,
                    format!(
                        "layout-aware subsetting is disabled; cannot rewrite {tag} with layout_subset: false (use profile 'web' with layout_subset: true)"
                    ),
                ));
            }
            let result = match tag {
                "GSUB" => layout::subset_gsub(raw, mapping),
                "GPOS" => layout::subset_gpos(raw, mapping),
                _ => layout::subset_gdef(raw, mapping),
            };
            match result {
                Some(bytes) => Ok(Some(bytes)),
                None => Err(raw_bytes::fail(
                    tag,
                    "layout-aware subsetting failed on malformed or unsupported data",
                )),
            }
        }
        "post" => post::subset(mapping, num_glyphs, data, layout).map(Some),
        "name" if layout => {
            let keep = variation_name_ids(tables)?;
            Ok(Some(layout::subset_name_with_ids(data, &keep)))
        }
        "vhea" => vhea::subset(tables, mapping, data, num_glyphs).map(Some),
        "vmtx" => vmtx::subset(tables, mapping, data, num_glyphs).map(Some),
        "VORG" => vorg::subset(mapping, data).map(Some),
        "kern" => kern::subset(mapping, data),
        "BASE" => base::subset(mapping, data).map(Some),
        "JSTF" => jstf::subset(mapping, data),
        "MATH" => math::subset(mapping, data).map(Some),
        "COLR" => colr::subset(mapping, data),
        "CPAL" => cpal::subset(data).map(Some),
        "SVG " => svg::subset(mapping, data),
        "sbix" => sbix::subset(mapping, data, num_glyphs).map(Some),
        "fvar" => match axis_selection {
            Some(sel) if !sel.identity_axes() => variation::FvarTable::new(data)?
                .subset_axes(&sel.keep_indices)
                .map(Some),
            _ => Ok(Some(data.to_vec())),
        },
        "avar" => match axis_selection {
            Some(sel) if !sel.identity_axes() => variation::AvarTable::new(data)?
                .subset_axes(&sel.keep_indices)
                .map(Some),
            _ => Ok(Some(data.to_vec())),
        },
        "cvar" => match axis_selection {
            Some(sel) if !sel.identity_axes() => {
                variation::CvarTable::new(data)?.subset(sel).map(Some)
            }
            _ => Ok(Some(data.to_vec())),
        },
        "gvar" => {
            let order = variation::GlyphOrder::from_mapping(mapping);
            variation::GvarTable::new(data)?
                .subset(&order, axis_selection)
                .map(Some)
        }
        "HVAR" | "VVAR" => {
            let order = variation::GlyphOrder::from_mapping(mapping);
            variation::MetricsTable::new(tag, data)?
                .subset(&order, axis_selection)
                .map(Some)
        }
        "MVAR" => variation::MvarTable::new(data)?
            .subset(axis_selection)
            .map(Some),
        "STAT" => match axis_selection {
            Some(sel) if !sel.identity_axes() => variation::StatTable::new(data)?
                .prune_axes(&sel.dropped_axis_tags())
                .map(Some),
            _ => Ok(Some(data.to_vec())),
        },
        _ => Ok(Some(data.to_vec())),
    }
}

/// `Variation::Subsetter#simplify_regions`: merge similar variation regions
/// in HVAR, VVAR, MVAR and CFF2 (threshold in normalized F2DOT14 units),
/// re-encoding delta rows and CFF2 blends. Returns the rebuilt font bytes and
/// the number of regions removed.
pub fn simplify_variation_regions(
    input: &[u8],
    threshold: f64,
) -> Result<(Vec<u8>, usize), SubsetError> {
    let raw = decode(input)?;
    let (_version, mut tables) =
        tables_of_lenient(&raw).map_err(|e| SubsetError::new(e.class, e.message))?;
    let mut dropped_total = 0usize;
    for tag in ["HVAR", "VVAR", "MVAR", "CFF2"] {
        let Some(pos) = tables.iter().position(|(t, _)| t == tag.as_bytes()) else {
            continue;
        };
        let data = tables[pos].1.clone();
        let (bytes, dropped) = match tag {
            "HVAR" | "VVAR" => {
                variation::MetricsTable::new(tag, &data)?.simplify_regions(threshold)?
            }
            "MVAR" => variation::MvarTable::new(&data)?.simplify_regions(threshold)?,
            "CFF2" => {
                match variation::Cff2Table::new(&data).and_then(|t| t.simplify_regions(threshold)) {
                    Ok(result) => result,
                    Err(e) if e.class == "Fontisan::SubsettingError" => (data.clone(), 0),
                    Err(e) => return Err(e),
                }
            }
            _ => unreachable!(),
        };
        dropped_total += dropped;
        if dropped > 0 {
            tables[pos].1 = bytes;
        }
    }
    let is_cff = tables.iter().any(|(t, _)| t == b"CFF " || t == b"CFF2");
    let version = if is_cff { 0x4F54_544F } else { 0x0001_0000 };
    Ok((write_font(&tables, version), dropped_total))
}

/// `TableStrategy::Name.variation_name_ids`: every name ID fvar and STAT
/// reference (axis names, instance names, STAT axis/value names).
fn variation_name_ids(tables: &Tables) -> Result<Vec<u16>, SubsetError> {
    let mut ids = Vec::new();
    if let Some(fvar_raw) = find(tables, "fvar") {
        let fvar = variation::FvarTable::new(fvar_raw)?;
        ids.extend(fvar.axis_name_ids());
        ids.extend(fvar.instance_name_ids());
    }
    if let Some(stat_raw) = find(tables, "STAT") {
        let stat = variation::StatTable::new(stat_raw)?;
        ids.extend(stat.name_ids()?);
    }
    let mut uniq = Vec::new();
    for id in ids {
        if !uniq.contains(&id) {
            uniq.push(id);
        }
    }
    Ok(uniq)
}

/// Glyph ids kept for a set of codepoints (the facade's `gids_for`), or the
/// facade's error. `name` is the file's basename.
pub fn glyph_ids_for(
    input: &[u8],
    codepoints: &[u32],
    name: &str,
) -> Result<Vec<u32>, SubsetError> {
    // The facade's glyph_ids surfaces the load failure exactly as the read
    // ops do (RuntimeError + "Invalid TrueTypeFont file: ..." for a truncated
    // sfnt) — the generic Fontisan::Error wrapper would diverge from the Ruby
    // tier's malformed parity surface. Ruby loads full + eager here
    // (reference.rb); the metadata default would gate the cmap of an
    // eagerly-loaded collection face.
    let font = sfnt::Font::load(
        input,
        0,
        sfnt::Options {
            mode: sfnt::LoadingMode::Full,
            lazy: false,
        },
    )
    .map_err(crate::t1::glyph_surface_if_type1)
    .map_err(|e| SubsetError::new(e.class.ruby_name(), e.message.clone()))?;
    // Ruby's `gids_for` raises MissingTableError for an absent cmap (reference.rb).
    // A 5th-edition font may carry DMAP instead of (or before) cmap.
    let map: std::collections::BTreeMap<u32, u32> = if font.has_table("DMAP") {
        font.effective_mappings()
            .map_err(|e| SubsetError::new(e.class.ruby_name(), e.message))?
            .into_iter()
            .collect()
    } else {
        match font.cmap() {
            Ok(None) => {
                return Err(SubsetError::new(
                    "Fontisan::MissingTableError",
                    "Required table 'cmap' not found in font",
                ));
            }
            Ok(Some(c)) => c.mappings().into_iter().collect(),
            Err(_) => Default::default(),
        }
    };
    let gids: BTreeSet<u32> = codepoints
        .iter()
        .filter_map(|c| map.get(c).copied())
        .collect();
    if gids.is_empty() {
        return Err(SubsetError::new(
            "Fontisan::Error",
            format!("None of the requested characters exist in {name}"),
        ));
    }
    Ok(gids.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::tables_of;

    pub(super) fn head() -> Vec<u8> {
        vec![0; 54]
    }
    pub(super) fn maxp() -> Vec<u8> {
        let mut m = vec![0, 0, 0x50, 0, 0, 1];
        m.resize(6, 0);
        m
    }
    pub(super) fn font(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let t: Tables = tables.iter().map(|(k, v)| (**k, v.clone())).collect();
        write_font(&t, 0x0001_0000)
    }
    pub(super) fn err(r: Result<Vec<u8>, SubsetError>) -> (String, String) {
        let e = r.expect_err("subset should fail");
        (e.class.to_string(), e.message)
    }

    #[test]
    fn missing_hhea_reports_missing_table_error() {
        let f = font(&[
            (b"head", head()),
            (b"maxp", maxp()),
            (b"hmtx", vec![0; 4]),
            (b"glyf", vec![]),
            (b"loca", vec![0; 4]),
        ]);
        let (class, msg) = err(subset(&f, &[0], "web"));
        assert_eq!(class, "Fontisan::MissingTableError");
        assert_eq!(msg, "Required table 'hhea' not found in font");
    }

    #[test]
    fn missing_loca_reports_required_table() {
        let f = font(&[
            (b"head", head()),
            (b"maxp", maxp()),
            (b"hhea", vec![0; 36]),
            (b"glyf", vec![]),
        ]);
        let (class, msg) = err(subset(&f, &[0], "web"));
        assert_eq!(class, "Fontisan::MissingTableError");
        assert_eq!(msg, "Required table 'loca' not found in font");
    }

    #[test]
    fn missing_cmap_reports_missing_table_error() {
        let f = font(&[(b"head", head()), (b"maxp", maxp())]);
        let e = glyph_ids_for(&f, &[97], "x.ttf").expect_err("no cmap");
        assert_eq!(e.class, "Fontisan::MissingTableError");
        assert_eq!(e.message, "Required table 'cmap' not found in font");
    }

    /// Minimal valid cmap (format 4 subtable with only the 0xFFFF sentinel
    /// segment; no mapped codepoints) so the output validator's cmap check
    /// passes.
    pub(super) fn cmap() -> Vec<u8> {
        let mut sub = vec![
            0, 4, 0, 24, 0, 0, 0, 2, 0, 2, 0, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 1, 0, 0,
        ];
        sub[2..4].copy_from_slice(&24u16.to_be_bytes());
        let mut out = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
        out.extend(sub);
        out
    }

    pub(super) fn simple_font(glyph: Vec<u8>, loca_end_halves: u16) -> Vec<u8> {
        let mut hhea = vec![0; 36];
        hhea[35] = 1;
        font(&[
            (b"cmap", cmap()),
            (b"head", head()),
            (b"maxp", maxp()),
            (b"hhea", hhea),
            (b"hmtx", vec![0; 4]),
            (b"glyf", glyph),
            (
                b"loca",
                [0u16.to_be_bytes(), loca_end_halves.to_be_bytes()].concat(),
            ),
        ])
    }

    /// One simple glyph: 1 contour ending at point 0, no instructions, one
    /// on-curve point with 2-byte x and y deltas.
    pub(super) fn simple_glyph(coord_bytes: usize) -> Vec<u8> {
        let mut g = vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01];
        g.extend(vec![0; coord_bytes]);
        g
    }

    #[test]
    fn well_formed_simple_glyph_still_subsets() {
        let mut g = simple_glyph(4);
        g.push(0); // pad to the loca length (20 bytes)
        assert_eq!(g.len(), 20);
        subset(&simple_font(g, 10), &[0], "web").expect("valid simple glyph");
    }

    #[test]
    fn short_simple_glyph_coordinates_are_corrupted_like_ruby() {
        // Ruby parses every simple glyph in the closure: a y delta short of
        // data raises CorruptedTableError, even though the bytes are copied as is.
        let mut g = simple_glyph(2);
        g.push(0); // 18 bytes: x is complete, y has 1 of 2 bytes
        assert_eq!(g.len(), 18);
        let (class, msg) = err(subset(&simple_font(g, 9), &[0], "web"));
        assert_eq!(class, "Fontisan::CorruptedTableError");
        assert_eq!(
            msg,
            "Insufficient y coordinate data for simple glyph 0 at point 0"
        );
    }

    fn dir_entry(f: &[u8], tag: &[u8; 4]) -> usize {
        let n = usize::from(u16::from_be_bytes([f[4], f[5]]));
        (0..n)
            .map(|i| 12 + 16 * i)
            .find(|&p| &f[p..p + 4] == tag)
            .unwrap()
    }

    /// A CFF-flavoured font whose `head` is `head_len` bytes (a table clamped short by
    /// end of file reaches the builder like this). The CFF table is never reached.
    fn font_with_short_head(head_len: usize) -> Vec<u8> {
        font(&[
            (b"CFF ", vec![0; 4]),
            (b"head", vec![0; head_len]),
            (b"hhea", vec![0; 36]),
            (b"maxp", maxp()),
        ])
    }

    #[test]
    fn short_head_raises_bindata_error_like_ruby_instead_of_panicking() {
        // Ruby (`Subset::Builder#validate_required_tables!` -> `font.table("head")`)
        // parses head field by field: no bytes left at a field is EOFError, some
        // bytes left is IOError. Measured with Builder.new(font, [1], web).build on
        // SourceSans3-Regular.otf with head cut to each length: 53 and 11 IOError
        // "data truncated"; 52, 12 and 4 EOFError "End of file reached".
        for (len, class, message) in [
            (4, "EOFError", "End of file reached"),
            (11, "IOError", "data truncated"),
            (12, "EOFError", "End of file reached"),
            (52, "EOFError", "End of file reached"),
            (53, "IOError", "data truncated"),
        ] {
            let got = err(subset(&font_with_short_head(len), &[0], "web"));
            assert_eq!(got, (class.to_string(), message.to_string()), "head {len}");
        }
    }

    /// CFF-flavoured font with the given `hhea` and `maxp` bodies (head complete, 5 glyphs
    /// in `maxp` when it is whole); the CFF table is never reached by these cases.
    fn font_with_hhea_maxp(hhea: Vec<u8>, maxp: Vec<u8>) -> Vec<u8> {
        font(&[
            (b"CFF ", vec![0; 4]),
            (b"head", head()),
            (b"hhea", hhea),
            (b"hmtx", vec![0; 8]),
            (b"maxp", maxp),
        ])
    }

    #[test]
    fn short_hhea_and_maxp_raise_bindata_errors_like_ruby() {
        // Ruby (`validate_required_tables!`) parses head, hhea, maxp in that order.
        // Measured with Builder.new(font, [1], web).build on SourceSans3-Regular.otf
        // and .ttf with one table's length cut (same outcomes for both fonts).
        let eof = ("EOFError", "End of file reached");
        let io = ("IOError", "data truncated");
        let whole_maxp = vec![0, 0, 0x50, 0, 0, 5];
        for (len, (class, message)) in [
            (1, io),
            (2, io),
            (4, eof),
            (5, io),
            (6, eof),
            (7, io),
            (30, eof),
            (31, eof),
            (32, eof),
            (33, io),
            (34, eof),
            (35, io),
        ] {
            let f = font_with_hhea_maxp(vec![0; len], whole_maxp.clone());
            let got = err(subset(&f, &[1], "web"));
            assert_eq!(got, (class.to_string(), message.to_string()), "hhea {len}");
        }
        // maxp version 0.5 (otf): 1 and 2 bytes IOError, 4 EOFError, 5 IOError.
        for (len, (class, message)) in [(1, io), (2, io), (4, eof), (5, io)] {
            let f = font_with_hhea_maxp(vec![0; 36], whole_maxp[..len].to_vec());
            let got = err(subset(&f, &[1], "web"));
            assert_eq!(got, (class.to_string(), message.to_string()), "maxp {len}");
        }
        // maxp version 1.0 (ttf): 6 EOFError, 7 IOError, 30 EOFError, 31 IOError.
        for (len, (class, message)) in [(6, eof), (7, io), (30, eof), (31, io)] {
            let mut m = vec![0, 1, 0, 0, 0, 5];
            m.resize(len, 0);
            let f = font_with_hhea_maxp(vec![0; 36], m);
            let got = err(subset(&f, &[1], "web"));
            assert_eq!(got, (class.to_string(), message.to_string()), "maxp1 {len}");
        }
    }

    #[test]
    fn empty_hhea_and_maxp_parse_to_zeros_like_ruby() {
        // An empty table parses to an all-zero record in Ruby.
        let f = font_with_hhea_maxp(vec![], vec![0, 0, 0x50, 0, 0, 5]);
        assert_eq!(
            err(subset(&f, &[1], "web")),
            (
                "Fontisan::SubsettingError".to_string(),
                "Failed to subset table 'hhea': numberOfHMetrics must be >= 1, got: 0".to_string()
            )
        );
        let f = font_with_hhea_maxp(vec![0; 36], vec![]);
        assert_eq!(
            err(subset(&f, &[1], "web")),
            (
                "ArgumentError".to_string(),
                "Glyph ID 1 exceeds font's glyph count (0)".to_string()
            )
        );
    }

    #[test]
    fn table_past_end_of_file_is_clamped_or_absent_like_ruby() {
        // Ruby reads a table with io.seek(off); io.read(len): a long table is cut at
        // end of file, one that starts at or past it is nil (absent). Neither fails.
        let mut g = simple_glyph(4);
        g.push(0);
        let mut t = tables_of(&simple_font(g, 10)).unwrap().1;
        t.push((*b"zzzz", vec![1; 8]));
        let mut f = write_font(&t, 0x0001_0000);
        let end = f.len() as u32;
        let z = dir_entry(&f, b"zzzz");
        f[z + 8..z + 12].copy_from_slice(&(end + 100).to_be_bytes());
        let hm = dir_entry(&f, b"hmtx");
        f[hm + 12..hm + 16].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(
            tables_of(&f).is_err(),
            "convert/instance readers stay strict"
        );
        let (_, got) = tables_of_lenient(&f).unwrap();
        assert!(
            !got.iter().any(|(t, _)| t == b"zzzz"),
            "offset past EOF is absent"
        );
        let hmtx = got.iter().find(|(t, _)| t == b"hmtx").unwrap();
        assert!(
            hmtx.1.len() < 1000 && hmtx.1.len() >= 4,
            "length is clamped to the file"
        );
        subset(&f, &[0], "web").expect("a short table does not fail the subset");
    }

    #[test]
    fn profiles_include_variation_tables_and_full_profile() {
        let pdf = profile_tables("pdf", false).unwrap();
        let web = profile_tables("web", true).unwrap();
        let web_legacy = profile_tables("web", false).unwrap();
        let full = profile_tables("full", false).unwrap();
        let minimal = profile_tables("minimal", false).unwrap();
        let variation = [
            "fvar", "avar", "gvar", "cvar", "HVAR", "VVAR", "MVAR", "STAT",
        ];
        for tag in variation {
            assert!(pdf.contains(&tag), "pdf missing {tag}");
            assert!(web.contains(&tag), "web missing {tag}");
            assert!(web_legacy.contains(&tag), "web legacy missing {tag}");
            assert!(full.contains(&tag), "full missing {tag}");
            assert!(!minimal.contains(&tag), "minimal has {tag}");
        }
        let gpos = web.iter().position(|t| *t == "GPOS").unwrap();
        assert_eq!(web[gpos + 1], "GDEF");
        assert!(web_legacy.contains(&"GDEF"));
        for tag in [
            "BASE", "JSTF", "VORG", "MATH", "COLR", "CPAL", "SVG ", "sbix", "kern", "vhea", "vmtx",
        ] {
            assert!(web.contains(&tag), "web missing {tag}");
            assert!(web_legacy.contains(&tag), "web legacy missing {tag}");
        }
        let cblc = web.iter().position(|t| *t == "CBLC").unwrap();
        assert_eq!(
            &web[cblc + 1..cblc + 12],
            &[
                "BASE", "JSTF", "VORG", "MATH", "COLR", "CPAL", "SVG ", "sbix", "kern", "vhea",
                "vmtx"
            ]
        );
        assert_eq!(&web[web.len() - variation.len()..], &variation);
        assert!(full.contains(&"CFF "));
        assert!(full.contains(&"CFF2"));
        for tag in ["MATH", "COLR", "CPAL", "SVG ", "sbix"] {
            assert!(full.contains(&tag), "full missing {tag}");
        }
        // Ruby's %w[cvt] quirk: a three-letter tag never matches a table.
        assert!(full.contains(&"cvt"));
        assert_eq!(
            profile_tables("bogus", false).unwrap_err().message,
            "Invalid profile 'bogus'. Must be one of: pdf, web, minimal, full, custom"
        );
        assert_eq!(
            profile_tables("custom", false).unwrap_err().message,
            "Unknown profile 'custom'. Valid profiles: full, minimal, pdf, web"
        );
    }

    fn fvar_bytes(axes: &[(&[u8; 4], u16)]) -> Vec<u8> {
        let mut d = Vec::new();
        for v in [1u16, 0, 16, 0, axes.len() as u16, 20, 0u16, 0u16] {
            d.extend_from_slice(&v.to_be_bytes());
        }
        for (tag, name_id) in axes {
            d.extend_from_slice(*tag);
            d.extend_from_slice(&[0u8; 14]);
            d.extend_from_slice(&name_id.to_be_bytes());
        }
        d
    }

    fn simple_font_with_table(tag: &[u8; 4], table: Vec<u8>) -> Vec<u8> {
        let mut hhea = vec![0; 36];
        hhea[35] = 1;
        let mut g = simple_glyph(4);
        g.push(0);
        font(&[
            (b"head", head()),
            (b"maxp", maxp()),
            (b"hhea", hhea),
            (b"hmtx", vec![0; 4]),
            (b"glyf", g),
            (b"loca", vec![0, 0, 0, 10]),
            (b"cmap", cmap()),
            (tag, table),
        ])
    }

    fn fvar_table_of(font: &[u8]) -> Vec<u8> {
        let (_, tables) = tables_of(font).unwrap();
        tables
            .into_iter()
            .find(|(t, _)| t == b"fvar")
            .expect("fvar table")
            .1
    }

    #[test]
    fn subset_axes_semantics_match_ruby() {
        let plain = simple_font_with_table(b"prep", vec![1, 2]);
        let e = subset_with_axes(&plain, &[0], "web", true, &["wght".into()]).unwrap_err();
        assert_eq!(e.class, "ArgumentError");
        assert_eq!(e.message, "Cannot subset axes: font has no fvar table");

        let fvar = fvar_bytes(&[(b"wght", 256), (b"wdth", 257)]);
        let f = simple_font_with_table(b"fvar", fvar.clone());
        let e = subset_with_axes(&f, &[0], "web", true, &["xxxx".into()]).unwrap_err();
        assert_eq!(e.class, "ArgumentError");
        assert_eq!(
            e.message,
            "None of the requested axes (xxxx) exist in the font"
        );
        // Empty axis names are ignored, like Options#axes.reject(&:empty?).
        let empty = subset_with_axes(&f, &[0], "web", true, &["".into()]).unwrap();
        assert_eq!(empty, subset(&f, &[0], "web").unwrap());

        let out = subset_with_axes(&f, &[0], "web", true, &["wdth".into()]).unwrap();
        let out_fvar = fvar_table_of(&out);
        let table = variation::FvarTable::new(&out_fvar).unwrap();
        assert_eq!(table.axis_tags(), vec![b"wdth".to_vec()]);
        assert_eq!(table.axis_name_ids(), vec![257]);

        // Requesting every axis in any order keeps fvar unchanged.
        let out = subset_with_axes(&f, &[0], "web", true, &["wdth".into(), "wght".into()]).unwrap();
        assert_eq!(fvar_table_of(&out), fvar);

        // full profile includes the variation tables and subsets the font.
        let full = subset(&f, &[0], "full").unwrap();
        assert_eq!(fvar_table_of(&full), fvar);
    }

    #[test]
    fn name_keeps_fvar_and_stat_referenced_ids() {
        let mut fvar = fvar_bytes(&[(b"wght", 256), (b"wdth", 257)]);
        // Append one instance record (name ID 300, postScriptNameID 301).
        fvar.extend_from_slice(&300u16.to_be_bytes());
        fvar.extend_from_slice(&0u16.to_be_bytes());
        fvar.extend_from_slice(&[0u8; 8]);
        fvar.extend_from_slice(&301u16.to_be_bytes());
        fvar[12..14].copy_from_slice(&1u16.to_be_bytes()); // instanceCount
        fvar[14..16].copy_from_slice(&14u16.to_be_bytes()); // instanceSize
        let mut stat = Vec::new();
        // STAT v1.0 header (u16 x4, u32, u16, u32)
        stat.extend_from_slice(&1u16.to_be_bytes());
        stat.extend_from_slice(&0u16.to_be_bytes());
        stat.extend_from_slice(&8u16.to_be_bytes());
        stat.extend_from_slice(&1u16.to_be_bytes());
        stat.extend_from_slice(&18u32.to_be_bytes());
        stat.extend_from_slice(&0u16.to_be_bytes());
        stat.extend_from_slice(&0u32.to_be_bytes());
        stat.extend_from_slice(b"wght");
        stat.extend_from_slice(&258u16.to_be_bytes());
        stat.extend_from_slice(&0u16.to_be_bytes());
        let tables: Tables = vec![(*b"fvar", fvar.clone()), (*b"STAT", stat.clone())];
        assert_eq!(
            variation_name_ids(&tables).unwrap(),
            vec![256, 257, 300, 301, 258]
        );

        // Build a name table holding IDs 1, 7, 256, 257 and subset the font:
        // the variation-referenced IDs survive, 7 is pruned.
        let mut name = Vec::new();
        name.extend_from_slice(&0u16.to_be_bytes());
        name.extend_from_slice(&4u16.to_be_bytes());
        name.extend_from_slice(&(6u16 + 4 * 12).to_be_bytes());
        let strings = [b"AAAA".as_slice(), b"BBBB", b"CCCC", b"DDDD"];
        for (i, id) in [1u16, 7, 256, 257].iter().enumerate() {
            name.extend_from_slice(&3u16.to_be_bytes());
            name.extend_from_slice(&1u16.to_be_bytes());
            name.extend_from_slice(&0x0409u16.to_be_bytes());
            name.extend_from_slice(&id.to_be_bytes());
            name.extend_from_slice(&4u16.to_be_bytes());
            name.extend_from_slice(&((i * 4) as u16).to_be_bytes());
        }
        for s in strings {
            name.extend_from_slice(s);
        }
        let mut hhea = vec![0; 36];
        hhea[35] = 1;
        let mut g = simple_glyph(4);
        g.push(0);
        let f = font(&[
            (b"head", head()),
            (b"maxp", maxp()),
            (b"hhea", hhea),
            (b"hmtx", vec![0; 4]),
            (b"glyf", g),
            (b"loca", vec![0, 0, 0, 10]),
            (b"cmap", cmap()),
            (b"name", name),
            (b"fvar", fvar),
            (b"STAT", stat),
        ]);
        let out = subset(&f, &[0], "web").unwrap();
        let (_, tables) = tables_of(&out).unwrap();
        let name = &tables.iter().find(|(t, _)| t == b"name").unwrap().1;
        let count = usize::from(u16::from_be_bytes([name[2], name[3]]));
        let ids: Vec<u16> = (0..count)
            .map(|i| u16::from_be_bytes([name[6 + i * 12 + 6], name[6 + i * 12 + 7]]))
            .collect();
        assert_eq!(ids, vec![1, 256, 257]);
    }

    #[test]
    fn simplify_variation_regions_rewrites_hvar_store() {
        let regions = vec![vec![[0i16, 16384, 16384]], vec![[0i16, 16384, 16384]]];
        let store = variation::ItemVariationStore::build(
            &regions,
            &[variation::ItemData {
                item_count: 1,
                word_delta_count: 2,
                region_indices: vec![0, 1],
                delta_rows: vec![vec![10, 20]],
            }],
            Some(1),
        );
        let mut hvar = Vec::new();
        hvar.extend_from_slice(&1u16.to_be_bytes());
        hvar.extend_from_slice(&0u16.to_be_bytes());
        hvar.extend_from_slice(&20u32.to_be_bytes());
        for _ in 0..3 {
            hvar.extend_from_slice(&0u32.to_be_bytes());
        }
        hvar.extend_from_slice(&store);
        let f = font(&[(b"HVAR", hvar)]);
        let (out, dropped) = simplify_variation_regions(&f, 0.0).unwrap();
        assert_eq!(dropped, 1);
        let (_, tables) = tables_of(&out).unwrap();
        let hvar = &tables.iter().find(|(t, _)| t == b"HVAR").unwrap().1;
        let offset = u32::from_be_bytes([hvar[4], hvar[5], hvar[6], hvar[7]]) as usize;
        let store = variation::ItemVariationStore::parse(&hvar[offset..]).unwrap();
        assert_eq!(store.regions.len(), 1);
        assert_eq!(store.item_data[0].delta_rows, vec![vec![30]]);
        assert_eq!(store.item_data[0].region_indices, vec![0]);

        let (unchanged, dropped) = simplify_variation_regions(&out, 0.0).unwrap();
        assert_eq!(dropped, 0);
        assert_eq!(unchanged, out);
    }

    #[test]
    fn woff2_without_trailing_pad_is_accepted() {
        // A table-dropped WOFF2 whose last block is not padded to 4 bytes:
        // Ruby reads it, so subsetting must succeed too.
        let mut hhea = vec![0; 36];
        hhea[35] = 1;
        let mut w2 = None;
        for pad in 0..16usize {
            let sfnt = font(&[
                (b"cmap", cmap()),
                (b"head", head()),
                (b"maxp", maxp()),
                (b"hhea", hhea.clone()),
                (b"hmtx", vec![0; 4]),
                (b"glyf", vec![0; 12]),
                (b"loca", vec![0, 0, 0, 6]),
                (b"prep", vec![1; pad]),
            ]);
            let enc = crate::convert::woff2::encode_woff2_with_quality(&sfnt, Some(0), 1).unwrap();
            let mut cut = enc.clone();
            while cut.len() % 4 == 0 && cut.last() == Some(&0) {
                cut.pop();
            }
            if cut.len() % 4 != 0 && crate::woff::decode_woff2(&cut).is_err() {
                w2 = Some(cut);
                break;
            }
        }
        let w2 = w2.expect("an unpadded woff2");
        assert!(crate::woff::decode_woff2_ruby_padding(&w2).is_err());
        let out = subset(&w2, &[0], "web").expect("subset of an unpadded woff2");
        assert!(tables_of(&out).unwrap().1.iter().any(|(t, _)| t == b"glyf"));
    }
}

#[cfg(test)]
mod extended_tests {
    use super::tests::{err, simple_font, simple_glyph};
    use super::*;
    use crate::convert::tables_of;

    #[test]
    fn profiles_include_extended_and_variation_tables() {
        let web = profile_tables("web", true).unwrap();
        for tag in [
            "vhea", "vmtx", "kern", "BASE", "JSTF", "VORG", "MATH", "COLR", "CPAL", "SVG ", "sbix",
            "fvar", "STAT",
        ] {
            assert!(web.contains(&tag), "web missing {tag}");
        }
        let full = profile_tables("full", false).unwrap();
        for tag in [
            "MATH", "COLR", "CPAL", "SVG ", "sbix", "BASE", "JSTF", "VORG",
        ] {
            assert!(full.contains(&tag), "full missing {tag}");
        }
        let pdf = profile_tables("pdf", false).unwrap();
        assert!(pdf.contains(&"CFF2"));
        assert!(pdf.contains(&"STAT"));
        let err = profile_tables("bogus", false).unwrap_err();
        assert_eq!(
            err.message,
            "Invalid profile 'bogus'. Must be one of: pdf, web, minimal, full, custom"
        );
    }

    #[test]
    fn empty_cff2_fails_closed() {
        let mut g = simple_glyph(4);
        g.push(0);
        let mut t = tables_of(&simple_font(g, 10)).unwrap().1;
        t.push((*b"CFF2", Vec::new()));
        let f = write_font(&t, 0x0001_0000);
        let got = err(subset(&f, &[0], "web"));
        assert_eq!(
            got,
            (
                "Fontisan::SubsettingError".to_string(),
                "CFF2: table data is missing or empty".to_string()
            )
        );
    }

    #[test]
    fn malformed_cff2_fails_closed() {
        let mut g = simple_glyph(4);
        g.push(0);
        let mut t = tables_of(&simple_font(g, 10)).unwrap().1;
        t.push((*b"CFF2", vec![2, 0, 5, 0, 11]));
        let f = write_font(&t, 0x0001_0000);
        let got = err(subset(&f, &[0], "web"));
        assert_eq!(got.0, "Fontisan::SubsettingError");
        assert!(got.1.starts_with("CFF2: "), "{}", got.1);
    }

    #[test]
    fn axes_subset_requires_fvar() {
        let mut g = simple_glyph(4);
        g.push(0);
        let f = simple_font(g, 10);
        let e =
            subset_with_axes(&f, &[0], "web", true, &["wght".to_string()]).expect_err("no fvar");
        assert_eq!(e.class, "ArgumentError");
        assert_eq!(e.message, "Cannot subset axes: font has no fvar table");
    }

    #[test]
    fn post_v2_is_rebuilt_for_non_layout_profiles() {
        // Build a minimal valid two-glyph font with a version 2 post table
        // listing ".notdef" and "foo".
        let mut g = simple_glyph(4);
        g.push(0);
        let mut m = super::tests::maxp();
        m[4..6].copy_from_slice(&2u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[35] = 1;
        let f = super::tests::font(&[
            (b"cmap", super::tests::cmap()),
            (b"head", super::tests::head()),
            (b"maxp", m),
            (b"hhea", hhea),
            (b"hmtx", vec![0; 6]),
            (b"glyf", g),
            (b"loca", vec![0, 0, 0, 10, 0, 10]),
        ]);
        let mut t = tables_of(&f).unwrap().1;
        let mut post = vec![0u8; 32];
        post[0..4].copy_from_slice(&0x0002_0000u32.to_be_bytes());
        post.extend_from_slice(&2u16.to_be_bytes()); // numGlyphs
        post.extend_from_slice(&0u16.to_be_bytes()); // .notdef
        post.extend_from_slice(&258u16.to_be_bytes()); // custom 0
        post.extend_from_slice(&[3, b'f', b'o', b'o']);
        t.push((*b"post", post));
        let f = write_font(&t, 0x0001_0000);
        let out = subset(&f, &[0, 1], "minimal").expect("subset minimal");
        let (_, out_tables) = tables_of_lenient(&out).unwrap();
        let post = out_tables
            .iter()
            .find(|(t, _)| t == b"post")
            .map(|(_, d)| d)
            .expect("post present");
        assert_eq!(post.len(), 32 + 2 + 4 + 4);
        assert_eq!(
            u32::from_be_bytes(post[0..4].try_into().unwrap()),
            0x0002_0000
        );
        assert_eq!(&post[38..], &[3, b'f', b'o', b'o']);
    }
}
