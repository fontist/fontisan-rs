//! OpenType layout application: GSUB substitution and GPOS positioning over
//! a glyph run.
//!
//! The shaping layer is a pure function from the font's layout tables and a
//! glyph run to positioned glyphs:
//!
//! * script / language system selection with `DFLT` / `dflt` / `latn` fallback
//!   and default-LangSys fallback;
//! * feature selection (required + HarfBuzz's default Latin feature set + user
//!   enable/disable settings) and lookup ordering (ascending lookup index,
//!   `rvrn` in its own first stage);
//! * GSUB lookups 1-8 (single, multiple, alternate, ligature, context and
//!   chain-context formats 1-3, reverse chain single, extension) and GPOS
//!   lookups 1-9 (single, pair, cursive, mark-to-base, mark-to-ligature,
//!   mark-to-mark, context and chain-context, extension);
//! * lookup flags (`RightToLeft`, `IgnoreBaseGlyphs`, `IgnoreLigatures`,
//!   `IgnoreMarks`, `UseMarkFilteringSet`, `MarkAttachmentType`) against GDEF
//!   glyph classes, mark attachment classes and mark glyph sets;
//! * FeatureVariations (condition format 1) and GPOS variation data from the
//!   GDEF ItemVariationStore (ValueRecord device tables and Anchor format 3)
//!   at caller-supplied normalized variation coordinates, plus HVAR advance
//!   width deltas (and VVAR advance height deltas for vertical shaping).
//! * GDEF mark advance zeroing and mark / cursive attachment offset
//!   propagation, mirroring HarfBuzz's positioning finish.
//!
//! # Scope and limitations
//!
//! * The input is a glyph run, not text: Unicode normalization, bidi
//!   reordering, script itemization and default-ignorable handling are the
//!   caller's responsibility and are not performed here. Glyph order in the
//!   output matches the input order, except where contextual reordering is
//!   driven by the text layer between stages (Indic).
//! * Per-glyph feature masks and ordered lookup stages are available to the
//!   text layer's complex shapers (`plan`, `arabic`, `indic`, `aat`): a
//!   lookup only applies to glyphs whose mask carries its feature bit, and
//!   matching respects syllable boundaries for per-syllable GSUB lookups.
//! * Horizontal shaping by default (`y_advance` zero, base advances from
//!   `hmtx`). `ShapeOptions::vertical` shapes top to bottom: advances come from
//!   `vmtx` (negative `y_advance`), `x_advance` starts at zero and the caller
//!   enables the vertical features (`vert`, `vkrn`, `vpal`); the text layer
//!   [`text`] does this for you.
//! * Text-level shaping (UTF-8 clusters, bidi/script runs, ranged features,
//!   `locl` languages, presentation-ligature fallback, complex-script
//!   shaping — Arabic joining, mark reordering, Indic reordering, AAT
//!   `morx`/`kern`) lives in [`text`] over this glyph-run engine and the
//!   complex-script modules; see [`text`] for the documented limits.
//! * Hinting Device tables (formats 1-3, ppem-based) contribute zero; there is
//!   no ppem input. VariationIndex device tables (format 0x8000) are evaluated
//!   against the GDEF ItemVariationStore.
//! * FeatureVariations condition format 1 is supported; condition format 2
//!   (variable conditions) is treated as unmatched.
//! * Ligature component bookkeeping follows the common case (marks between
//!   ligature components receive the right component index); the full
//!   HarfBuzz cross-ligature id exclusion rules are not reproduced.
//! * Without GDEF glyph classes, glyph classes cannot be inferred from a
//!   glyph run (no Unicode general category), so mark zeroing and mark
//!   filtering are inactive; ligature results still carry a ligature class.
//!
//! Malformed tables are skipped (never panic or hang): every byte read is
//! bounds checked and every nested lookup, rule, scan and substitution is
//! charged against [`ShapeLimits`]; exceeding a limit returns
//! [`ShapeError::LimitExceeded`]. The default limits scale with the input
//! length through [`ShapeLimits::for_input`] (a base budget plus a per-input
//! allowance), so long runs shape without a fixed operation-budget failure.

mod aat;
mod arabic;
mod binary;
mod complex;
mod gpos;
mod gsub;
mod indic;
mod normalize;
mod plan;
mod text;
mod unicode_data;
mod varstore;

use std::ops::Range;

use super::font::Font;
use super::hmtx::HmtxAdvance;
use super::layout::Tag;
use binary::{GdefInfo, LayoutTableInfo, LookupInfo, LookupProps, Matcher};
use varstore::{MetricVariations, VarStore};

pub use binary::DEFAULT_FEATURES;
pub use text::{
    RangedFeature, ShapeContext, TextGlyph, feature, features_in, is_rtl, joined_at, joins_next,
    joins_prev, shape_text, shape_text_vertical, shape_text_vertical_with_options,
    shape_text_with_options,
};

/// A user feature setting (the last setting for a tag wins).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureSetting {
    pub tag: Tag,
    pub enabled: bool,
}

impl FeatureSetting {
    pub fn on(tag: Tag) -> Self {
        Self { tag, enabled: true }
    }
    pub fn off(tag: Tag) -> Self {
        Self {
            tag,
            enabled: false,
        }
    }
}

/// Bounded work limits for hostile layout tables. Exceeding any limit returns
/// [`ShapeError::LimitExceeded`] with deterministic output discarded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeLimits {
    /// Maximum number of glyphs in the run after GSUB expansion.
    pub max_glyphs: usize,
    /// Maximum number of glyph scans, subtable attempts, records and offset
    /// propagation steps.
    pub max_operations: usize,
    /// Maximum nested contextual-lookup recursion depth.
    pub max_nesting: usize,
    /// Maximum number of contextual lookup records executed in one shape call.
    pub max_records: usize,
    /// Maximum number of top-level lookups applied in one shape call.
    pub max_lookups: usize,
}

impl Default for ShapeLimits {
    fn default() -> Self {
        Self {
            max_glyphs: 65_536,
            max_operations: 1_000_000,
            max_nesting: 64,
            max_records: 100_000,
            max_lookups: 4_096,
        }
    }
}

impl ShapeLimits {
    /// Operation budget added per input unit for long runs.
    pub const OPERATIONS_PER_INPUT: usize = 512;
    /// Glyph budget added per input unit for long runs.
    pub const GLYPHS_PER_INPUT: usize = 2;
    /// Contextual record budget added per input unit for long runs.
    pub const RECORDS_PER_INPUT: usize = 64;

    /// The default work limits scaled for a run of `input_len` input units
    /// (glyphs for [`Font::shape_glyphs`], UTF-8 bytes for the text layer):
    /// the [`ShapeLimits::default`] base plus a per-input allowance, so long
    /// runs (>= 64 KB) shape without a fixed operation-budget failure while
    /// hostile tables stay bounded linearly in the input size.
    pub fn for_input(input_len: usize) -> Self {
        let base = Self::default();
        Self {
            max_glyphs: base
                .max_glyphs
                .saturating_add(input_len.saturating_mul(Self::GLYPHS_PER_INPUT)),
            max_operations: base
                .max_operations
                .saturating_add(input_len.saturating_mul(Self::OPERATIONS_PER_INPUT)),
            max_nesting: base.max_nesting,
            max_records: base
                .max_records
                .saturating_add(input_len.saturating_mul(Self::RECORDS_PER_INPUT)),
            max_lookups: base.max_lookups,
        }
    }
}

/// The limit that was exceeded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeLimit {
    Glyphs,
    Operations,
    Nesting,
    Records,
    Lookups,
}

impl ShapeLimit {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Glyphs => "glyph count limit exceeded",
            Self::Operations => "operation budget exceeded",
            Self::Nesting => "lookup nesting limit exceeded",
            Self::Records => "contextual lookup record limit exceeded",
            Self::Lookups => "lookup count limit exceeded",
        }
    }
}

/// Shaping failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShapeError {
    /// The font bytes could not be loaded (`shape_bytes` only).
    Font(super::Error),
    /// A glyph id in the input run is outside the 16-bit glyph id range.
    InvalidGlyph(u32),
    /// A configured work limit was exceeded (hostile or malformed tables).
    LimitExceeded(ShapeLimit),
}

impl std::fmt::Display for ShapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Font(e) => write!(f, "{e}"),
            Self::InvalidGlyph(g) => write!(f, "invalid glyph id {g} (glyph ids are 16-bit)"),
            Self::LimitExceeded(limit) => write!(f, "shaping aborted: {}", limit.as_str()),
        }
    }
}

impl std::error::Error for ShapeError {}

/// Which script, language system, features and lookups resolved for one table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShapeTableInfo {
    pub script: Option<Tag>,
    /// `None` means the default LangSys (or no LangSys at all).
    pub language: Option<Tag>,
    /// Feature tags applied, in resolution order.
    pub features: Vec<Tag>,
    /// Lookup indices in application order.
    pub lookups: Vec<u16>,
}

/// One positioned glyph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShapedGlyph {
    pub glyph_id: u16,
    /// Caller-provided source index.
    pub cluster: u32,
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
}

/// Input glyph with its source cluster index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeGlyphInput {
    pub glyph_id: u32,
    pub cluster: u32,
}

/// Shaped output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShapeResult {
    pub glyphs: Vec<ShapedGlyph>,
    pub gsub: ShapeTableInfo,
    pub gpos: ShapeTableInfo,
}

/// Shaping options.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapeOptions {
    /// OpenType script tag (e.g. `*b"latn"`). Falls back to `DFLT`, `dflt`,
    /// `latn` when absent.
    pub script: Option<Tag>,
    /// OpenType language system tag (e.g. `*b"ENG "`). Falls back to the
    /// script's default LangSys.
    pub language: Option<Tag>,
    /// User feature settings; the last setting for a tag wins.
    pub features: Vec<FeatureSetting>,
    /// Normalized variation coordinates in `fvar` axis order (`[-1, 1]`).
    /// `None` shapes at the default instance.
    pub variations: Option<Vec<f32>>,
    pub limits: ShapeLimits,
    /// Shape upright text top to bottom: advances come from `vmtx` (negative
    /// `y_advance`), `x_advance` starts at zero, and the caller enables the
    /// vertical features (`vert`, `vkrn`, `vpal`). Off by default (horizontal).
    pub vertical: bool,
}

impl ShapeOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_script(mut self, script: Tag) -> Self {
        self.script = Some(script);
        self
    }

    pub fn with_language(mut self, language: Tag) -> Self {
        self.language = Some(language);
        self
    }

    pub fn with_feature(mut self, tag: Tag, enabled: bool) -> Self {
        self.features.push(FeatureSetting { tag, enabled });
        self
    }

    pub fn with_variations(mut self, coords: Vec<f32>) -> Self {
        self.variations = Some(coords);
        self
    }

    pub fn with_limits(mut self, limits: ShapeLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Shape upright text top to bottom (vertical advances from `vmtx`).
    pub fn with_vertical(mut self, vertical: bool) -> Self {
        self.vertical = vertical;
        self
    }
}

impl Font<'_> {
    /// Normalize user-space variation coordinates in `fvar` axis order (axes
    /// left out take their default; values outside an axis's range clamp to
    /// it) to the normalized `[-1, 1]` coordinates [`ShapeOptions::variations`]
    /// takes, applying the `avar` segment map (and `avar` v2 deltas) when the
    /// font has one. Normalized values are F2DOT14 (16.14 fixed), as HarfBuzz
    /// and `fvar`/`avar` use them. Returns an empty vector for a static font.
    pub fn normalize_variations(&self, user: &[f32]) -> Vec<f32> {
        let Ok(Some(fvar)) = self.fvar() else {
            return Vec::new();
        };
        let avar = self.avar().ok().flatten();
        let fixed = |raw: i32| f64::from(raw) / 65536.0;
        let mut raw: Vec<i16> = fvar
            .axes
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let min = fixed(a.min_value_raw);
                let default = fixed(a.default_value_raw);
                let max = fixed(a.max_value_raw);
                let v = f64::from(user.get(i).copied().unwrap_or(default as f32))
                    .clamp(min.min(max), min.max(max));
                let n = if v < default {
                    (v - default) / (default - min)
                } else if v > default {
                    (v - default) / (max - default)
                } else {
                    0.0
                };
                ((n.clamp(-1.0, 1.0)) * 16384.0)
                    .round()
                    .clamp(-16384.0, 16384.0) as i16
            })
            .collect();
        if let Some(avar) = avar {
            for (i, segments) in avar.segment_maps.iter().enumerate() {
                if let Some(v) = raw.get_mut(i) {
                    *v = map_avar_segment(segments, *v);
                }
            }
            if avar.v2.is_some() {
                avar.apply_v2(&mut raw);
            }
        }
        raw.into_iter().map(|v| f32::from(v) / 16384.0).collect()
    }

    /// Shape a glyph run (clusters are the glyph indices) with the font's
    /// GSUB and GPOS tables. See the [module documentation](self) for scope.
    pub fn shape(&self, glyphs: &[u32], options: &ShapeOptions) -> Result<ShapeResult, ShapeError> {
        let inputs: Vec<ShapeGlyphInput> = glyphs
            .iter()
            .enumerate()
            .map(|(i, &glyph_id)| ShapeGlyphInput {
                glyph_id,
                cluster: i as u32,
            })
            .collect();
        self.shape_glyphs(&inputs, options)
    }

    /// Shape a glyph run carrying explicit cluster (source index) values.
    pub fn shape_glyphs(
        &self,
        inputs: &[ShapeGlyphInput],
        options: &ShapeOptions,
    ) -> Result<ShapeResult, ShapeError> {
        let mut shaper = build_shaper(self, inputs, options)?;
        let coords = shaper.coords.clone();
        let gsub_info = binary::resolve_layout(shaper.gsub, options, &coords, TableKind::Gsub);
        for &lookup in &gsub_info.lookups {
            shaper.apply_lookup_pass(TableKind::Gsub, lookup)?;
        }
        shaper.check_glyph_limit()?;
        shaper.init_advances();
        let gpos_info = binary::resolve_layout(shaper.gpos, options, &coords, TableKind::Gpos);
        for &lookup in &gpos_info.lookups {
            shaper.apply_lookup_pass(TableKind::Gpos, lookup)?;
        }
        shaper.finish()?;
        Ok(ShapeResult {
            glyphs: shaper.shaped_glyphs(),
            gsub: gsub_info,
            gpos: gpos_info,
        })
    }
}

/// Build the glyph-run shaper for `inputs` (shared by the simple and the
/// complex-script shaping paths).
fn build_shaper<'a>(
    font: &'a Font<'_>,
    inputs: &[ShapeGlyphInput],
    options: &ShapeOptions,
) -> Result<Shaper<'a>, ShapeError> {
    for g in inputs {
        if g.glyph_id > 0xFFFF {
            return Err(ShapeError::InvalidGlyph(g.glyph_id));
        }
    }
    let gdef_bytes = font.table_data("GDEF");
    let gdef = GdefInfo::parse(gdef_bytes);
    let var_store = gdef.var_store(gdef_bytes);
    let gsub = font.table_data("GSUB").filter(|d| !d.is_empty());
    let gpos = font.table_data("GPOS").filter(|d| !d.is_empty());
    let coords: Vec<i32> = options
        .variations
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|&c| (c.clamp(-1.0, 1.0) * 16384.0).round() as i32)
        .collect();
    let coords_nonzero = options
        .variations
        .as_deref()
        .is_some_and(|cs| cs.iter().any(|&c| c != 0.0));
    let hmtx = HmtxAdvance::for_font(font);
    let (hvar, vvar) = if coords_nonzero {
        (
            font.table_data("HVAR").and_then(MetricVariations::parse),
            font.table_data("VVAR").and_then(MetricVariations::parse),
        )
    } else {
        (None, None)
    };
    let limits = if options.limits == ShapeLimits::default() {
        ShapeLimits::for_input(inputs.len())
    } else {
        options.limits
    };
    let glyphs: Vec<Glyph> = inputs
        .iter()
        .map(|g| {
            let id = g.glyph_id as u16;
            Glyph::new(id, g.cluster, gdef.glyph_class(id))
        })
        .collect();
    let vertical = options
        .vertical
        .then(|| super::metrics::VerticalAdvances::new(font));
    let shaper = Shaper {
        glyphs,
        gdef,
        var_store,
        gsub,
        gpos,
        hmtx,
        vertical,
        hvar,
        vvar,
        coords,
        coords_nonzero,
        limits,
        ops: 0,
        records: 0,
        lookups_applied: 0,
        depth: 0,
        next_lig_id: 1,
        class_defs: Vec::new(),
        coverage_cache: [CoverageCacheEntry::default(); COVERAGE_CACHE_SIZE],
        lookup_mask: u32::MAX,
        per_syllable: false,
        match_syllable: 0,
        zero_marks: true,
        rtl: false,
    };
    if shaper.glyphs.len() > shaper.limits.max_glyphs {
        return Err(ShapeError::LimitExceeded(ShapeLimit::Glyphs));
    }
    Ok(shaper)
}

/// Shape a glyph run from raw font bytes (a single sfnt face).
pub fn shape_bytes(
    data: &[u8],
    glyphs: &[u32],
    options: &ShapeOptions,
) -> Result<ShapeResult, ShapeError> {
    let font = Font::from_bytes(data).map_err(ShapeError::Font)?;
    font.shape(glyphs, options)
}

const MAX_CONTEXT_LENGTH: usize = 64;
const ATTACH_MARK: u8 = 1;
const ATTACH_CURSIVE: u8 = 2;

/// Direct-mapped cache size for coverage lookups: `(coverage pointer, glyph)`
/// pairs repeat across lookups, subtables and repeated text, and a coverage
/// binary search is the hottest operation of a shape pass.
const COVERAGE_CACHE_SIZE: usize = 2048;

#[derive(Clone, Copy, Default)]
struct CoverageCacheEntry {
    cov: usize,
    glyph: u16,
    /// `0` = not covered, otherwise coverage index + 1.
    value: i32,
}

/// Matched input positions of a contextual lookup, on the stack: context
/// rules are capped at [`MAX_CONTEXT_LENGTH`] glyphs, so matching allocates
/// nothing.
struct ContextPositions {
    items: [usize; MAX_CONTEXT_LENGTH],
    len: usize,
}

impl ContextPositions {
    fn start(start: usize) -> Self {
        let mut items = [0usize; MAX_CONTEXT_LENGTH];
        items[0] = start;
        Self { items, len: 1 }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn push(&mut self, value: usize) {
        if self.len < MAX_CONTEXT_LENGTH {
            self.items[self.len] = value;
            self.len += 1;
        }
    }

    fn last(&self) -> Option<usize> {
        (self.len > 0).then(|| self.items[self.len - 1])
    }

    fn resize(&mut self, new_len: usize) {
        if new_len > MAX_CONTEXT_LENGTH {
            return;
        }
        for item in &mut self.items[self.len..new_len] {
            *item = 0;
        }
        self.len = new_len;
    }

    fn truncate(&mut self, new_len: usize) {
        self.len = self.len.min(new_len);
    }

    fn copy_within(&mut self, src: Range<usize>, dest: usize) {
        self.items.copy_within(src, dest);
    }

    fn slice_mut(&mut self, range: Range<usize>) -> &mut [usize] {
        &mut self.items[range]
    }
}

impl std::ops::Index<usize> for ContextPositions {
    type Output = usize;

    fn index(&self, index: usize) -> &usize {
        &self.items[index]
    }
}

impl std::ops::IndexMut<usize> for ContextPositions {
    fn index_mut(&mut self, index: usize) -> &mut usize {
        &mut self.items[index]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TableKind {
    Gsub,
    Gpos,
}

/// Internal glyph state during shaping.
#[derive(Clone, Copy)]
struct Glyph {
    id: u16,
    cluster: u32,
    /// 0 unclassified, 1 base, 2 ligature, 3 mark (props / fallback class).
    class: u8,
    lig_id: u32,
    lig_comp: u16,
    lig_num_comps: u16,
    multiplied: bool,
    /// A substitution produced this glyph (HarfBuzz's SUBSTITUTED).
    substituted: bool,
    /// A ligature produced this glyph (HarfBuzz's LIGATED).
    ligated: bool,
    /// Feature mask (GLOBAL_BIT / per-feature bits; all bits for the glyph-run
    /// engine without a plan).
    mask: u32,
    /// Safe to insert a tatweel before this glyph (Arabic joining).
    safe_tatweel: bool,
    /// Syllabic cluster id (Indic: serial << 4 | syllable kind; 0 = none).
    syllable: u8,
    /// Indic syllabic category and position (OpenType indic shaper codes).
    indic_cat: u8,
    indic_pos: u8,
    /// General category of the source character (HarfBuzz's numeric coding).
    gc: u8,
    x_advance: i32,
    y_advance: i32,
    x_offset: i32,
    y_offset: i32,
    /// Signed delta to the attached parent glyph index (0 = none).
    attach_chain: i32,
    /// 0 none, [`ATTACH_MARK`], [`ATTACH_CURSIVE`].
    attach_type: u8,
}

impl Glyph {
    fn new(id: u16, cluster: u32, class: u8) -> Self {
        Self {
            id,
            cluster,
            class,
            lig_id: 0,
            lig_comp: 0,
            lig_num_comps: 1,
            multiplied: false,
            substituted: false,
            ligated: false,
            mask: u32::MAX,
            safe_tatweel: false,
            syllable: 0,
            indic_cat: 0,
            indic_pos: 0,
            gc: 2,
            x_advance: 0,
            y_advance: 0,
            x_offset: 0,
            y_offset: 0,
            attach_chain: 0,
            attach_type: 0,
        }
    }
}

fn sat_add(a: i32, b: i32) -> i32 {
    a.saturating_add(b)
}

/// Resolve a lookup's subtable offset array once: `(subtype, bytes)` pairs
/// with extension lookups (GSUB 7 / GPOS 9) unwrapped, so the per-glyph scan
/// does not re-read the extension headers for every glyph.
fn resolve_lookup_subtables<'a>(kind: TableKind, lookup: &LookupInfo<'a>) -> Vec<(u16, &'a [u8])> {
    let extension = match kind {
        TableKind::Gsub => 7,
        TableKind::Gpos => 9,
    };
    let mut out = Vec::with_capacity(lookup.subtables.len() / 2);
    for chunk in lookup.subtables.chunks_exact(2) {
        let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
        if off == 0 {
            continue;
        }
        let Some(raw) = lookup.data.get(off..) else {
            continue;
        };
        let (subtype, sub) = if lookup.lookup_type == extension {
            if binary::u16_at(raw, 0) != Some(1) {
                continue;
            }
            let Some(ext_type) = binary::u16_at(raw, 2) else {
                continue;
            };
            if ext_type == 0 || ext_type == extension {
                continue;
            }
            let Some(ext_off) = binary::u32_at(raw, 4).map(|v| v as usize) else {
                continue;
            };
            let Some(actual) = raw.get(ext_off..) else {
                continue;
            };
            (ext_type, actual)
        } else {
            (lookup.lookup_type, raw)
        };
        out.push((subtype, sub));
    }
    out
}

/// The coverage table a subtable tests the current glyph against first, or
/// `None` when the subtable's shape cannot be read (which disables the
/// lookup's coverage gate).
fn subtable_first_coverage(kind: TableKind, subtype: u16, sub: &[u8]) -> Option<&[u8]> {
    let offset = match kind {
        TableKind::Gsub => match subtype {
            1..=4 | 8 => binary::u16_at(sub, 2)?,
            5 => match binary::u16_at(sub, 0)? {
                1 | 2 => binary::u16_at(sub, 2)?,
                3 => binary::u16_at(sub, 6)?,
                _ => return None,
            },
            6 => match binary::u16_at(sub, 0)? {
                1 | 2 => binary::u16_at(sub, 2)?,
                3 => {
                    let bt_count = usize::from(binary::u16_at(sub, 2)?);
                    let p = 6usize.checked_add(bt_count.checked_mul(2)?)?;
                    let in_count = binary::u16_at(sub, p - 2)?;
                    if in_count == 0 {
                        return None;
                    }
                    binary::u16_at(sub, p)?
                }
                _ => return None,
            },
            _ => return None,
        },
        TableKind::Gpos => match subtype {
            1..=4 | 6 => binary::u16_at(sub, 2)?,
            5 => binary::u16_at(sub, 2)?,
            7 => match binary::u16_at(sub, 0)? {
                1 | 2 => binary::u16_at(sub, 2)?,
                3 => binary::u16_at(sub, 6)?,
                _ => return None,
            },
            8 => match binary::u16_at(sub, 0)? {
                1 | 2 => binary::u16_at(sub, 2)?,
                3 => {
                    let bt_count = usize::from(binary::u16_at(sub, 2)?);
                    let p = 6usize.checked_add(bt_count.checked_mul(2)?)?;
                    let in_count = binary::u16_at(sub, p - 2)?;
                    if in_count == 0 {
                        return None;
                    }
                    binary::u16_at(sub, p)?
                }
                _ => return None,
            },
            _ => return None,
        },
    };
    if offset == 0 {
        return None;
    }
    sub.get(usize::from(offset)..)
}

/// Append the glyph ranges of a Coverage table to `out`; `None` when the
/// table is malformed.
fn collect_coverage_ranges(cov: &[u8], out: &mut Vec<(u16, u16)>) -> Option<()> {
    match binary::u16_at(cov, 0)? {
        1 => {
            let count = usize::from(binary::u16_at(cov, 2)?);
            let run = cov.get(4..4 + count.checked_mul(2)?)?;
            for chunk in run.chunks_exact(2) {
                let g = u16::from_be_bytes([chunk[0], chunk[1]]);
                out.push((g, g));
            }
        }
        2 => {
            let count = usize::from(binary::u16_at(cov, 2)?);
            let run = cov.get(4..4 + count.checked_mul(6)?)?;
            for chunk in run.chunks_exact(6) {
                out.push((
                    u16::from_be_bytes([chunk[0], chunk[1]]),
                    u16::from_be_bytes([chunk[2], chunk[3]]),
                ));
            }
        }
        _ => return None,
    }
    Some(())
}

/// Union of the subtables' first-coverage ranges: a glyph outside it cannot
/// match any subtable of the lookup, so the whole lookup scan skips it. `None`
/// when the lookup has one subtable (the subtable's own check suffices) or a
/// coverage cannot be read.
fn lookup_coverage_gate(kind: TableKind, subtables: &[(u16, &[u8])]) -> Option<Vec<(u16, u16)>> {
    if subtables.len() <= 1 {
        return None;
    }
    let mut ranges = Vec::new();
    for &(subtype, sub) in subtables {
        let cov = subtable_first_coverage(kind, subtype, sub)?;
        collect_coverage_ranges(cov, &mut ranges)?;
    }
    ranges.sort_unstable();
    let mut merged: Vec<(u16, u16)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if end < start {
            continue;
        }
        match merged.last_mut() {
            Some(last) if start <= last.1.saturating_add(1) => {
                last.1 = last.1.max(end);
            }
            _ => merged.push((start, end)),
        }
    }
    Some(merged)
}

/// Whether a sorted, merged range list contains `glyph`.
#[inline]
fn gate_contains(ranges: &[(u16, u16)], glyph: u16) -> bool {
    let i = ranges.partition_point(|&(start, _)| start <= glyph);
    i > 0 && glyph <= ranges[i - 1].1
}

fn sat_sub(a: i32, b: i32) -> i32 {
    a.saturating_sub(b)
}

/// Piecewise-linear `avar` version 1 segment map on F2DOT14 coordinates
/// (`hb_ot_avar` interpolates in float and rounds back to F2DOT14).
fn map_avar_segment(segments: &[(i16, i16)], v: i16) -> i16 {
    if let Some(&(_, to)) = segments.iter().find(|(from, _)| *from == v) {
        return to;
    }
    match segments.iter().position(|(from, _)| *from > v) {
        None | Some(0) => v,
        Some(i) => {
            let (f0, t0) = segments[i - 1];
            let (f1, t1) = segments[i];
            if f1 == f0 {
                t1
            } else {
                let t = f64::from(t0) + f64::from(t1 - t0) * f64::from(v - f0) / f64::from(f1 - f0);
                t.round().clamp(-32768.0, 32767.0) as i16
            }
        }
    }
}

/// HarfBuzz-style `roundf` on an anchor difference, clamped to an i32.
fn round_i32(v: f32) -> i32 {
    v.round() as i32
}

struct Shaper<'a> {
    glyphs: Vec<Glyph>,
    gdef: GdefInfo,
    var_store: Option<VarStore<'a>>,
    gsub: Option<&'a [u8]>,
    gpos: Option<&'a [u8]>,
    hmtx: Option<HmtxAdvance<'a>>,
    /// Vertical advances when shaping top to bottom (`vmtx`, else one em).
    vertical: Option<super::metrics::VerticalAdvances>,
    /// HVAR advance width deltas (when variation coordinates are active).
    hvar: Option<MetricVariations<'a>>,
    /// VVAR advance height deltas (when variation coordinates are active).
    vvar: Option<MetricVariations<'a>>,
    coords: Vec<i32>,
    coords_nonzero: bool,
    limits: ShapeLimits,
    ops: usize,
    records: usize,
    lookups_applied: usize,
    depth: usize,
    next_lig_id: u32,
    /// Parsed `ClassDef` tables keyed by `(subtable pointer, offset)`, shared
    /// by every glyph of the shape call instead of re-parsed per glyph.
    class_defs: Vec<((usize, u16), Option<super::gdef::ClassDef>)>,
    /// Direct-mapped coverage lookup cache (see [`COVERAGE_CACHE_SIZE`]).
    coverage_cache: [CoverageCacheEntry; COVERAGE_CACHE_SIZE],
    /// Current lookup's feature mask (all bits for the simple path).
    lookup_mask: u32,
    /// Whether the current lookup's matching is limited to one syllable.
    per_syllable: bool,
    /// Syllable id of the glyph a lookup started on (Indic per-syllable GSUB).
    match_syllable: u8,
    /// Zero GDEF mark advances after positioning (HarfBuzz's
    /// ZERO_WIDTH_MARKS_BY_GDEF_LATE; off for the Indic shaper).
    zero_marks: bool,
    /// The run is right-to-left (HarfBuzz's backward direction: attachment
    /// offsets propagate the other way).
    rtl: bool,
}

impl<'a> Shaper<'a> {
    fn table(&self, kind: TableKind) -> Option<&'a [u8]> {
        match kind {
            TableKind::Gsub => self.gsub,
            TableKind::Gpos => self.gpos,
        }
    }

    fn spend(&mut self, n: usize) -> Result<(), ShapeError> {
        self.ops = self.ops.saturating_add(n);
        if self.ops > self.limits.max_operations {
            return Err(ShapeError::LimitExceeded(ShapeLimit::Operations));
        }
        Ok(())
    }

    fn check_glyph_limit(&self) -> Result<(), ShapeError> {
        if self.glyphs.len() > self.limits.max_glyphs {
            Err(ShapeError::LimitExceeded(ShapeLimit::Glyphs))
        } else {
            Ok(())
        }
    }

    /// Internal glyph class for a glyph id after a substitution: GDEF's class
    /// when the font has a GlyphClassDef, else the caller's fallback guess.
    fn class_for(&self, id: u16, fallback: u8) -> u8 {
        if self.gdef.has_glyph_classes() {
            self.gdef.glyph_class(id)
        } else {
            fallback
        }
    }

    /// `binary::class_def_at` + `binary::class_of` cached across glyphs:
    /// `None` when the table is malformed (`Err` from `class_def_at`).
    fn class_of_cached(&mut self, base: &'a [u8], offset: u16, glyph: u16) -> Option<u16> {
        let key = (base.as_ptr() as usize, offset);
        if let Some((_, parsed)) = self.class_defs.iter().find(|(k, _)| *k == key) {
            return Some(binary::class_of(parsed.as_ref(), glyph));
        }
        let parsed = binary::class_def_at(base, offset).ok()?;
        let class = binary::class_of(parsed.as_ref(), glyph);
        self.class_defs.push((key, parsed));
        Some(class)
    }

    /// `binary::coverage_index` cached by `(coverage slice pointer, glyph)` in
    /// a direct-mapped table.
    fn coverage_index_slice(&mut self, cov: &[u8], glyph: u16) -> Option<usize> {
        let ptr = cov.as_ptr() as usize;
        let slot = ((ptr >> 3).wrapping_mul(0x9E37_79B1)
            ^ usize::from(glyph).wrapping_mul(0x85EB_CA6B))
            & (COVERAGE_CACHE_SIZE - 1);
        let entry = self.coverage_cache[slot];
        if entry.cov == ptr && entry.glyph == glyph {
            return (entry.value != 0).then(|| (entry.value - 1) as usize);
        }
        let result = binary::coverage_index(cov, glyph);
        self.coverage_cache[slot] = CoverageCacheEntry {
            cov: ptr,
            glyph,
            value: result.map_or(0, |i| i as i32 + 1),
        };
        result
    }

    /// `binary::coverage_index_at` through the coverage cache.
    fn coverage_index_at(&mut self, base: &[u8], offset: u16, glyph: u16) -> Option<usize> {
        if offset == 0 {
            return None;
        }
        let cov = base.get(usize::from(offset)..)?;
        self.coverage_index_slice(cov, glyph)
    }

    /// `Matcher::matches` through the coverage cache.
    fn matcher_matches(&mut self, matcher: &Matcher<'_>, glyph: u16) -> bool {
        match matcher {
            Matcher::Glyph(want) => *want == glyph,
            Matcher::Class(def, want) => binary::class_of(*def, glyph) == *want,
            Matcher::Coverage(cov) => self.coverage_index_slice(cov, glyph).is_some(),
        }
    }

    /// Replace the glyph id at `pos`, preserving cluster, ligature props and
    /// position fields.
    fn replace_glyph_keep_props(&mut self, pos: usize, id: u16, fallback_class: u8) {
        let class = self.class_for(id, fallback_class);
        let glyph = &mut self.glyphs[pos];
        glyph.id = id;
        glyph.class = class;
        glyph.substituted = true;
    }

    /// The shaped glyphs without layout table info.
    fn shaped_glyphs(&self) -> Vec<ShapedGlyph> {
        self.glyphs
            .iter()
            .map(|g| ShapedGlyph {
                glyph_id: g.id,
                cluster: g.cluster,
                x_advance: g.x_advance,
                y_advance: g.y_advance,
                x_offset: g.x_offset,
                y_offset: g.y_offset,
            })
            .collect()
    }

    /// Apply one lookup with an explicit feature mask and per-syllable flag
    /// (the planned complex-script path).
    fn apply_lookup_masked(
        &mut self,
        kind: TableKind,
        lookup_index: u16,
        mask: u32,
        per_syllable: bool,
    ) -> Result<(), ShapeError> {
        let (old_mask, old_per) = (self.lookup_mask, self.per_syllable);
        self.lookup_mask = mask;
        // HarfBuzz limits per-syllable matching to GSUB lookups.
        self.per_syllable = per_syllable && matches!(kind, TableKind::Gsub);
        let result = self.apply_lookup_pass(kind, lookup_index);
        self.lookup_mask = old_mask;
        self.per_syllable = old_per;
        result
    }

    /// Whether the glyph at `idx` is skipped while matching under `props`.
    fn is_skippable(&self, idx: usize, props: LookupProps) -> bool {
        let glyph = &self.glyphs[idx];
        binary::glyph_skipped(&self.gdef, glyph.id, glyph.class, props)
    }

    fn init_advances(&mut self) {
        if let Some(vertical) = &self.vertical {
            // Vertical text advances down the line (negative y, HarfBuzz's y-up
            // sign); HarfBuzz subtracts the origin from the offsets and the
            // caller adds it back, so offsets stay GPOS deltas.
            for glyph in &mut self.glyphs {
                glyph.x_advance = 0;
                let mut advance = -(vertical.advance(u32::from(glyph.id)).round() as i32);
                if let Some(vvar) = &self.vvar {
                    advance = sat_sub(advance, vvar.advance_delta(glyph.id, &self.coords));
                }
                glyph.y_advance = advance;
            }
        } else if let Some(hmtx) = &self.hmtx {
            for glyph in &mut self.glyphs {
                let mut advance = hmtx
                    .advance_width(u32::from(glyph.id))
                    .map(i32::from)
                    .unwrap_or(0);
                if let Some(hvar) = &self.hvar {
                    advance = sat_add(advance, hvar.advance_delta(glyph.id, &self.coords));
                }
                glyph.x_advance = advance;
                glyph.y_advance = 0;
            }
        }
    }

    /// Apply one top-level lookup over the whole run.
    fn apply_lookup_pass(&mut self, kind: TableKind, lookup_index: u16) -> Result<(), ShapeError> {
        if self.lookup_mask == 0 {
            return Ok(());
        }
        self.lookups_applied += 1;
        if self.lookups_applied > self.limits.max_lookups {
            return Err(ShapeError::LimitExceeded(ShapeLimit::Lookups));
        }
        let Some(layout) = self.table(kind) else {
            return Ok(());
        };
        let Some(header) = LayoutTableInfo::parse(layout) else {
            return Ok(());
        };
        let Some(lookup) = binary::parse_lookup(layout, header.lookup_list_offset, lookup_index)
        else {
            return Ok(());
        };
        let props = LookupProps::new(lookup.flag, lookup.mark_filtering_set, &self.gdef);
        let subtables = resolve_lookup_subtables(kind, &lookup);
        // The union coverage gate costs one sort per lookup; it pays off on
        // long runs, not on a short one where the whole scan is a few dozen
        // glyphs.
        let gate = if self.glyphs.len() >= 128 {
            lookup_coverage_gate(kind, &subtables)
        } else {
            None
        };
        let skip = props.skips_glyphs();
        let mask = self.lookup_mask;
        if self.is_reverse_lookup(kind, &lookup) {
            let mut i = self.glyphs.len();
            while i > 0 {
                i -= 1;
                self.spend(1)?;
                if (skip && self.is_skippable(i, props)) || self.glyphs[i].mask & mask == 0 {
                    continue;
                }
                if gate
                    .as_ref()
                    .is_some_and(|g| !gate_contains(g, self.glyphs[i].id))
                {
                    continue;
                }
                let _ = self.try_resolved_at(kind, &subtables, props, i)?;
            }
            return Ok(());
        }
        let mut i = 0usize;
        while i < self.glyphs.len() {
            self.spend(1)?;
            if (skip && self.is_skippable(i, props)) || self.glyphs[i].mask & mask == 0 {
                i += 1;
                continue;
            }
            if gate
                .as_ref()
                .is_some_and(|g| !gate_contains(g, self.glyphs[i].id))
            {
                i += 1;
                self.spend(1)?;
                continue;
            }
            match self.try_resolved_at(kind, &subtables, props, i)? {
                Some(next) => i = next.min(self.glyphs.len()),
                None => i += 1,
            }
            self.spend(1)?;
        }
        Ok(())
    }

    /// GSUB reverse chaining (type 8, or an extension wrapping it) is applied
    /// backwards, in place.
    fn is_reverse_lookup(&self, kind: TableKind, lookup: &LookupInfo<'_>) -> bool {
        if kind != TableKind::Gsub {
            return false;
        }
        if lookup.lookup_type == 8 {
            return true;
        }
        if lookup.lookup_type == 7 {
            if let Some(chunk) = lookup.subtables.get(0..2) {
                let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
                if let Some(raw) = lookup.data.get(off..) {
                    if binary::u16_at(raw, 0) == Some(1) {
                        return binary::u16_at(raw, 2) == Some(8);
                    }
                }
            }
        }
        false
    }

    fn try_resolved_at(
        &mut self,
        kind: TableKind,
        subtables: &[(u16, &'a [u8])],
        props: LookupProps,
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        self.match_syllable = self.glyphs.get(pos).map(|g| g.syllable).unwrap_or(0);
        for &(subtype, sub) in subtables {
            self.spend(1)?;
            if let Some(next) = self.apply_subtable(kind, subtype, sub, props, pos)? {
                return Ok(Some(next));
            }
        }
        Ok(None)
    }

    fn apply_subtable(
        &mut self,
        kind: TableKind,
        subtype: u16,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
    ) -> Result<Option<usize>, ShapeError> {
        match kind {
            TableKind::Gsub => self.apply_gsub_subtable(subtype, sub, props, pos),
            TableKind::Gpos => self.apply_gpos_subtable(subtype, sub, props, pos),
        }
    }

    /// Apply a single nested lookup at `pos` (contextual lookup records).
    fn apply_nested_lookup(
        &mut self,
        kind: TableKind,
        lookup_index: u16,
        pos: usize,
    ) -> Result<bool, ShapeError> {
        if self.depth >= self.limits.max_nesting {
            return Err(ShapeError::LimitExceeded(ShapeLimit::Nesting));
        }
        let Some(layout) = self.table(kind) else {
            return Ok(false);
        };
        let Some(header) = LayoutTableInfo::parse(layout) else {
            return Ok(false);
        };
        let Some(lookup) = binary::parse_lookup(layout, header.lookup_list_offset, lookup_index)
        else {
            return Ok(false);
        };
        let props = LookupProps::new(lookup.flag, lookup.mark_filtering_set, &self.gdef);
        let subtables = resolve_lookup_subtables(kind, &lookup);
        let saved_syllable = self.match_syllable;
        self.depth += 1;
        let result = self.try_resolved_at(kind, &subtables, props, pos);
        self.depth -= 1;
        self.match_syllable = saved_syllable;
        Ok(result?.is_some())
    }

    /// The next glyph after `from` that is not skipped under `props`.
    fn next_accepted(
        &mut self,
        from: usize,
        props: LookupProps,
    ) -> Result<Option<usize>, ShapeError> {
        let mut i = from + 1;
        while i < self.glyphs.len() {
            self.spend(1)?;
            if !self.is_skippable(i, props) {
                return Ok(Some(i));
            }
            i += 1;
        }
        Ok(None)
    }

    /// The nearest glyph before `pos` that is not skipped under `props`.
    fn prev_accepted(
        &mut self,
        pos: usize,
        props: LookupProps,
    ) -> Result<Option<usize>, ShapeError> {
        let mut i = pos;
        while i > 0 {
            i -= 1;
            self.spend(1)?;
            if !self.is_skippable(i, props) {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    /// Whether a glyph is a barrier to the current lookup's matching: wrong
    /// syllable (per-syllable GSUB) or, for input glyphs, wrong feature mask.
    fn matching_blocked(&self, idx: usize, context: bool) -> bool {
        let glyph = &self.glyphs[idx];
        if self.per_syllable && self.match_syllable != 0 && glyph.syllable != self.match_syllable {
            return true;
        }
        !context && glyph.mask & self.lookup_mask == 0
    }

    fn next_matching(
        &mut self,
        from: usize,
        props: LookupProps,
        matcher: &Matcher<'_>,
        context: bool,
    ) -> Result<Option<usize>, ShapeError> {
        let mut i = from + 1;
        while i < self.glyphs.len() {
            self.spend(1)?;
            if self.is_skippable(i, props) {
                i += 1;
                continue;
            }
            if self.matching_blocked(i, context) {
                return Ok(None);
            }
            let id = self.glyphs[i].id;
            return Ok(if self.matcher_matches(matcher, id) {
                Some(i)
            } else {
                None
            });
        }
        Ok(None)
    }

    fn prev_matching(
        &mut self,
        before: usize,
        props: LookupProps,
        matcher: &Matcher<'_>,
        context: bool,
    ) -> Result<Option<usize>, ShapeError> {
        let mut i = before;
        while i > 0 {
            i -= 1;
            self.spend(1)?;
            if self.is_skippable(i, props) {
                continue;
            }
            if self.matching_blocked(i, context) {
                return Ok(None);
            }
            let id = self.glyphs[i].id;
            return Ok(if self.matcher_matches(matcher, id) {
                Some(i)
            } else {
                None
            });
        }
        Ok(None)
    }

    /// Match `values` after `start`; returns the matched absolute indices
    /// including `start` as index 0.
    fn match_input_values(
        &mut self,
        start: usize,
        props: LookupProps,
        values: &[Matcher<'_>],
    ) -> Result<Option<ContextPositions>, ShapeError> {
        let mut positions = ContextPositions::start(start);
        let mut cursor = start;
        for matcher in values {
            let Some(idx) = self.next_matching(cursor, props, matcher, false)? else {
                return Ok(None);
            };
            if positions.len() >= MAX_CONTEXT_LENGTH {
                return Ok(None);
            }
            positions.push(idx);
            cursor = idx;
        }
        Ok(Some(positions))
    }

    fn match_backtrack(
        &mut self,
        pos: usize,
        props: LookupProps,
        values: &[Matcher<'_>],
    ) -> Result<bool, ShapeError> {
        let mut cursor = pos;
        for matcher in values {
            let Some(idx) = self.prev_matching(cursor, props, matcher, true)? else {
                return Ok(false);
            };
            cursor = idx;
        }
        Ok(true)
    }

    fn match_lookahead(
        &mut self,
        last_input: usize,
        props: LookupProps,
        values: &[Matcher<'_>],
    ) -> Result<bool, ShapeError> {
        let mut cursor = last_input;
        for matcher in values {
            let Some(idx) = self.next_matching(cursor, props, matcher, true)? else {
                return Ok(false);
            };
            cursor = idx;
        }
        Ok(true)
    }

    /// Execute contextual lookup records against matched input positions,
    /// returning the index at which the top-level scan continues.
    fn apply_context_records(
        &mut self,
        kind: TableKind,
        positions: &mut ContextPositions,
        records: &[u8],
        match_end: usize,
    ) -> Result<usize, ShapeError> {
        let mut end = match_end;
        let mut count = positions.len();
        for rec in records.chunks_exact(4) {
            self.spend(1)?;
            self.records += 1;
            if self.records > self.limits.max_records {
                return Err(ShapeError::LimitExceeded(ShapeLimit::Records));
            }
            let seq = usize::from(u16::from_be_bytes([rec[0], rec[1]]));
            let lookup_index = u16::from_be_bytes([rec[2], rec[3]]);
            if seq >= count {
                continue;
            }
            let target = positions[seq];
            if target >= self.glyphs.len() {
                continue;
            }
            let old_len = self.glyphs.len();
            let applied = self.apply_nested_lookup(kind, lookup_index, target)?;
            if !applied {
                continue;
            }
            let new_len = self.glyphs.len();
            let mut delta = new_len as isize - old_len as isize;
            if delta == 0 {
                continue;
            }
            // HarfBuzz apply_lookup: move `end`, clamp it to the recursed
            // position, then shift / extend the matched positions.
            end = (end as isize + delta).max(0) as usize;
            if (end as isize) < positions[seq] as isize {
                delta += positions[seq] as isize - end as isize;
                end = positions[seq];
            }
            let next = seq + 1;
            if delta > 0 {
                let grow = delta as usize;
                if count + grow > MAX_CONTEXT_LENGTH {
                    break;
                }
                positions.resize(count + grow);
                positions.copy_within(next..count, next + grow);
                for j in next..next + grow {
                    positions[j] = positions[j - 1] + 1;
                }
                for p in positions.slice_mut((next + grow)..(count + grow)) {
                    *p = (*p as isize + delta) as usize;
                }
                count += grow;
            } else {
                // delta is negative; new count cannot drop below `next`.
                let min_delta = next as isize - count as isize;
                if delta < min_delta {
                    delta = min_delta;
                }
                let new_count = (count as isize + delta) as usize;
                let src_next = (next as isize - delta) as usize;
                if src_next < count && next < new_count {
                    positions.copy_within(src_next..count, next);
                }
                for p in positions.slice_mut(next..new_count) {
                    *p = (*p as isize + delta) as usize;
                }
                positions.truncate(new_count);
                count = new_count;
            }
        }
        Ok(end)
    }

    /// Shared contextual / chained-contextual lookup application (GSUB 5/6,
    /// GPOS 7/8), formats 1-3.
    fn apply_context_subtable(
        &mut self,
        kind: TableKind,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
        chain: bool,
    ) -> Result<Option<usize>, ShapeError> {
        let Some(format) = binary::u16_at(sub, 0) else {
            return Ok(None);
        };
        if chain {
            match format {
                1 => self.context_chain_format1(sub, props, pos, kind),
                2 => self.context_chain_format2(sub, props, pos, kind),
                3 => self.context_chain_format3(sub, props, pos, kind),
                _ => Ok(None),
            }
        } else {
            match format {
                1 => self.context_format1(sub, props, pos, kind),
                2 => self.context_format2(sub, props, pos, kind),
                3 => self.context_format3(sub, props, pos, kind),
                _ => Ok(None),
            }
        }
    }

    fn context_format1(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
        kind: TableKind,
    ) -> Result<Option<usize>, ShapeError> {
        let (Some(cov_off), Some(set_count)) = (
            binary::u16_at(sub, 2),
            binary::u16_at(sub, 4).map(usize::from),
        ) else {
            return Ok(None);
        };
        let cur = self.glyphs[pos].id;
        let Some(index) = self.coverage_index_at(sub, cov_off, cur) else {
            return Ok(None);
        };
        if index >= set_count {
            return Ok(None);
        }
        let Some(offset_bytes) = sub.get(6 + index * 2..6 + index * 2 + 2) else {
            return Ok(None);
        };
        let set_off = usize::from(u16::from_be_bytes([offset_bytes[0], offset_bytes[1]]));
        if set_off == 0 {
            return Ok(None);
        }
        let Some(rule_set) = sub.get(set_off..) else {
            return Ok(None);
        };
        let Some(rule_count) = binary::u16_at(rule_set, 0).map(usize::from) else {
            return Ok(None);
        };
        let Some(rule_offsets) = rule_set.get(2..2 + rule_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        for chunk in rule_offsets.chunks_exact(2) {
            self.spend(1)?;
            let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
            if off == 0 {
                continue;
            }
            let Some(rule) = rule_set.get(off..) else {
                continue;
            };
            let (Some(glyph_count), Some(subst_count)) = (
                binary::u16_at(rule, 0).map(usize::from),
                binary::u16_at(rule, 2).map(usize::from),
            ) else {
                continue;
            };
            if glyph_count == 0 || glyph_count > MAX_CONTEXT_LENGTH {
                continue;
            }
            let Some(input_bytes) = rule.get(4..4 + (glyph_count - 1) * 2) else {
                continue;
            };
            let Some(records) = rule.get(4 + (glyph_count - 1) * 2..) else {
                continue;
            };
            let Some(records) = records.get(..subst_count * 4) else {
                continue;
            };
            let mut values = [Matcher::Glyph(0); MAX_CONTEXT_LENGTH];
            let mut value_count = 0usize;
            for c in input_bytes.chunks_exact(2) {
                values[value_count] = Matcher::Glyph(u16::from_be_bytes([c[0], c[1]]));
                value_count += 1;
            }
            if let Some(mut positions) =
                self.match_input_values(pos, props, &values[..value_count])?
            {
                let match_end = positions.last().unwrap_or(pos) + 1;
                let end = self.apply_context_records(kind, &mut positions, records, match_end)?;
                return Ok(Some(end));
            }
        }
        Ok(None)
    }

    fn context_format2(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
        kind: TableKind,
    ) -> Result<Option<usize>, ShapeError> {
        let (Some(cov_off), Some(class_def_off), Some(set_count)) = (
            binary::u16_at(sub, 2),
            binary::u16_at(sub, 4),
            binary::u16_at(sub, 6).map(usize::from),
        ) else {
            return Ok(None);
        };
        let cur = self.glyphs[pos].id;
        if self.coverage_index_at(sub, cov_off, cur).is_none() {
            return Ok(None);
        }
        let Ok(class_def) = binary::class_def_at(sub, class_def_off) else {
            return Ok(None);
        };
        let class = usize::from(binary::class_of(class_def.as_ref(), cur));
        if class >= set_count {
            return Ok(None);
        }
        let Some(offset_bytes) = sub.get(8 + class * 2..8 + class * 2 + 2) else {
            return Ok(None);
        };
        let set_off = usize::from(u16::from_be_bytes([offset_bytes[0], offset_bytes[1]]));
        if set_off == 0 {
            return Ok(None);
        }
        let Some(rule_set) = sub.get(set_off..) else {
            return Ok(None);
        };
        let Some(rule_count) = binary::u16_at(rule_set, 0).map(usize::from) else {
            return Ok(None);
        };
        let Some(rule_offsets) = rule_set.get(2..2 + rule_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        for chunk in rule_offsets.chunks_exact(2) {
            self.spend(1)?;
            let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
            if off == 0 {
                continue;
            }
            let Some(rule) = rule_set.get(off..) else {
                continue;
            };
            let (Some(glyph_count), Some(subst_count)) = (
                binary::u16_at(rule, 0).map(usize::from),
                binary::u16_at(rule, 2).map(usize::from),
            ) else {
                continue;
            };
            if glyph_count == 0 || glyph_count > MAX_CONTEXT_LENGTH {
                continue;
            }
            let Some(input_bytes) = rule.get(4..4 + (glyph_count - 1) * 2) else {
                continue;
            };
            let Some(records) = rule.get(4 + (glyph_count - 1) * 2..) else {
                continue;
            };
            let Some(records) = records.get(..subst_count * 4) else {
                continue;
            };
            let mut values = [Matcher::Glyph(0); MAX_CONTEXT_LENGTH];
            let mut value_count = 0usize;
            for c in input_bytes.chunks_exact(2) {
                values[value_count] =
                    Matcher::Class(class_def.as_ref(), u16::from_be_bytes([c[0], c[1]]));
                value_count += 1;
            }
            if let Some(mut positions) =
                self.match_input_values(pos, props, &values[..value_count])?
            {
                let match_end = positions.last().unwrap_or(pos) + 1;
                let end = self.apply_context_records(kind, &mut positions, records, match_end)?;
                return Ok(Some(end));
            }
        }
        Ok(None)
    }

    fn context_format3(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
        kind: TableKind,
    ) -> Result<Option<usize>, ShapeError> {
        let (Some(glyph_count), Some(subst_count)) = (
            binary::u16_at(sub, 2).map(usize::from),
            binary::u16_at(sub, 4).map(usize::from),
        ) else {
            return Ok(None);
        };
        if glyph_count == 0 || glyph_count > MAX_CONTEXT_LENGTH {
            return Ok(None);
        }
        let Some(cov_offsets) = sub.get(6..6 + glyph_count * 2) else {
            return Ok(None);
        };
        let cur = self.glyphs[pos].id;
        let first_off = u16::from_be_bytes([cov_offsets[0], cov_offsets[1]]);
        if self.coverage_index_at(sub, first_off, cur).is_none() {
            return Ok(None);
        }
        let mut values = [Matcher::Glyph(0); MAX_CONTEXT_LENGTH];
        let mut value_count = 0usize;
        for chunk in cov_offsets[2..].chunks_exact(2) {
            let off = u16::from_be_bytes([chunk[0], chunk[1]]);
            let Some(cov) = binary::coverage_slice(sub, off) else {
                return Ok(None);
            };
            values[value_count] = Matcher::Coverage(cov);
            value_count += 1;
        }
        let records_off = 6 + glyph_count * 2;
        let Some(records) = sub.get(records_off..records_off + subst_count * 4) else {
            return Ok(None);
        };
        if let Some(mut positions) = self.match_input_values(pos, props, &values[..value_count])? {
            let match_end = positions.last().unwrap_or(pos) + 1;
            let end = self.apply_context_records(kind, &mut positions, records, match_end)?;
            return Ok(Some(end));
        }
        Ok(None)
    }

    fn context_chain_format1(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
        kind: TableKind,
    ) -> Result<Option<usize>, ShapeError> {
        let (Some(cov_off), Some(set_count)) = (
            binary::u16_at(sub, 2),
            binary::u16_at(sub, 4).map(usize::from),
        ) else {
            return Ok(None);
        };
        let cur = self.glyphs[pos].id;
        let Some(index) = self.coverage_index_at(sub, cov_off, cur) else {
            return Ok(None);
        };
        if index >= set_count {
            return Ok(None);
        }
        let Some(offset_bytes) = sub.get(6 + index * 2..6 + index * 2 + 2) else {
            return Ok(None);
        };
        let set_off = usize::from(u16::from_be_bytes([offset_bytes[0], offset_bytes[1]]));
        if set_off == 0 {
            return Ok(None);
        }
        let Some(rule_set) = sub.get(set_off..) else {
            return Ok(None);
        };
        let Some(rule_count) = binary::u16_at(rule_set, 0).map(usize::from) else {
            return Ok(None);
        };
        let Some(rule_offsets) = rule_set.get(2..2 + rule_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        for chunk in rule_offsets.chunks_exact(2) {
            self.spend(1)?;
            let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
            if off == 0 {
                continue;
            }
            let Some(rule) = rule_set.get(off..) else {
                continue;
            };
            let Some(rule) = ChainRuleView::parse(rule, ChainRuleKind::Glyph) else {
                continue;
            };
            if let Some(end) = self.apply_chain_rule(kind, props, pos, &rule)? {
                return Ok(Some(end));
            }
        }
        Ok(None)
    }

    fn context_chain_format2(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
        kind: TableKind,
    ) -> Result<Option<usize>, ShapeError> {
        let (Some(cov_off), Some(bt_cd), Some(in_cd), Some(la_cd), Some(set_count)) = (
            binary::u16_at(sub, 2),
            binary::u16_at(sub, 4),
            binary::u16_at(sub, 6),
            binary::u16_at(sub, 8),
            binary::u16_at(sub, 10).map(usize::from),
        ) else {
            return Ok(None);
        };
        let cur = self.glyphs[pos].id;
        if self.coverage_index_at(sub, cov_off, cur).is_none() {
            return Ok(None);
        }
        let (Ok(bt_def), Ok(in_def), Ok(la_def)) = (
            binary::class_def_at(sub, bt_cd),
            binary::class_def_at(sub, in_cd),
            binary::class_def_at(sub, la_cd),
        ) else {
            return Ok(None);
        };
        let class = usize::from(binary::class_of(in_def.as_ref(), cur));
        if class >= set_count {
            return Ok(None);
        }
        let Some(offset_bytes) = sub.get(12 + class * 2..12 + class * 2 + 2) else {
            return Ok(None);
        };
        let set_off = usize::from(u16::from_be_bytes([offset_bytes[0], offset_bytes[1]]));
        if set_off == 0 {
            return Ok(None);
        }
        let Some(rule_set) = sub.get(set_off..) else {
            return Ok(None);
        };
        let Some(rule_count) = binary::u16_at(rule_set, 0).map(usize::from) else {
            return Ok(None);
        };
        let Some(rule_offsets) = rule_set.get(2..2 + rule_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        for chunk in rule_offsets.chunks_exact(2) {
            self.spend(1)?;
            let off = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
            if off == 0 {
                continue;
            }
            let Some(rule) = rule_set.get(off..) else {
                continue;
            };
            let Some(rule) = ChainRuleView::parse(
                rule,
                ChainRuleKind::Class {
                    backtrack: bt_def.as_ref(),
                    input: in_def.as_ref(),
                    lookahead: la_def.as_ref(),
                },
            ) else {
                continue;
            };
            if let Some(end) = self.apply_chain_rule(kind, props, pos, &rule)? {
                return Ok(Some(end));
            }
        }
        Ok(None)
    }

    fn context_chain_format3(
        &mut self,
        sub: &'a [u8],
        props: LookupProps,
        pos: usize,
        kind: TableKind,
    ) -> Result<Option<usize>, ShapeError> {
        let mut p = 2usize;
        let Some(bt_count) = binary::u16_at(sub, p).map(usize::from) else {
            return Ok(None);
        };
        p += 2;
        let Some(bt_offsets) = sub.get(p..p + bt_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        p += bt_count * 2;
        let Some(in_count) = binary::u16_at(sub, p).map(usize::from) else {
            return Ok(None);
        };
        p += 2;
        if in_count == 0 || in_count > MAX_CONTEXT_LENGTH {
            return Ok(None);
        }
        let Some(in_offsets) = sub.get(p..p + in_count * 2) else {
            return Ok(None);
        };
        p += in_count * 2;
        let Some(la_count) = binary::u16_at(sub, p).map(usize::from) else {
            return Ok(None);
        };
        p += 2;
        let Some(la_offsets) = sub.get(p..p + la_count.checked_mul(2).unwrap_or(0)) else {
            return Ok(None);
        };
        p += la_count * 2;
        let Some(record_count) = binary::u16_at(sub, p).map(usize::from) else {
            return Ok(None);
        };
        p += 2;
        let Some(records) = sub.get(p..p + record_count.checked_mul(4).unwrap_or(0)) else {
            return Ok(None);
        };
        let cur = self.glyphs[pos].id;
        let first_off = u16::from_be_bytes([in_offsets[0], in_offsets[1]]);
        if self.coverage_index_at(sub, first_off, cur).is_none() {
            return Ok(None);
        }
        if bt_count > MAX_CONTEXT_LENGTH || la_count > MAX_CONTEXT_LENGTH {
            return Ok(None);
        }
        let mut input_values = [Matcher::Glyph(0); MAX_CONTEXT_LENGTH];
        let mut input_count = 0usize;
        for chunk in in_offsets[2..].chunks_exact(2) {
            let off = u16::from_be_bytes([chunk[0], chunk[1]]);
            let Some(cov) = binary::coverage_slice(sub, off) else {
                return Ok(None);
            };
            input_values[input_count] = Matcher::Coverage(cov);
            input_count += 1;
        }
        let mut backtrack_values = [Matcher::Glyph(0); MAX_CONTEXT_LENGTH];
        for (k, chunk) in bt_offsets.chunks_exact(2).enumerate() {
            let off = u16::from_be_bytes([chunk[0], chunk[1]]);
            let Some(cov) = binary::coverage_slice(sub, off) else {
                return Ok(None);
            };
            backtrack_values[k] = Matcher::Coverage(cov);
        }
        let mut lookahead_values = [Matcher::Glyph(0); MAX_CONTEXT_LENGTH];
        for (k, chunk) in la_offsets.chunks_exact(2).enumerate() {
            let off = u16::from_be_bytes([chunk[0], chunk[1]]);
            let Some(cov) = binary::coverage_slice(sub, off) else {
                return Ok(None);
            };
            lookahead_values[k] = Matcher::Coverage(cov);
        }
        let Some(mut positions) =
            self.match_input_values(pos, props, &input_values[..input_count])?
        else {
            return Ok(None);
        };
        let match_end = positions.last().unwrap_or(pos) + 1;
        if !self.match_lookahead(match_end - 1, props, &lookahead_values[..la_count])? {
            return Ok(None);
        }
        if !self.match_backtrack(pos, props, &backtrack_values[..bt_count])? {
            return Ok(None);
        }
        let end = self.apply_context_records(kind, &mut positions, records, match_end)?;
        Ok(Some(end))
    }

    fn apply_chain_rule(
        &mut self,
        kind: TableKind,
        props: LookupProps,
        pos: usize,
        rule: &ChainRuleView<'_>,
    ) -> Result<Option<usize>, ShapeError> {
        let Some(mut positions) = self.match_input_values(pos, props, &rule.input)? else {
            return Ok(None);
        };
        let match_end = positions.last().unwrap_or(pos) + 1;
        if !self.match_lookahead(match_end - 1, props, &rule.lookahead)? {
            return Ok(None);
        }
        if !self.match_backtrack(pos, props, &rule.backtrack)? {
            return Ok(None);
        }
        let end = self.apply_context_records(kind, &mut positions, rule.records, match_end)?;
        Ok(Some(end))
    }

    fn finish(&mut self) -> Result<(), ShapeError> {
        // HarfBuzz zeroes GDEF mark advances after GPOS (ZERO_WIDTH_MARKS_BY_GDEF_LATE).
        if self.zero_marks && self.gdef.has_glyph_classes() {
            for glyph in &mut self.glyphs {
                if glyph.class == 3 {
                    glyph.x_advance = 0;
                    glyph.y_advance = 0;
                }
            }
        }
        // Propagate mark and cursive attachment offsets (GPOS::position_finish_offsets).
        let len = self.glyphs.len();
        for i in 0..len {
            if self.glyphs[i].attach_chain != 0 {
                self.propagate_attachment_offsets(i, 0)?;
            }
        }
        Ok(())
    }

    fn propagate_attachment_offsets(&mut self, i: usize, depth: usize) -> Result<(), ShapeError> {
        if depth > self.limits.max_nesting {
            return Err(ShapeError::LimitExceeded(ShapeLimit::Nesting));
        }
        let chain = self.glyphs[i].attach_chain;
        let attach_type = self.glyphs[i].attach_type;
        self.glyphs[i].attach_chain = 0;
        if chain == 0 {
            return Ok(());
        }
        let j = i as isize + chain as isize;
        if j < 0 || j as usize >= self.glyphs.len() {
            return Ok(());
        }
        let j = j as usize;
        if self.glyphs[j].attach_chain != 0 {
            self.propagate_attachment_offsets(j, depth + 1)?;
        }
        match attach_type {
            ATTACH_CURSIVE => {
                let parent = self.glyphs[j].y_offset;
                let glyph = &mut self.glyphs[i];
                glyph.y_offset = sat_add(glyph.y_offset, parent);
            }
            ATTACH_MARK => {
                let parent_x = self.glyphs[j].x_offset;
                let mut x = sat_add(self.glyphs[i].x_offset, parent_x);
                let mut y = self.glyphs[i].y_offset;
                if self.rtl && self.vertical.is_none() {
                    // Backward direction: the pen moves the other way
                    // (HarfBuzz's propagate_attachment_offsets).
                    if j < i {
                        for glyph in &self.glyphs[j + 1..i + 1] {
                            x = sat_add(x, glyph.x_advance);
                            y = sat_add(y, glyph.y_advance);
                        }
                    } else {
                        for glyph in &self.glyphs[i + 1..j + 1] {
                            x = sat_sub(x, glyph.x_advance);
                            y = sat_sub(y, glyph.y_advance);
                        }
                    }
                } else if j < i {
                    for glyph in &self.glyphs[j..i] {
                        x = sat_sub(x, glyph.x_advance);
                        y = sat_sub(y, glyph.y_advance);
                    }
                } else {
                    for glyph in &self.glyphs[i..j] {
                        x = sat_add(x, glyph.x_advance);
                        y = sat_add(y, glyph.y_advance);
                    }
                }
                self.glyphs[i].x_offset = x;
                self.glyphs[i].y_offset = y;
            }
            _ => {}
        }
        self.spend(i.abs_diff(j))?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum ChainRuleKind<'a> {
    Glyph,
    Class {
        backtrack: Option<&'a super::gdef::ClassDef>,
        input: Option<&'a super::gdef::ClassDef>,
        lookahead: Option<&'a super::gdef::ClassDef>,
    },
}

struct ChainRuleView<'m> {
    backtrack: Vec<Matcher<'m>>,
    input: Vec<Matcher<'m>>,
    lookahead: Vec<Matcher<'m>>,
    records: &'m [u8],
}

impl<'m> ChainRuleView<'m> {
    fn parse(rule: &'m [u8], kind: ChainRuleKind<'m>) -> Option<Self> {
        let mut p = 0usize;
        let bt_count = usize::from(binary::u16_at(rule, p)?);
        p += 2;
        let bt_bytes = rule.get(p..p + bt_count.checked_mul(2)?)?;
        p += bt_count * 2;
        let in_count = usize::from(binary::u16_at(rule, p)?);
        p += 2;
        if in_count == 0 || in_count > MAX_CONTEXT_LENGTH {
            return None;
        }
        let in_len = in_count - 1;
        let in_bytes = rule.get(p..p + in_len * 2)?;
        p += in_len * 2;
        let la_count = usize::from(binary::u16_at(rule, p)?);
        p += 2;
        let la_bytes = rule.get(p..p + la_count.checked_mul(2)?)?;
        p += la_count * 2;
        let subst_count = usize::from(binary::u16_at(rule, p)?);
        p += 2;
        let records = rule.get(p..p + subst_count.checked_mul(4)?)?;
        let map = |bytes: &'m [u8], which: Which| -> Option<Vec<Matcher<'m>>> {
            let mut out = Vec::with_capacity(bytes.len() / 2);
            for chunk in bytes.chunks_exact(2) {
                let value = u16::from_be_bytes([chunk[0], chunk[1]]);
                out.push(match kind {
                    ChainRuleKind::Glyph => Matcher::Glyph(value),
                    ChainRuleKind::Class {
                        backtrack,
                        input,
                        lookahead,
                    } => Matcher::Class(
                        match which {
                            Which::Backtrack => backtrack,
                            Which::Input => input,
                            Which::Lookahead => lookahead,
                        },
                        value,
                    ),
                });
            }
            Some(out)
        };
        Some(Self {
            backtrack: map(bt_bytes, Which::Backtrack)?,
            input: map(in_bytes, Which::Input)?,
            lookahead: map(la_bytes, Which::Lookahead)?,
            records,
        })
    }
}

#[derive(Clone, Copy)]
enum Which {
    Backtrack,
    Input,
    Lookahead,
}

#[cfg(test)]
mod complex_tests;
#[cfg(test)]
mod tests;
