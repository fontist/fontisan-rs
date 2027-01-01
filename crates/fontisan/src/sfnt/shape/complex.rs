//! Complex-script shaping: drives the planned GSUB/GPOS engine and the AAT
//! `morx` path from the text layer.
//!
//! Each complex run goes through the same pipeline as HarfBuzz's OpenType
//! shaper, in our own engine:
//!
//! 1. characters are normalized (combining marks reordered by modified
//!    combining class, clusters formed, shaper mark reordering);
//! 2. the layout plan resolves the script/language system, feature bits and
//!    lookup stages ([`super::plan`]);
//! 3. the shaper sets per-glyph feature masks (Arabic joining forms, Indic
//!    syllables and forms) and drives the GSUB stages, running the Indic
//!    reordering callbacks at the pauses between stages;
//! 4. advances come from `hmtx`, GPOS lookups apply with their masks, and
//!    attachment offsets propagate.
//!
//! Fonts whose only layout is AAT (`morx`, no GSUB/GPOS — GeezaPro and the
//! like) take the [`super::aat`] path instead; fonts with OpenType layout
//! use it even when they also carry `morx` (see the module docs in
//! [`super::text`]).

use std::collections::HashMap;

use unicode_script::{Script, UnicodeScript};

use super::super::font::Font;
use super::super::layout::Tag;
use super::arabic;
use super::indic;
use super::normalize;
use super::plan::{self, LayoutPlan};
use super::text::{
    self, RangedFeature, ShapeContext, TextGlyph,
};
use super::{
    aat, build_shaper, FeatureSetting, ShapeError, ShapeGlyphInput, ShapeOptions, TableKind,
};

/// A complex-script run for [`shape_run`].
pub(crate) struct ComplexRun<'a, 'f, 'b> {
    pub font: &'f Font<'b>,
    pub cmap: &'a HashMap<u32, u16>,
    /// The run's text (byte clusters are offsets into this string).
    pub text: &'a str,
    /// Script-adjusted user features over the run.
    pub features: &'a [RangedFeature],
    pub map: &'a dyn Fn(char) -> char,
    pub rtl: bool,
    pub script: Script,
    pub context: ShapeContext<'a>,
    pub options: ShapeOptions,
    /// Whether the output run is right-to-left (logical-order glyphs with
    /// visual intra-cluster order, as the DesignCraft consumer expects).
    pub vertical: bool,
}

impl ComplexRun<'_, '_, '_> {
    fn gsub(&self) -> Option<&[u8]> {
        self.font.table_data("GSUB").filter(|d| !d.is_empty())
    }

    fn gpos(&self) -> Option<&[u8]> {
        self.font.table_data("GPOS").filter(|d| !d.is_empty())
    }

}

/// Script tag candidates in HarfBuzz's order: the new-style Indic tags
/// (`dev3`, `dev2`, ...) first, then the old tag (`deva`).
pub(crate) fn script_candidates(script: Script) -> Vec<Tag> {
    let new2: Option<&[u8; 4]> = match script {
        Script::Bengali => Some(b"bng2"),
        Script::Devanagari => Some(b"dev2"),
        Script::Gujarati => Some(b"gjr2"),
        Script::Gurmukhi => Some(b"gur2"),
        Script::Kannada => Some(b"knd2"),
        Script::Malayalam => Some(b"mlm2"),
        Script::Oriya => Some(b"ory2"),
        Script::Tamil => Some(b"tml2"),
        Script::Telugu => Some(b"tel2"),
        Script::Myanmar => Some(b"mym2"),
        _ => None,
    };
    let mut tags = Vec::with_capacity(3);
    if let Some(tag) = new2 {
        if tag != b"mym2" {
            tags.push([tag[0], tag[1], tag[2], b'3']);
        }
        tags.push(*tag);
    }
    tags.push(text::script_tag(script));
    tags
}

fn coords_for(options: &ShapeOptions) -> Vec<i32> {
    options
        .variations
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|&c| (c.clamp(-1.0, 1.0) * 16384.0).round() as i32)
        .collect()
}

/// Shape a complex-script run, or return `None` when the script is not a
/// complex script and the default text-layer path applies.
pub(crate) fn shape_run(run: &ComplexRun<'_, '_, '_>) -> Result<Option<Vec<TextGlyph>>, ShapeError> {
    if run.vertical {
        return Ok(None);
    }
    let gsub = run.gsub();
    let gpos = run.gpos();
    let has_morx = run
        .font
        .table_data("morx")
        .is_some_and(|d| !d.is_empty())
        || run
            .font
            .table_data("mort")
            .is_some_and(|d| !d.is_empty());
    if has_morx && gsub.is_none() && gpos.is_none() {
        return Ok(Some(aat::shape_run(run)?));
    }
    if arabic::is_joining_script(run.script) {
        return Ok(Some(shape_segmented(run, ShapeKind::Arabic)?));
    }
    if indic::is_indic_script(run.script) {
        return Ok(Some(shape_segmented(run, ShapeKind::Indic)?));
    }
    Ok(None)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShapeKind {
    Arabic,
    Indic,
}

/// Split the run at ranged-feature boundaries (the same rule as the default
/// path: boundaries snap to character boundaries and a lookup never crosses a
/// segment boundary) and shape each segment.
fn shape_segmented(
    run: &ComplexRun<'_, '_, '_>,
    kind: ShapeKind,
) -> Result<Vec<TextGlyph>, ShapeError> {
    let text = run.text;
    let mut boundaries = vec![0usize, text.len()];
    for f in run.features {
        if !f.is_global() {
            for b in [f.start as usize, f.end as usize] {
                if b > 0 && b < text.len() && text.is_char_boundary(b) {
                    boundaries.push(b);
                }
            }
        }
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut out = Vec::new();
    for w in boundaries.windows(2) {
        let (s, e) = (w[0], w[1]);
        if s >= e {
            continue;
        }
        let settings = text::settings_for(run.features, s, e);
        let before = if s == 0 {
            run.context.before
        } else {
            &text[..s]
        };
        let after = if e == text.len() {
            run.context.after
        } else {
            &text[e..]
        };
        let local = ShapeContext {
            before,
            after,
            language: run.context.language,
            split_marks: run.context.split_marks,
            unjoined: run.context.unjoined,
        };
        let mut glyphs = match kind {
            ShapeKind::Arabic => shape_arabic_segment(run, &text[s..e], &settings, &local)?,
            ShapeKind::Indic => shape_indic_segment(run, &text[s..e], &settings, &local)?,
        };
        if s > 0 {
            for g in &mut glyphs {
                g.cluster += s;
            }
        }
        out.extend(glyphs);
    }
    Ok(out)
}

/// The glyph inputs of the normalized character items.
fn glyph_inputs(
    cmap: &HashMap<u32, u16>,
    items: &[normalize::CharItem],
) -> Vec<ShapeGlyphInput> {
    items
        .iter()
        .map(|it| ShapeGlyphInput {
            glyph_id: u32::from(
                cmap.get(&it.cp)
                    .copied()
                    .filter(|&g| g != 0)
                    .unwrap_or(0),
            ),
            cluster: it.cluster as u32,
        })
        .collect()
}

fn prepare_items(
    run: &ComplexRun<'_, '_, '_>,
    text: &str,
    context: &ShapeContext<'_>,
) -> Vec<normalize::CharItem> {
    let mut items = normalize::text_items(text, run.map);
    normalize::form_clusters(&mut items, context.split_marks);
    normalize::reorder_combining_marks(&mut items, run.script);
    items
}

pub(super) fn finish_glyphs(shaper: &super::Shaper<'_>, rtl: bool) -> Vec<TextGlyph> {
    let mut out: Vec<TextGlyph> = shaper
        .glyphs
        .iter()
        .map(|g| TextGlyph {
            gid: g.id,
            cluster: g.cluster as usize,
            x_advance: g.x_advance,
            y_advance: g.y_advance,
            x_offset: g.x_offset,
            y_offset: g.y_offset,
            safe_tatweel_before: g.safe_tatweel,
            rtl,
        })
        .collect();
    if rtl {
        // Right-to-left runs are shaped in logical order; the consumer wants
        // logical cluster order with each cluster's glyphs in visual order
        // (which is HarfBuzz's reversed buffer grouped by cluster).
        let mut i = 0;
        while i < out.len() {
            let mut j = i + 1;
            while j < out.len() && out[j].cluster == out[i].cluster {
                j += 1;
            }
            out[i..j].reverse();
            i = j;
        }
    }
    out
}

fn feature_settings(plan: &LayoutPlan, tag: &[u8; 4]) -> u32 {
    plan.feature_mask(tag)
}

fn shape_arabic_segment(
    run: &ComplexRun<'_, '_, '_>,
    text: &str,
    settings: &[FeatureSetting],
    local: &ShapeContext<'_>,
) -> Result<Vec<TextGlyph>, ShapeError> {
    let items = prepare_items(run, text, local);
    let requests = arabic::feature_requests(run.rtl);
    let coords = coords_for(&run.options);
    let candidates = script_candidates(run.script);
    let language = local
        .language
        .and_then(text::language_system_tag);
    let plan = plan::plan_layout(
        run.gsub(),
        run.gpos(),
        &candidates,
        language,
        &requests,
        settings,
        &coords,
        12,
    );
    let inputs = glyph_inputs(run.cmap, &items);
    let mut shaper = build_shaper(run.font, &inputs, &run.options)?;
    shaper.rtl = run.rtl;
    let (actions, safe) = arabic::joining_actions(&items, local.before, local.after);
    let mut actions = actions;
    if run.script == Script::Mongolian {
        arabic::apply_mongolian_fvs(&items, &mut actions);
    }
    for (i, glyph) in shaper.glyphs.iter_mut().enumerate() {
        glyph.mask = plan.global_mask;
        if let Some(action) = actions.get(i).copied() {
            if let Some(tag) = arabic::action_tag(action) {
                glyph.mask |= feature_settings(&plan, tag);
            }
        }
        if let Some(&s) = safe.get(i) {
            glyph.safe_tatweel = s;
        }
    }
    for stage in 0..plan.gsub_stage_count() {
        for lookup in plan.gsub_stage(stage) {
            shaper.apply_lookup_masked(
                TableKind::Gsub,
                lookup.index,
                lookup.mask,
                lookup.per_syllable,
            )?;
        }
    }
    shaper.check_glyph_limit()?;
    shaper.init_advances();
    for lookup in &plan.gpos_lookups {
        shaper.apply_lookup_masked(
            TableKind::Gpos,
            lookup.index,
            lookup.mask,
            lookup.per_syllable,
        )?;
    }
    shaper.finish()?;
    Ok(finish_glyphs(&shaper, run.rtl))
}

fn shape_indic_segment(
    run: &ComplexRun<'_, '_, '_>,
    text: &str,
    settings: &[FeatureSetting],
    local: &ShapeContext<'_>,
) -> Result<Vec<TextGlyph>, ShapeError> {
    indic::shape_indic_segment(
        run.font,
        run.cmap,
        &run.options,
        run.script,
        text,
        settings,
        local,
        run.map,
        run.rtl,
    )
}

/// Script of the first strong character in `text` for the complex-script
/// dispatch (mirrors the text layer's script runs).
pub(crate) fn has_complex_script(text: &str) -> bool {
    text.chars()
        .map(|c| c.script())
        .find(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
        .is_some_and(|s| arabic::is_joining_script(s) || indic::is_indic_script(s))
}
