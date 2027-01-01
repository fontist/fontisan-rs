//! What the font menus say about a face: its file format, its classification
//! and its PANOSE numbers.
//!
//! Adapted from DesignCraft `crates/fonts/src/kind.rs` and `fontdb/outline.rs`
//! (commit f141dd47). Copyright (c) 2026 ArtCraft Team and the DesignCraft
//! contributors, licensed under MIT; see `NOTICE`.

use super::font::Font;
use super::outlines::{Contour, Point};

/// A face's font format, as the font menus show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontFormat {
    /// TrueType outlines (`glyf`).
    TrueType,
    /// PostScript (CFF) outlines.
    OpenType,
    /// A variable font (`fvar`).
    Variable,
    /// Colour glyphs (COLR, SVG, bitmaps): emoji and colour fonts.
    Color,
}

impl FontFormat {
    /// The lowercase name used in JSON documents.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TrueType => "truetype",
            Self::OpenType => "opentype",
            Self::Variable => "variable",
            Self::Color => "color",
        }
    }
}

/// The classes the font menus filter by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontClass {
    Serif,
    SlabSerif,
    SansSerif,
    Script,
    Monospaced,
    Decorative,
    Symbol,
    /// Nothing in the font says.
    Other,
}

impl FontClass {
    /// The classes, in the Filters menu's order.
    pub const ALL: [FontClass; 8] = [
        FontClass::Serif,
        FontClass::SlabSerif,
        FontClass::SansSerif,
        FontClass::Script,
        FontClass::Monospaced,
        FontClass::Decorative,
        FontClass::Symbol,
        FontClass::Other,
    ];

    /// The name the Filters menu shows (English; the UI translates it).
    pub fn label(self) -> &'static str {
        match self {
            FontClass::Serif => "Serif",
            FontClass::SlabSerif => "Slab Serif",
            FontClass::SansSerif => "Sans Serif",
            FontClass::Script => "Script",
            FontClass::Monospaced => "Monospaced",
            FontClass::Decorative => "Decorative",
            FontClass::Symbol => "Symbol",
            FontClass::Other => "Other",
        }
    }

    /// The lowercase name used in JSON documents.
    pub fn as_str(self) -> &'static str {
        match self {
            FontClass::Serif => "serif",
            FontClass::SlabSerif => "slab_serif",
            FontClass::SansSerif => "sans_serif",
            FontClass::Script => "script",
            FontClass::Monospaced => "monospaced",
            FontClass::Decorative => "decorative",
            FontClass::Symbol => "symbol",
            FontClass::Other => "other",
        }
    }
}

/// A face's format, class and PANOSE numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaceKind {
    pub format: FontFormat,
    pub class: FontClass,
    /// The OS/2 table's PANOSE classification (all zero when the font has none).
    pub panose: [u8; 10],
}

impl Default for FaceKind {
    fn default() -> Self {
        FaceKind {
            format: FontFormat::TrueType,
            class: FontClass::Other,
            panose: [0; 10],
        }
    }
}

/// The format the tags of a table directory imply: colour tables win over
/// `fvar`, which wins over CFF/CFF2 outlines, else TrueType.
pub fn format_from_tags(has: impl Fn(&[u8; 4]) -> bool) -> FontFormat {
    if [b"COLR", b"SVG ", b"CBDT", b"sbix"].iter().any(|t| has(t)) {
        FontFormat::Color
    } else if has(b"fvar") {
        FontFormat::Variable
    } else if has(b"CFF ") || has(b"CFF2") {
        FontFormat::OpenType
    } else {
        FontFormat::TrueType
    }
}

/// Read a face's kind from its tables; `family` helps classify fonts whose
/// tables don't say.
pub fn read_kind(font: &Font<'_>, family: &str) -> FaceKind {
    let format = format_from_tags(|t| font.has_table(&String::from_utf8_lossy(t)));
    let os2 = font.os2().ok().flatten();
    let panose: [u8; 10] = os2.as_ref().map_or([0; 10], |t| t.panose);
    let ibm = os2
        .as_ref()
        .map_or(0, |t| ((t.s_family_class as u16) >> 8) as u8);
    let fixed = font
        .post()
        .ok()
        .flatten()
        .is_some_and(|p| p.is_fixed_pitch != 0);
    FaceKind {
        format,
        class: classify(&panose, ibm, fixed, family),
        panose,
    }
}

/// The class from PANOSE (family kind, serif style, proportion), else the IBM
/// family class in OS/2, else the family name.
pub fn classify(panose: &[u8; 10], ibm_class: u8, fixed_pitch: bool, family: &str) -> FontClass {
    let name = family.to_lowercase();
    let named = |words: &[&str]| words.iter().any(|w| name.contains(w));
    // PANOSE proportion 9 is monospaced (Latin text).
    if fixed_pitch || (panose[0] == 2 && panose[3] == 9) || named(&["mono", "courier", " code"]) {
        return FontClass::Monospaced;
    }
    match panose[0] {
        3 => return FontClass::Script,
        4 => return FontClass::Decorative,
        5 => return FontClass::Symbol,
        2 => match panose[1] {
            // Square serifs are slabs; cove, bone, triangle... serifs are serifs.
            6 => return FontClass::SlabSerif,
            2..=10 => return FontClass::Serif,
            11..=15 => return FontClass::SansSerif,
            _ => {}
        },
        _ => {}
    }
    match ibm_class {
        1 | 2 | 3 | 7 => FontClass::Serif,
        4 | 5 => FontClass::SlabSerif,
        8 => FontClass::SansSerif,
        9 => FontClass::Decorative,
        10 => FontClass::Script,
        12 => FontClass::Symbol,
        _ if named(&["slab"]) => FontClass::SlabSerif,
        _ if named(&[
            "sans",
            "grotesk",
            "grotesque",
            "gothic",
            "helvetica",
            "arial",
        ]) =>
        {
            FontClass::SansSerif
        }
        _ if named(&["script", "hand", "brush"]) => FontClass::Script,
        _ if named(&["serif"]) => FontClass::Serif,
        _ => FontClass::Other,
    }
}

/// How unlike two faces look by their PANOSE numbers (0 = alike), counting
/// only the digits both fonts set; `None` when they share none.
pub fn panose_distance(a: &[u8; 10], b: &[u8; 10]) -> Option<u32> {
    let pairs: Vec<(u8, u8)> = a
        .iter()
        .zip(b)
        .skip(1)
        .filter(|(x, y)| **x > 1 && **y > 1)
        .map(|(x, y)| (*x, *y))
        .collect();
    if pairs.is_empty() {
        return None;
    }
    Some(
        pairs
            .iter()
            .map(|(x, y)| u32::from(x.abs_diff(*y)))
            .sum::<u32>()
            * 9
            / pairs.len() as u32,
    )
}

impl Font<'_> {
    /// The face's format, class and PANOSE numbers, as the font menus show and
    /// filter them. Falls back to the serifs of the `l` (else `I`) outline when
    /// the tables and the family name say nothing.
    pub fn kind(&self) -> FaceKind {
        let family = self.face_names().map(|n| n.family).unwrap_or_default();
        let mut kind = read_kind(self, &family);
        if kind.class == FontClass::Other {
            if let Some(serifs) = has_serifs(self) {
                kind.class = if serifs {
                    FontClass::Serif
                } else {
                    FontClass::SansSerif
                };
            }
        }
        kind
    }
}

/// Does the face's "l" (else "I") have serifs: much wider at its foot than
/// mid-stem? `None` when it has neither letter or no usable outline.
fn has_serifs(font: &Font<'_>) -> Option<bool> {
    let gid = ['l', 'I']
        .into_iter()
        .map(|c| font.glyph_for(c))
        .find(|g| *g != 0)?;
    let outlines = font.outlines().ok().flatten()?;
    let glyph = outlines.decode_points(gid as usize).ok().flatten()?;
    let edges = flatten(&glyph.contours)?;
    let (mut xmin, mut xmax, mut ymin, mut ymax) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for &(a, b) in &edges {
        xmin = xmin.min(a.0).min(b.0);
        xmax = xmax.max(a.0).max(b.0);
        ymin = ymin.min(a.1).min(b.1);
        ymax = ymax.max(a.1).max(b.1);
    }
    let height = ymax - ymin;
    if !height.is_finite() || height <= 1.0 {
        return None;
    }
    // The outline is y-up: the foot is near ymin (the baseline).
    let width_at = |y: f64| {
        let xs: Vec<f64> = edges
            .iter()
            .filter(|(a, b)| (a.1 <= y && y < b.1) || (b.1 <= y && y < a.1))
            .map(|(a, b)| a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1))
            .collect();
        let (lo, hi) = xs
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), x| (lo.min(*x), hi.max(*x)));
        (hi > lo).then_some(hi - lo)
    };
    let foot = width_at(ymin + height * 0.02)?;
    let stem = width_at(ymin + height * 0.5)?;
    Some(foot > stem * 1.6)
}

type Pt = (f64, f64);

/// Most edges one glyph's outline may be flattened into; only a hostile
/// outline reaches it.
const MAX_EDGES: usize = 1 << 20;

fn push_edge(edges: &mut Vec<(Pt, Pt)>, a: Pt, b: Pt) -> Option<()> {
    if edges.len() >= MAX_EDGES {
        return None;
    }
    edges.push((a, b));
    Some(())
}

fn push_quad(edges: &mut Vec<(Pt, Pt)>, p0: Pt, c: Pt, p1: Pt) -> Option<()> {
    const STEPS: usize = 8;
    let mut prev = p0;
    for step in 1..=STEPS {
        let t = step as f64 / STEPS as f64;
        let next = quad_at(p0, c, p1, t);
        push_edge(edges, prev, next)?;
        prev = next;
    }
    Some(())
}

fn push_cubic(edges: &mut Vec<(Pt, Pt)>, p0: Pt, c1: Pt, c2: Pt, p1: Pt) -> Option<()> {
    const STEPS: usize = 8;
    let mut prev = p0;
    for step in 1..=STEPS {
        let t = step as f64 / STEPS as f64;
        let next = cubic_at(p0, c1, c2, p1, t);
        push_edge(edges, prev, next)?;
        prev = next;
    }
    Some(())
}

/// Flatten decoded contours into line segments (quadratic/cubic curves sampled
/// at a fixed subdivision; serif detection does not need exact curves).
fn flatten(contours: &[Contour]) -> Option<Vec<(Pt, Pt)>> {
    let mut edges: Vec<(Pt, Pt)> = Vec::new();
    for contour in contours {
        if contour.points.len() < 2 {
            continue;
        }
        let pt = |p: &Point| (f64::from(p.x), f64::from(p.y));
        if contour.cubic {
            // Type 2: [on start, (off c1, off c2, on end | on point)...].
            let mut cur = pt(&contour.points[0]);
            let mut i = 1;
            while i < contour.points.len() {
                let p = &contour.points[i];
                if p.on_curve {
                    let end = pt(p);
                    push_edge(&mut edges, cur, end)?;
                    cur = end;
                    i += 1;
                } else if i + 2 < contour.points.len() {
                    let (c1, c2, end) = (
                        pt(&contour.points[i]),
                        pt(&contour.points[i + 1]),
                        pt(&contour.points[i + 2]),
                    );
                    push_cubic(&mut edges, cur, c1, c2, end)?;
                    cur = end;
                    i += 3;
                } else {
                    break;
                }
            }
        } else {
            // TrueType: cyclic on/off quadratic contour; expand implied midpoints.
            let n = contour.points.len();
            let at = |i: usize| pt(&contour.points[i % n]);
            let is_on = |i: usize| contour.points[i % n].on_curve;
            let first_on = (0..n).find(|&i| is_on(i));
            let start_idx = match first_on {
                Some(i) => i,
                None => {
                    // All off-curve: start at the implied midpoint before point 0.
                    let mid = ((at(n - 1).0 + at(0).0) / 2.0, (at(n - 1).1 + at(0).1) / 2.0);
                    let mut cur = mid;
                    for k in 0..n {
                        let ctrl = at(k);
                        let next_mid = if k + 1 < n {
                            let q = at(k + 1);
                            ((ctrl.0 + q.0) / 2.0, (ctrl.1 + q.1) / 2.0)
                        } else {
                            mid
                        };
                        push_quad(&mut edges, cur, ctrl, next_mid)?;
                        cur = next_mid;
                    }
                    continue;
                }
            };
            let start = at(start_idx);
            let mut cur = start;
            let mut ctrl: Option<Pt> = None;
            for k in 1..n {
                let i = start_idx + k;
                let p = at(i);
                if is_on(i) {
                    match ctrl.take() {
                        Some(c) => push_quad(&mut edges, cur, c, p)?,
                        None => push_edge(&mut edges, cur, p)?,
                    }
                    cur = p;
                } else if let Some(c) = ctrl {
                    let mid = ((c.0 + p.0) / 2.0, (c.1 + p.1) / 2.0);
                    push_quad(&mut edges, cur, c, mid)?;
                    cur = mid;
                    ctrl = Some(p);
                } else {
                    ctrl = Some(p);
                }
            }
            match ctrl {
                Some(c) => push_quad(&mut edges, cur, c, start)?,
                None => push_edge(&mut edges, cur, start)?,
            }
        }
    }
    Some(edges)
}

fn quad_at(p0: Pt, c: Pt, p1: Pt, t: f64) -> Pt {
    let u = 1.0 - t;
    (
        u * u * p0.0 + 2.0 * u * t * c.0 + t * t * p1.0,
        u * u * p0.1 + 2.0 * u * t * c.1 + t * t * p1.1,
    )
}

fn cubic_at(p0: Pt, c1: Pt, c2: Pt, p1: Pt, t: f64) -> Pt {
    let u = 1.0 - t;
    (
        u * u * u * p0.0 + 3.0 * u * u * t * c1.0 + 3.0 * u * t * t * c2.0 + t * t * t * p1.0,
        u * u * u * p0.1 + 3.0 * u * u * t * c1.1 + 3.0 * u * t * t * c2.1 + t * t * t * p1.1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sfnt::testing::{
        font_with, with_fixed_pitch, with_panose, with_table, with_table_u16,
    };

    #[test]
    fn classes_come_from_panose_then_the_ibm_class_then_the_name() {
        let latin = |serif: u8, proportion: u8| [2, serif, 5, proportion, 5, 0, 0, 0, 0, 0];
        assert_eq!(
            classify(&latin(2, 3), 0, false, "Garamond"),
            FontClass::Serif
        );
        assert_eq!(
            classify(&latin(6, 3), 0, false, "Rockwell"),
            FontClass::SlabSerif
        );
        assert_eq!(
            classify(&latin(11, 3), 0, false, "Inter"),
            FontClass::SansSerif
        );
        assert_eq!(
            classify(&latin(11, 9), 0, false, "Inter"),
            FontClass::Monospaced,
            "proportion 9"
        );
        assert_eq!(
            classify(&[3, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, false, "Brush"),
            FontClass::Script
        );
        assert_eq!(
            classify(&[0; 10], 8, false, "Untitled"),
            FontClass::SansSerif,
            "IBM class 8"
        );
        assert_eq!(
            classify(&[0; 10], 0, true, "Untitled"),
            FontClass::Monospaced,
            "post.isFixedPitch"
        );
        assert_eq!(
            classify(&[0; 10], 0, false, "JetBrains Mono"),
            FontClass::Monospaced
        );
        assert_eq!(
            classify(&[0; 10], 0, false, "Roboto Slab"),
            FontClass::SlabSerif
        );
        assert_eq!(classify(&[0; 10], 0, false, "Plain"), FontClass::Other);
        assert_eq!(
            classify(&[0; 10], 0, false, "Mona Sans VF"),
            FontClass::SansSerif
        );
        assert_eq!(classify(&[0; 10], 12, false, "Dingbats"), FontClass::Symbol);
        assert_eq!(classify(&[0; 10], 1, false, "Times"), FontClass::Serif);
        assert_eq!(classify(&[0; 10], 10, false, "Brush"), FontClass::Script);
        assert_eq!(
            classify(&[0; 10], 4, false, "Rockwell"),
            FontClass::SlabSerif
        );
    }

    #[test]
    fn panose_distance_counts_shared_digits() {
        let a = [2, 2, 5, 3, 5, 4, 5, 2, 2, 4];
        assert_eq!(panose_distance(&a, &a), Some(0));
        let b = [2, 11, 5, 3, 5, 4, 5, 2, 2, 4];
        assert!(panose_distance(&a, &b).is_some_and(|d| d > 0));
        assert_eq!(
            panose_distance(&a, &[0; 10]),
            None,
            "no PANOSE: nothing to compare"
        );
    }

    #[test]
    fn read_kind_reads_format_panose_class_and_fixed_pitch() {
        let base = font_with("Fixture", &['A']).unwrap();
        let kind = Font::from_bytes(&base).unwrap().kind();
        assert_eq!(kind.format, FontFormat::TrueType);
        assert_eq!(kind.class, FontClass::SansSerif);
        assert_eq!(kind.panose[0], 2);

        let variable = with_table(&base, *b"fvar", vec![0; 4]).unwrap();
        assert_eq!(
            Font::from_bytes(&variable).unwrap().kind().format,
            FontFormat::Variable
        );
        let cff = with_table(&base, *b"CFF ", vec![0; 4]).unwrap();
        assert_eq!(
            Font::from_bytes(&cff).unwrap().kind().format,
            FontFormat::OpenType
        );
        let color = with_table(&cff, *b"COLR", vec![0; 4]).unwrap();
        assert_eq!(
            Font::from_bytes(&color).unwrap().kind().format,
            FontFormat::Color
        );
        let color_var = with_table(&variable, *b"sbix", vec![0; 4]).unwrap();
        assert_eq!(
            Font::from_bytes(&color_var).unwrap().kind().format,
            FontFormat::Color
        );

        let mono = with_fixed_pitch(base.clone()).unwrap();
        assert_eq!(
            Font::from_bytes(&mono).unwrap().kind().class,
            FontClass::Monospaced
        );

        // Zero PANOSE and zero IBM family class: the tables say nothing.
        let unnamed =
            with_table_u16(with_panose(base.clone(), [0; 10]).unwrap(), b"OS/2", 30, 0).unwrap();
        let f = Font::from_bytes(&unnamed).unwrap();
        assert_eq!(read_kind(&f, "Plain").class, FontClass::Other);
        assert_eq!(read_kind(&f, "Roboto Slab").class, FontClass::SlabSerif);
        // IBM family class 8 (sans serif) at OS/2 offset 30 (high byte).
        let ibm = with_table_u16(unnamed, b"OS/2", 30, 8 << 8).unwrap();
        assert_eq!(
            Font::from_bytes(&ibm).unwrap().kind().class,
            FontClass::SansSerif
        );
    }

    #[test]
    fn outline_serifs_classify_a_font_whose_tables_say_nothing() {
        // The built-in fixture's 'l' is a plain rectangle (no foot): sans.
        let base = with_table_u16(
            with_panose(font_with("Plain", &['A', 'l', 'I']).unwrap(), [0; 10]).unwrap(),
            b"OS/2",
            30,
            0,
        )
        .unwrap();
        let f = Font::from_bytes(&base).unwrap();
        assert_eq!(f.kind().class, FontClass::SansSerif);
    }
}
