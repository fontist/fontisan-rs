//! Line metrics, vertical metrics (`vmtx`, `vhea`, `VORG`), the ideographic em
//! box (`BASE`, else OS/2 / cap height) and the ideographic character face (ICF)
//! box.
//!
//! Adapted from DesignCraft `crates/fonts/src/vertical.rs` and
//! `fontdb/face.rs` (commit f141dd47). Copyright (c) 2026 ArtCraft Team and the
//! DesignCraft contributors, licensed under MIT; see `NOTICE`.

use super::font::Font;
use super::group::FontGroup;
use super::outlines::OutlineKind;

/// Line metrics of a face at its default instance, in font units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineMetrics {
    /// Units per em (`head.unitsPerEm`, at least 1).
    pub units_per_em: f64,
    /// Height of the alignment box above the baseline, positive up.
    pub ascent: f64,
    /// Depth of the alignment box below the baseline, negative below.
    pub descent: f64,
    /// Recommended extra spacing between lines.
    pub leading: f64,
    /// OS/2 typographic ascender when plausible, else `ascent`.
    pub typo_ascent: f64,
    /// Cap height: OS/2 `sCapHeight` when plausible, else measured from the
    /// `H`/`I`/`E`/`T` outline, else 0.72 of the ascent.
    pub cap_height: f64,
    /// x-height: OS/2 `sxHeight` when plausible, else measured from the
    /// `x`/`z`/`v` outline, else half the ascent.
    pub x_height: f64,
}

/// Where a face's em box comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmBoxSource {
    /// The font's own ideographic em box: `BASE`, or a CJK font's one-em typo
    /// ascender and descender.
    Ideographic,
    /// Centred on the cap height: a font with no ideographic em box.
    CapHeight,
    /// 0.88 em above the baseline: nothing in the font locates it.
    Assumed,
}

impl EmBoxSource {
    /// The lowercase name used in JSON documents.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ideographic => "ideographic",
            Self::CapHeight => "cap_height",
            Self::Assumed => "assumed",
        }
    }
}

/// A font's height above the baseline (font units) if it is plausible: above 0
/// and at most 4 em.
fn plausible(v: Option<f64>, upem: f64) -> Option<f64> {
    v.filter(|v| *v > 0.0 && *v <= 4.0 * upem)
}

fn head_upem(font: &Font<'_>) -> f64 {
    font.head()
        .ok()
        .flatten()
        .map_or(1.0, |h| f64::from(h.units_per_em.max(1)))
}

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

/// The top of the first of `chars` the font has a non-empty outline for, in
/// font units: the highest on-curve point of its outline, if plausible. For
/// flat-topped letters that is the cap height (`H`) or x-height (`x`).
fn measured_top(font: &Font<'_>, chars: &[char], upem: f64) -> Option<f64> {
    let outlines = font.outlines().ok().flatten()?;
    chars.iter().find_map(|c| {
        let gid = font.glyph_for(*c);
        if gid == 0 {
            return None;
        }
        let glyph = outlines.decode_points(gid as usize).ok().flatten()?;
        let mut top: Option<f64> = None;
        for contour in &glyph.contours {
            for p in &contour.points {
                if p.on_curve {
                    top = Some(top.map_or(f64::from(p.y), |t: f64| t.max(f64::from(p.y))));
                }
            }
        }
        if top.is_none() {
            for contour in &glyph.contours {
                for p in &contour.points {
                    top = Some(top.map_or(f64::from(p.y), |t: f64| t.max(f64::from(p.y))));
                }
            }
        }
        plausible(top, upem)
    })
}

/// The bounding-box top (`y_max`) of glyph `gid` in font units.
fn glyph_y_max(font: &Font<'_>, gid: u32) -> Option<f64> {
    let outlines = font.outlines().ok().flatten()?;
    if gid as usize >= outlines.count() {
        return None;
    }
    match outlines.kind {
        OutlineKind::Glyf => outlines
            .glyf_header(gid as usize)
            .ok()
            .flatten()
            .map(|h| f64::from(h.y_max)),
        OutlineKind::Cff | OutlineKind::Cff2 => {
            let glyph = outlines.decode_points(gid as usize).ok().flatten()?;
            let mut top: Option<i32> = None;
            for contour in &glyph.contours {
                for p in &contour.points {
                    top = Some(top.map_or(p.y, |t| t.max(p.y)));
                }
            }
            top.map(f64::from)
        }
    }
}

/// The `y` coordinate of the horizontal `BASE` axis for `bottom_tag` and
/// `top_tag` in font units, from the Han script's values, else the default
/// script's, else the first script's that has either.
fn base_box(
    font: &Font<'_>,
    bottom_tag: &[u8; 4],
    top_tag: &[u8; 4],
) -> Option<(Option<f64>, Option<f64>)> {
    let data = font.table_data("BASE")?;
    let horiz_off = usize::from(u16_at(data, 4)?);
    if horiz_off == 0 {
        return None;
    }
    let axis = data.get(horiz_off..)?;
    let tag_list_off = usize::from(u16_at(axis, 0)?);
    let script_list_off = usize::from(u16_at(axis, 2)?);
    if tag_list_off == 0 || script_list_off == 0 {
        return None;
    }
    let tag_list = axis.get(tag_list_off..)?;
    let tag_count = usize::from(u16_at(tag_list, 0)?);
    let tag_run = tag_list.get(2..2usize.checked_add(tag_count.checked_mul(4)?)?)?;
    let tags: Vec<[u8; 4]> = tag_run
        .chunks_exact(4)
        .map(|c| [c[0], c[1], c[2], c[3]])
        .collect();
    let index = |tag: &[u8; 4]| tags.iter().position(|t| t == tag);
    let (ideo, idtp) = (index(bottom_tag), index(top_tag));
    if ideo.is_none() && idtp.is_none() {
        return None;
    }
    let scripts = axis.get(script_list_off..)?;
    let record_count = usize::from(u16_at(scripts, 0)?);
    let record_run = scripts.get(2..2usize.checked_add(record_count.checked_mul(6)?)?)?;
    let records: Vec<([u8; 4], u16)> = record_run
        .chunks_exact(6)
        .map(|r| ([r[0], r[1], r[2], r[3]], u16::from_be_bytes([r[4], r[5]])))
        .collect();
    let rank = |t: [u8; 4]| {
        [*b"hani", *b"kana", *b"DFLT"]
            .iter()
            .position(|p| *p == t)
            .unwrap_or(3)
    };
    let mut order: Vec<_> = records.iter().collect();
    order.sort_by_key(|r| rank(r.0));
    order.into_iter().find_map(|(_, offset)| {
        let script = scripts.get(usize::from(*offset)..)?;
        let values_off = usize::from(u16_at(script, 0)?);
        if values_off == 0 {
            return None;
        }
        let values = script.get(values_off..)?;
        let coord_count = usize::from(u16_at(values, 2)?);
        let coord = |idx: Option<usize>| -> Option<f64> {
            let idx = idx?;
            if idx >= coord_count {
                return None;
            }
            let off = usize::from(u16_at(values, 4 + idx * 2)?);
            let c = values.get(off..)?;
            if c.len() < 4 {
                return None;
            }
            Some(f64::from(i16::from_be_bytes([c[2], c[3]])))
        };
        let pair = (coord(ideo), coord(idtp));
        (pair.0.is_some() || pair.1.is_some()).then_some(pair)
    })
}

/// The em box from the `BASE` table's horizontal axis: the Han script's values,
/// else the default script's, else the first script's that has them.
fn base_em_box(font: &Font<'_>, upem: f64) -> Option<Pair> {
    match base_box(font, b"ideo", b"idtp")? {
        (Some(bottom), Some(top)) => (top > bottom).then_some((top, bottom)),
        (Some(bottom), None) => Some((bottom + upem, bottom)),
        (None, Some(top)) => Some((top, top - upem)),
        (None, None) => None,
    }
}

type Pair = (f64, f64);

/// The ideographic em box (top, bottom) in font units, y up, one em tall:
/// `BASE` `idtp`/`ideo`; else, for a CJK font, topped by the OS/2 typo
/// ascender when the typo ascender and descender span exactly one em; else
/// centred on half the cap height (OS/2 `sCapHeight`, else the `H` glyph's
/// top); else 0.88 em above the baseline. The flag is false for that last
/// fallback.
pub(crate) fn em_box(font: &Font<'_>) -> ((f64, f64), EmBoxSource) {
    let upem = head_upem(font);
    let fallback = ((upem * 0.88, upem * -0.12), EmBoxSource::Assumed);
    if let Some(b) = base_em_box(font, upem) {
        return (b, EmBoxSource::Ideographic);
    }
    // Latin fonts with a one-em typo box (DejaVu) still centre on the cap height.
    let family = font.face_names().map(|n| n.family).unwrap_or_default();
    let cjk = super::group::classify(font, &family).group != FontGroup::Western;
    let os2 = font.os2().ok().flatten();
    let typo_top = if cjk {
        os2.as_ref().and_then(|t| {
            let (asc, desc) = (f64::from(t.s_typo_ascender), f64::from(t.s_typo_descender));
            (asc - desc == upem && asc > 0.0 && asc <= upem).then_some(asc)
        })
    } else {
        None
    };
    let top = typo_top.or_else(|| {
        let declared = os2.as_ref().and_then(|t| t.v2).map(|v| f64::from(v[1]));
        let cap = plausible(declared, upem).or_else(|| measured_top(font, &['H'], upem))?;
        Some((upem + cap) / 2.0)
    });
    let source = if typo_top.is_some() {
        EmBoxSource::Ideographic
    } else {
        EmBoxSource::CapHeight
    };
    top.map_or(fallback, |top| ((top, top - upem), source))
}

/// The ideographic character face (ICF) box (top, bottom) in font units, y up:
/// `BASE` `icft`/`icfb` (one of them alone is mirrored inside the em box),
/// else the em box inset by 5% of the em at the top and bottom.
pub(crate) fn icf_box(font: &Font<'_>) -> (f64, f64) {
    let (top, bottom) = em_box(font).0;
    let base = match base_box(font, b"icfb", b"icft") {
        Some((Some(b), Some(t))) => Some((t, b)),
        Some((Some(b), None)) => Some((top - (b - bottom), b)),
        Some((None, Some(t))) => Some((t, bottom + (top - t))),
        _ => None,
    };
    base.filter(|(t, b)| t.is_finite() && b.is_finite() && t > b)
        .unwrap_or_else(|| {
            let inset = (top - bottom) * 0.05;
            (top - inset, bottom + inset)
        })
}

/// The `VORG` table: default vertical origin and glyph overrides.
#[derive(Clone, Debug)]
struct VorgData {
    default_y: i16,
    entries: Vec<(u16, i16)>,
}

impl VorgData {
    fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 8 {
            return None;
        }
        let default_y = i16::from_be_bytes([data[4], data[5]]);
        let count = usize::from(u16::from_be_bytes([data[6], data[7]]));
        let available = (data.len() - 8) / 4;
        let n = count.min(available);
        let mut entries = Vec::with_capacity(n);
        for i in 0..n {
            let at = 8 + i * 4;
            entries.push((
                u16::from_be_bytes([data[at], data[at + 1]]),
                i16::from_be_bytes([data[at + 2], data[at + 3]]),
            ));
        }
        Some(Self { default_y, entries })
    }

    fn origin(&self, gid: u32) -> i16 {
        if gid > u32::from(u16::MAX) {
            return self.default_y;
        }
        let gid = gid as u16;
        match self.entries.binary_search_by(|e| e.0.cmp(&gid)) {
            Ok(i) => self.entries[i].1,
            Err(_) => self.default_y,
        }
    }
}

/// Vertical advances read once for a run of glyph lookups (`vmtx`, else one em).
pub(crate) struct VerticalAdvances {
    vmtx: Option<super::edition5::VmtxProfile>,
    upem: f64,
}

impl VerticalAdvances {
    pub(crate) fn new(font: &Font<'_>) -> Self {
        let upem = head_upem(font);
        let vmtx = if font.has_table("vmtx") || font.has_table("VMTX") {
            font.vmtx_profile().ok().flatten()
        } else {
            None
        };
        Self { vmtx, upem }
    }

    /// Advance down the line in font units: `vmtx`, else one em.
    pub(crate) fn advance(&self, gid: u32) -> f64 {
        let Some(t) = &self.vmtx else {
            return self.upem;
        };
        if let Some(m) = t.metric_for(gid) {
            return f64::from(m.advance_height);
        }
        // Glyphs past the last long metric advance as the last of them.
        t.v_metrics
            .last()
            .map_or(self.upem, |m| f64::from(m.advance_height))
    }

    /// The top side bearing of `gid` from `vmtx`, when the glyph has a metric.
    fn tsb(&self, gid: u32) -> Option<i16> {
        self.vmtx
            .as_ref()
            .and_then(|t| t.metric_for(gid))
            .map(|m| m.tsb)
    }
}

impl Font<'_> {
    /// Line metrics at the default instance, or `None` when the font has no
    /// usable `head` table.
    pub fn line_metrics(&self) -> Option<LineMetrics> {
        let head = self.head().ok().flatten()?;
        let upem = f64::from(head.units_per_em.max(1));
        let hhea = self.hhea().ok().flatten();
        let os2 = self.os2().ok().flatten();
        let use_typo = os2.as_ref().is_some_and(|t| t.fs_selection & 0x0080 != 0);
        let mut ascent = 0.0f64;
        let mut descent = 0.0f64;
        let mut leading = 0.0f64;
        let mut used_typo = false;
        if let Some(t) = &os2 {
            if use_typo {
                ascent = f64::from(t.s_typo_ascender);
                descent = f64::from(t.s_typo_descender);
                leading = f64::from(t.s_typo_line_gap);
                used_typo = true;
            }
        }
        if !used_typo {
            if let Some(h) = &hhea {
                ascent = f64::from(h.ascent);
                descent = f64::from(h.descent);
                leading = f64::from(h.line_gap);
            }
            if ascent == 0.0 && descent == 0.0 {
                if let Some(t) = &os2 {
                    if t.s_typo_ascender != 0 || t.s_typo_descender != 0 {
                        ascent = f64::from(t.s_typo_ascender);
                        descent = f64::from(t.s_typo_descender);
                        leading = f64::from(t.s_typo_line_gap);
                    } else {
                        ascent = f64::from(t.us_win_ascent);
                        descent = -f64::from(t.us_win_descent);
                    }
                }
            }
        }
        // The ascent is above the baseline and the descent below it; broken
        // fonts sometimes store the sign the other way, so take each by size.
        let ascent = ascent.abs();
        let descent = -descent.abs();
        let typo_ascent = os2
            .as_ref()
            .and_then(|t| plausible(Some(f64::from(t.s_typo_ascender)), upem))
            .unwrap_or(ascent);
        let declared_cap = os2.as_ref().and_then(|t| t.v2).map(|v| f64::from(v[1]));
        let cap_height = plausible(declared_cap, upem)
            .or_else(|| measured_top(self, &['H', 'I', 'E', 'T'], upem))
            .unwrap_or(ascent * 0.72);
        let declared_x = os2.as_ref().and_then(|t| t.v2).map(|v| f64::from(v[0]));
        let x_height = plausible(declared_x, upem)
            .or_else(|| measured_top(self, &['x', 'z', 'v'], upem))
            .unwrap_or(ascent * 0.5);
        Some(LineMetrics {
            units_per_em: upem,
            ascent,
            descent,
            leading,
            typo_ascent,
            cap_height,
            x_height,
        })
    }

    /// The ideographic em box (top, bottom) in font units, y up, and where it
    /// came from.
    pub fn em_box(&self) -> ((f64, f64), EmBoxSource) {
        em_box(self)
    }

    /// [`Font::em_box`] when the font's tables give it, `None` for the 0.88 em
    /// fallback.
    pub fn declared_em_box(&self) -> Option<(f64, f64)> {
        let (b, source) = em_box(self);
        (source != EmBoxSource::Assumed).then_some(b)
    }

    /// [`Font::em_box`] when it is the font's own ideographic em box (`BASE`,
    /// or a CJK font's one-em typo ascender and descender); `None` for a font
    /// that has none, whose em box is placed by its cap height or assumed.
    pub fn ideographic_em_box(&self) -> Option<(f64, f64)> {
        let (b, source) = em_box(self);
        (source == EmBoxSource::Ideographic).then_some(b)
    }

    /// The ideographic character face (ICF) box (top, bottom) in font units,
    /// y up: `BASE` `icft`/`icfb`, else the em box inset by 5% of the em.
    pub fn icf_box(&self) -> (f64, f64) {
        icf_box(self)
    }

    /// Vertical advance (down the line) of glyph `gid` in font units: `vmtx`,
    /// else one em.
    pub fn v_advance(&self, gid: u32) -> f64 {
        VerticalAdvances::new(self).advance(gid)
    }

    /// Height of glyph `gid`'s vertical origin above its baseline in font
    /// units: `VORG`, else its top plus its `vmtx` top side bearing, else the
    /// em box top. Across, the origin is at half the horizontal advance.
    pub fn v_origin(&self, gid: u32) -> f64 {
        let advances = VerticalAdvances::new(self);
        if let Some(data) = self.table_data("VORG") {
            if let Some(vorg) = VorgData::parse(data) {
                return f64::from(vorg.origin(gid));
            }
        }
        // TrueType outlines: the glyph's top plus its top side bearing.
        if let Some(tsb) = advances.tsb(gid) {
            if let Some(top) = glyph_y_max(self, gid) {
                return top + f64::from(tsb);
            }
        }
        em_box(self).0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sfnt::testing::{
        font_mapping, font_with, with_base, with_code_pages, with_table_len, with_table_u16,
        with_vmtx, with_vorg,
    };

    /// The synthetic font's characters and the base font's glyphs drawing them.
    const GLYPHS: &[(char, char)] = &[('一', 'X'), ('ヸ', 'O'), ('、', ',')];

    /// A font with vertical metrics: every glyph one em down the line with a top
    /// side bearing of 120, except ヸ (drawn as O): 1.024 em, top side bearing 100.
    fn vertical_font() -> Vec<u8> {
        let base = font_mapping("Vertical", GLYPHS).unwrap();
        let wi = gid_in(&base, 'ヸ');
        with_vmtx(&base, (1000, 120), &[(wi, 1024, 100)]).unwrap()
    }

    fn gid_in(font: &[u8], c: char) -> u16 {
        Font::from_bytes(font).unwrap().glyph_for(c) as u16
    }

    #[test]
    fn reads_vmtx() {
        let base = vertical_font();
        let font = Font::from_bytes(&base).unwrap();
        for (c, advance, tsb) in [
            ('一', 1000.0, 120.0),
            ('、', 1000.0, 120.0),
            ('ヸ', 1024.0, 100.0),
        ] {
            let gid = font.glyph_for(c);
            assert_ne!(gid, 0, "{c}");
            assert_eq!(font.v_advance(gid), advance, "{c}");
            // No VORG (TrueType outlines): the origin is the glyph's top plus
            // its top side bearing.
            let top = glyph_y_max(&font, gid).unwrap();
            assert_eq!(font.v_origin(gid), top + tsb, "{c}");
        }
        // The em box doesn't come from vmtx: the fixture's OS/2 cap height centres it.
        assert_eq!(font.em_box().0, (830.0, -170.0));
        // Glyphs past the long metrics advance as the last of them.
        let trimmed = with_table_u16(vertical_font(), b"vhea", 34, 1).unwrap();
        let font = Font::from_bytes(&trimmed).unwrap();
        assert_eq!(font.v_advance(font.glyph_for('ヸ')), 1000.0);
    }

    #[test]
    fn vorg_gives_the_vertical_origin() {
        let base = vertical_font();
        let wi = gid_in(&base, 'ヸ');
        let vorg = with_vorg(&base, 880, &[(wi, 900)]).unwrap();
        let font = Font::from_bytes(&vorg).unwrap();
        assert_eq!(font.v_origin(font.glyph_for('一')), 880.0);
        assert_eq!(font.v_origin(u32::from(wi)), 900.0);
        assert_eq!(
            font.v_advance(u32::from(wi)),
            1024.0,
            "advances still come from vmtx"
        );
        // VORG without vmtx: origins from VORG, one em down the line.
        let no_vmtx = font_mapping("Vorg Only", GLYPHS).unwrap();
        let vorg_bytes = with_vorg(&no_vmtx, 870, &[]).unwrap();
        let font = Font::from_bytes(&vorg_bytes).unwrap();
        let ichi = font.glyph_for('一');
        assert_eq!((font.v_advance(ichi), font.v_origin(ichi)), (1000.0, 870.0));
    }

    #[test]
    fn fonts_without_vmtx_use_the_em_box() {
        let no_vmtx_bytes = font_with("No Vmtx", &['一']).unwrap();
        let font = Font::from_bytes(&no_vmtx_bytes).unwrap();
        let gid = font.glyph_for('一');
        assert_ne!(gid, 0);
        assert_eq!(font.em_box().0, (830.0, -170.0));
        assert_eq!(font.v_advance(gid), 1000.0);
        assert_eq!(font.v_origin(gid), 830.0);
        // Without BASE either: the typo ascender and descender (1000, -326)
        // span more than one em, so the em box is centred on half the OS/2 cap
        // height (660).
        let no_base = font_with("No Base", &['一']).unwrap();
        let font = Font::from_bytes(&no_base).unwrap();
        assert_eq!(font.em_box().0, (830.0, -170.0));
        assert_eq!(font.declared_em_box(), Some((830.0, -170.0)));
        // Typo ascender and descender one em apart: a CJK font (JIS code page)
        // tops at the typo ascender; a Latin one still centres on the cap height.
        let typo_bytes = |family: &str, code_pages: Option<u32>| -> Vec<u8> {
            let font =
                with_table_u16(font_with(family, &['一']).unwrap(), b"OS/2", 68, 860).unwrap();
            let font = with_table_u16(
                font,
                b"OS/2",
                70,
                u16::from_be_bytes((-140i16).to_be_bytes()),
            )
            .unwrap();
            match code_pages {
                Some(r1) => with_code_pages(font, r1, 0).unwrap(),
                None => font,
            }
        };
        let cjk = typo_bytes("Typo Em CJK", Some(1 << 17));
        let f = Font::from_bytes(&cjk).unwrap();
        assert_ne!(f.group("Typo Em CJK").group, FontGroup::Western);
        assert_eq!(f.em_box().0, (860.0, -140.0));
        let latin = typo_bytes("Typo Em Latin", None);
        let f = Font::from_bytes(&latin).unwrap();
        assert_eq!(f.group("Typo Em Latin").group, FontGroup::Western);
        assert_eq!(f.em_box().0, (830.0, -170.0));
        // Without OS/2: centred on half the H glyph's height (700 -> 850).
        let no_os2 = |font: Vec<u8>| -> Vec<u8> { with_table_len(font, b"OS/2", 0).unwrap() };
        let no_os2_h = no_os2(font_mapping("No OS2", &[('一', 'X'), ('H', 'H')]).unwrap());
        let f = Font::from_bytes(&no_os2_h).unwrap();
        assert_eq!(f.em_box().0, (850.0, -150.0));
        // Without an H either: 0.88 em above the baseline, which the font doesn't declare.
        let no_os2_no_h = no_os2(font_with("No OS2 No H", &['一']).unwrap());
        let f = Font::from_bytes(&no_os2_no_h).unwrap();
        assert_eq!(f.em_box(), ((880.0, -120.0), EmBoxSource::Assumed));
        assert_eq!(f.declared_em_box(), None);
    }

    #[test]
    fn icf_box_comes_from_base_else_an_inset_em_box() {
        let base = font_with("ICF", &['一']).unwrap();
        let font = with_base(
            &base,
            &[
                (*b"ideo", -120),
                (*b"idtp", 880),
                (*b"icfb", -80),
                (*b"icft", 840),
            ],
        )
        .unwrap();
        let f = Font::from_bytes(&font).unwrap();
        assert_eq!(
            (f.em_box().0, f.icf_box()),
            ((880.0, -120.0), (840.0, -80.0))
        );
        // One of the two: mirrored inside the em box.
        let font = with_base(&base, &[(*b"ideo", -120), (*b"icfb", -90)]).unwrap();
        let f = Font::from_bytes(&font).unwrap();
        assert_eq!(f.icf_box(), (850.0, -90.0));
        // No ICF baselines: the em box inset by 5% of the em.
        let f = Font::from_bytes(&base).unwrap();
        assert_eq!(f.em_box().0, (830.0, -170.0));
        assert_eq!(f.icf_box(), (780.0, -120.0));
    }

    #[test]
    fn broken_vertical_tables_do_not_panic() {
        let fonts = vec![("synthetic", vertical_font())];
        let vorg = with_vorg(&vertical_font(), 880, &[(1, 900), (2, 910)]).unwrap();
        let mut cases = vec![
            (
                "synthetic: VORG cut short".to_string(),
                with_table_len(vorg, b"VORG", 6).unwrap(),
            ),
            (
                "synthetic: more origins than VORG holds".to_string(),
                with_table_u16(
                    with_vorg(&vertical_font(), 880, &[(1, 900)]).unwrap(),
                    b"VORG",
                    6,
                    u16::MAX,
                )
                .unwrap(),
            ),
            (
                "BASE cut short".to_string(),
                with_table_len(
                    with_base(&font_with("Base", &['一']).unwrap(), &[(*b"ideo", -120)]).unwrap(),
                    b"BASE",
                    6,
                )
                .unwrap(),
            ),
        ];
        for (name, font) in fonts {
            cases.extend([
                (
                    format!("{name}: vmtx cut short"),
                    with_table_len(font.clone(), b"vmtx", 2).unwrap(),
                ),
                (
                    format!("{name}: vmtx empty"),
                    with_table_len(font.clone(), b"vmtx", 0).unwrap(),
                ),
                (
                    format!("{name}: more metrics than vmtx holds"),
                    with_table_u16(font.clone(), b"vhea", 34, u16::MAX).unwrap(),
                ),
                (
                    format!("{name}: no long metrics"),
                    with_table_u16(font.clone(), b"vhea", 34, 0).unwrap(),
                ),
                (
                    format!("{name}: vhea cut short"),
                    with_table_len(font, b"vhea", 10).unwrap(),
                ),
            ]);
        }
        for (what, bytes) in cases {
            let font = Font::from_bytes(&bytes).unwrap();
            let (top, bottom) = font.em_box().0;
            assert!(
                top > bottom && (top - bottom - 1000.0).abs() < 1e-9,
                "{what}: {top} {bottom}"
            );
            let (icf_top, icf_bottom) = font.icf_box();
            assert!(
                icf_top > icf_bottom && icf_top.is_finite() && icf_bottom.is_finite(),
                "{what}: ICF {icf_top} {icf_bottom}"
            );
            for gid in [
                0,
                font.glyph_for('一'),
                font.glyph_for('、'),
                u32::from(u16::MAX),
                u32::MAX,
            ] {
                let (adv, origin) = (font.v_advance(gid), font.v_origin(gid));
                assert!(
                    adv.is_finite() && adv >= 0.0 && origin.is_finite(),
                    "{what}: {gid} {adv} {origin}"
                );
            }
        }
    }

    #[test]
    fn line_metrics_select_hhea_or_typo_and_measure_undeclared_heights() {
        let line_bytes = font_with("Line Metrics", &['A']).unwrap();
        let font = Font::from_bytes(&line_bytes).unwrap();
        let m = font.line_metrics().unwrap();
        assert_eq!(m.units_per_em, 1000.0);
        assert_eq!((m.ascent, m.descent, m.leading), (1000.0, -326.0, 0.0));
        assert_eq!(
            (m.typo_ascent, m.cap_height, m.x_height),
            (1000.0, 660.0, 486.0)
        );
        // USE_TYPO_METRICS (fsSelection bit 7) takes the OS/2 typo metrics.
        let typo = with_table_u16(font_with("Typo", &['A']).unwrap(), b"OS/2", 62, 0x80).unwrap();
        let typo_font = Font::from_bytes(&typo).unwrap();
        let m = typo_font.line_metrics().unwrap();
        assert_eq!((m.ascent, m.descent), (1000.0, -326.0));
        // Undeclared cap/x heights are measured from the H and x outlines.
        let forms = font_mapping(
            "Undeclared",
            &[
                ('H', 'H'),
                ('x', 'x'),
                ('I', 'I'),
                ('E', 'E'),
                ('T', 'T'),
                ('z', 'z'),
                ('v', 'v'),
            ],
        )
        .unwrap();
        let undeclared = with_table_u16(
            with_table_u16(forms, b"OS/2", 86, 0).unwrap(),
            b"OS/2",
            88,
            0,
        )
        .unwrap();
        let undeclared_font = Font::from_bytes(&undeclared).unwrap();
        let m = undeclared_font.line_metrics().unwrap();
        assert!((m.cap_height - 700.0).abs() < 1e-9, "{}", m.cap_height);
        assert!((m.x_height - 500.0).abs() < 1e-9, "{}", m.x_height);
    }
}
