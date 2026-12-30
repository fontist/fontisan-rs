//! Fontspector parity wave 19: the outline-oriented Google Fonts checks,
//! `missing_small_caps_glyphs`, `overlaps_bit`, `unreachable_glyphs`,
//! `arabic_high_hamza`, `case_mapping` and `dotted_circle`. The Ruby audit
//! checks are the reference; every message, condition and order matches.

use std::collections::{HashMap, HashSet};

use crate::audit::ruby::{check_error, fixed};
use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::{Font, Hmtx, Os2, OutlineKind, Outlines, Post, Tag};

// ── Shared issue helpers ───────────────────────────────────────────────────

fn err(code: &str, message: impl Into<String>, loc: &str) -> Issue {
    Issue::new(code, Severity::Error, message).at(loc)
}

fn warn(code: &str, message: impl Into<String>, loc: &str) -> Issue {
    Issue::new(code, Severity::Warning, message).at(loc)
}

fn bullet_list(items: &[String]) -> String {
    items
        .iter()
        .map(|i| format!("* {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn num_glyphs(font: &Font<'_>) -> u32 {
    font.maxp()
        .ok()
        .flatten()
        .map(|m| u32::from(m.num_glyphs))
        .unwrap_or(0)
}

fn cmap_mappings(font: &Font<'_>) -> Vec<(u32, u32)> {
    font.cmap()
        .ok()
        .flatten()
        .map(|c| c.mappings())
        .unwrap_or_default()
}

fn reverse_codepoints(mappings: &[(u32, u32)]) -> HashMap<u32, u32> {
    let mut reverse = HashMap::new();
    for &(cp, gid) in mappings {
        reverse.insert(gid, cp);
    }
    reverse
}

// ── Glyph names (the audit's GlyphNames: post names, CFF charset, synth) ───

const POST_V1: u32 = 0x0001_0000;
const POST_V2: u32 = 0x0002_0000;

fn truncate63(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let cut = &bytes[..bytes.len().min(63)];
    match std::str::from_utf8(cut) {
        Ok(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    }
}

fn normalize_post_name(name: Option<String>) -> Option<String> {
    let name = name?;
    if name.is_empty() || !name.is_ascii() {
        return None;
    }
    truncate63(&name)
}

fn post_lookup_name(post: &Post, gid: usize) -> Option<String> {
    let raw = post.version_raw as u32;
    if raw == POST_V1 {
        return crate::sfnt::standard_names::STANDARD_NAMES
            .get(gid)
            .map(|s| (*s).to_string());
    }
    if raw != POST_V2 {
        return None;
    }
    let num_names = usize::from(post.num_glyphs_v2.unwrap_or(0));
    if gid >= num_names {
        return None;
    }
    let data = &post.remaining_data;
    let index_bytes = data.get(gid * 2..gid * 2 + 2)?;
    let index = usize::from(u16::from_be_bytes([index_bytes[0], index_bytes[1]]));
    if index < 258 {
        return crate::sfnt::standard_names::STANDARD_NAMES
            .get(index)
            .map(|s| (*s).to_string());
    }
    let target = index - 258;
    let mut pos = num_names * 2;
    for _ in 0..target {
        let len = usize::from(*data.get(pos)?);
        pos = pos.checked_add(1 + len)?;
        if pos > data.len() {
            return None;
        }
    }
    let len = usize::from(*data.get(pos)?);
    let bytes = data.get(pos + 1..pos + 1 + len)?;
    if !bytes.is_ascii() {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn post_glyph_names(post: &Post) -> Option<Vec<Option<String>>> {
    let raw = post.version_raw as u32;
    if raw == POST_V1 {
        return Some(
            crate::sfnt::standard_names::STANDARD_NAMES
                .iter()
                .map(|s| Some((*s).to_string()))
                .collect(),
        );
    }
    if raw != POST_V2 {
        return None;
    }
    let num_names = usize::from(post.num_glyphs_v2.unwrap_or(0));
    if num_names == 0 {
        return None;
    }
    Some(
        (0..num_names)
            .map(|gid| normalize_post_name(post_lookup_name(post, gid)))
            .collect(),
    )
}

fn cff_glyph_names(font: &Font<'_>) -> Option<Vec<Option<String>>> {
    if !font.has_table("CFF ") {
        return None;
    }
    let cff = font.cff().ok().flatten()?;
    let raw_names = cff.charset_glyph_names(0)?;
    Some(
        raw_names
            .into_iter()
            .map(|name| {
                let name = name?;
                if name.is_empty() {
                    None
                } else {
                    truncate63(&name)
                }
            })
            .collect(),
    )
}

struct GlyphNameTable {
    names: Option<Vec<Option<String>>>,
    num_glyphs: u32,
}

impl GlyphNameTable {
    fn new(font: &Font<'_>) -> Self {
        let num_glyphs = num_glyphs(font);
        let names = font
            .post()
            .ok()
            .flatten()
            .and_then(|p| {
                let raw = p.version_raw as u32;
                let has = if raw == POST_V1 {
                    true
                } else if raw == POST_V2 {
                    p.num_glyphs_v2.unwrap_or(0) > 0
                } else {
                    false
                };
                has.then(|| post_glyph_names(&p)).flatten()
            })
            .or_else(|| cff_glyph_names(font));
        Self { names, num_glyphs }
    }

    fn name_or_glyph(&self, gid: u32) -> String {
        if gid >= self.num_glyphs {
            return format!("glyph{gid}");
        }
        let found = self
            .names
            .as_ref()
            .and_then(|names| names.get(gid as usize).cloned().flatten());
        found.unwrap_or_else(|| format!("glyph{gid}"))
    }
}

fn glyph_name_with_codepoint(
    names: &GlyphNameTable,
    reverse: &HashMap<u32, u32>,
    gid: u32,
) -> String {
    let name = names.name_or_glyph(gid);
    match reverse.get(&gid) {
        Some(cp) => format!("{name} (U+{cp:04X})"),
        None => name,
    }
}

// ── Path model (kurbo PathSeg equivalents) ────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pt {
    x: f64,
    y: f64,
}

impl Pt {
    fn from_i32(x: i32, y: i32) -> Self {
        Pt {
            x: f64::from(x),
            y: f64::from(y),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Seg {
    Line { p0: Pt, p1: Pt },
    Quad { p0: Pt, p1: Pt, p2: Pt },
    Cubic { p0: Pt, p1: Pt, p2: Pt, p3: Pt },
}

#[derive(Clone, Debug)]
struct PathContour {
    start: Pt,
    segs: Vec<Seg>,
}

fn midpoint_i32(a: i32, b: i32) -> i32 {
    a.wrapping_add(b) / 2
}

fn build_quad_contour(points: &[crate::sfnt::Point]) -> Option<PathContour> {
    let len = points.len();
    if len == 0 {
        return None;
    }
    let first = points[0];
    let (start, base, count) = if first.on_curve {
        ((first.x, first.y), 1usize, len - 1)
    } else {
        let last = points[len - 1];
        if last.on_curve {
            ((last.x, last.y), 0usize, len - 1)
        } else {
            (
                (midpoint_i32(last.x, first.x), midpoint_i32(last.y, first.y)),
                0usize,
                len,
            )
        }
    };
    let mut segs = Vec::new();
    let mut cur: (i32, i32) = start;
    let mut pending: Option<(i32, i32)> = None;
    for k in 0..count {
        let p = points[(base + k) % len];
        let pxy = (p.x, p.y);
        if let Some(pend) = pending {
            if p.on_curve {
                segs.push(Seg::Quad {
                    p0: Pt::from_i32(cur.0, cur.1),
                    p1: Pt::from_i32(pend.0, pend.1),
                    p2: Pt::from_i32(pxy.0, pxy.1),
                });
                cur = pxy;
                pending = None;
            } else {
                let mid = (midpoint_i32(pend.0, p.x), midpoint_i32(pend.1, p.y));
                segs.push(Seg::Quad {
                    p0: Pt::from_i32(cur.0, cur.1),
                    p1: Pt::from_i32(pend.0, pend.1),
                    p2: Pt::from_i32(mid.0, mid.1),
                });
                cur = mid;
                pending = Some(pxy);
            }
        } else if p.on_curve {
            segs.push(Seg::Line {
                p0: Pt::from_i32(cur.0, cur.1),
                p1: Pt::from_i32(pxy.0, pxy.1),
            });
            cur = pxy;
        } else {
            pending = Some(pxy);
        }
    }
    if let Some(pend) = pending {
        segs.push(Seg::Quad {
            p0: Pt::from_i32(cur.0, cur.1),
            p1: Pt::from_i32(pend.0, pend.1),
            p2: Pt::from_i32(start.0, start.1),
        });
    } else if cur != start {
        segs.push(Seg::Line {
            p0: Pt::from_i32(cur.0, cur.1),
            p1: Pt::from_i32(start.0, start.1),
        });
    }
    Some(PathContour {
        start: Pt::from_i32(start.0, start.1),
        segs,
    })
}

fn build_cubic_contour(points: &[crate::sfnt::Point]) -> Option<PathContour> {
    if points.is_empty() || !points[0].on_curve {
        return None;
    }
    let start = (points[0].x, points[0].y);
    let mut cur = start;
    let mut segs = Vec::new();
    let mut i = 1usize;
    while i < points.len() {
        let p = points[i];
        if p.on_curve {
            segs.push(Seg::Line {
                p0: Pt::from_i32(cur.0, cur.1),
                p1: Pt::from_i32(p.x, p.y),
            });
            cur = (p.x, p.y);
            i += 1;
        } else if i + 2 < points.len() && !points[i + 1].on_curve && points[i + 2].on_curve {
            let c1 = points[i];
            let c2 = points[i + 1];
            let e = points[i + 2];
            segs.push(Seg::Cubic {
                p0: Pt::from_i32(cur.0, cur.1),
                p1: Pt::from_i32(c1.x, c1.y),
                p2: Pt::from_i32(c2.x, c2.y),
                p3: Pt::from_i32(e.x, e.y),
            });
            cur = (e.x, e.y);
            i += 3;
        } else {
            break;
        }
    }
    if cur != start {
        segs.push(Seg::Line {
            p0: Pt::from_i32(cur.0, cur.1),
            p1: Pt::from_i32(start.0, start.1),
        });
    }
    Some(PathContour {
        start: Pt::from_i32(start.0, start.1),
        segs,
    })
}

fn contours_for(outlines: &Outlines<'_>, gid: u32) -> Vec<PathContour> {
    let Ok(Some(outline)) = outlines.decode_points(gid as usize) else {
        return Vec::new();
    };
    let cubic = matches!(outlines.kind, OutlineKind::Cff | OutlineKind::Cff2);
    outline
        .contours
        .iter()
        .filter_map(|c| {
            if cubic {
                build_cubic_contour(&c.points)
            } else {
                build_quad_contour(&c.points)
            }
        })
        .collect()
}

fn seg_startpoint(seg: &Seg) -> Pt {
    match *seg {
        Seg::Line { p0, .. } | Seg::Quad { p0, .. } | Seg::Cubic { p0, .. } => p0,
    }
}

fn seg_endpoint(seg: &Seg) -> Pt {
    match *seg {
        Seg::Line { p1, .. } => p1,
        Seg::Quad { p2, .. } => p2,
        Seg::Cubic { p3, .. } => p3,
    }
}

fn contour_points(contour: &PathContour) -> Vec<Pt> {
    let mut pts = vec![contour.start];
    pts.extend(contour.segs.iter().map(seg_endpoint));
    pts
}

fn seg_eval(seg: &Seg, t: f64) -> Pt {
    match *seg {
        Seg::Line { p0, p1 } => Pt {
            x: p0.x + (p1.x - p0.x) * t,
            y: p0.y + (p1.y - p0.y) * t,
        },
        Seg::Quad { p0, p1, p2 } => {
            let mt = 1.0 - t;
            Pt {
                x: p0.x * (mt * mt) + (p1.x * (mt * 2.0) + p2.x * t) * t,
                y: p0.y * (mt * mt) + (p1.y * (mt * 2.0) + p2.y * t) * t,
            }
        }
        Seg::Cubic { p0, p1, p2, p3 } => {
            let mt = 1.0 - t;
            Pt {
                x: p0.x * (mt * mt * mt)
                    + (p1.x * (mt * mt * 3.0) + (p2.x * (mt * 3.0) + p3.x * t) * t) * t,
                y: p0.y * (mt * mt * mt)
                    + (p1.y * (mt * mt * 3.0) + (p2.y * (mt * 3.0) + p3.y * t) * t) * t,
            }
        }
    }
}

fn seg_deriv(seg: &Seg, t: f64) -> (f64, f64) {
    match *seg {
        Seg::Line { p0, p1 } => (p1.x - p0.x, p1.y - p0.y),
        Seg::Quad { p0, p1, p2 } => {
            let ax = 2.0 * (p1.x - p0.x);
            let ay = 2.0 * (p1.y - p0.y);
            let bx = 2.0 * (p2.x - p1.x);
            let by = 2.0 * (p2.y - p1.y);
            (ax + (bx - ax) * t, ay + (by - ay) * t)
        }
        Seg::Cubic { p0, p1, p2, p3 } => {
            let q0x = 3.0 * (p1.x - p0.x);
            let q0y = 3.0 * (p1.y - p0.y);
            let q1x = 3.0 * (p2.x - p1.x);
            let q1y = 3.0 * (p2.y - p1.y);
            let q2x = 3.0 * (p3.x - p2.x);
            let q2y = 3.0 * (p3.y - p2.y);
            let mt = 1.0 - t;
            (
                q0x * (mt * mt) + (q1x * (mt * 2.0) + q2x * t) * t,
                q0y * (mt * mt) + (q1y * (mt * 2.0) + q2y * t) * t,
            )
        }
    }
}

fn seg_signed_area(seg: &Seg) -> f64 {
    match *seg {
        Seg::Line { p0, p1 } => (p0.x * p1.y - p0.y * p1.x) * 0.5,
        Seg::Quad { p0, p1, p2 } => {
            (p0.x * (2.0 * p1.y + p2.y) + 2.0 * p1.x * (p2.y - p0.y) - p2.x * (p0.y + 2.0 * p1.y))
                * (1.0 / 6.0)
        }
        Seg::Cubic { p0, p1, p2, p3 } => {
            (p0.x * (6.0 * p1.y + 3.0 * p2.y + p3.y)
                + 3.0 * (p1.x * (-2.0 * p0.y + p2.y + p3.y) - p2.x * (p0.y + p1.y - 2.0 * p3.y))
                - p3.x * (p0.y + 3.0 * p1.y + 6.0 * p2.y))
                * (1.0 / 20.0)
        }
    }
}

fn contour_area(contour: &PathContour) -> f64 {
    contour.segs.iter().map(seg_signed_area).sum()
}

fn quad_extrema(p0: f64, p1: f64, p2: f64) -> Vec<f64> {
    let d0 = p1 - p0;
    let d1 = p2 - p1;
    let dd = d1 - d0;
    let mut out = Vec::new();
    if dd != 0.0 {
        let t = -d0 / dd;
        if t > 0.0 && t < 1.0 {
            out.push(t);
        }
    }
    out
}

fn solve_quadratic(c0: f64, c1: f64, c2: f64) -> Vec<f64> {
    let mut result = Vec::new();
    let recip = 1.0 / c2;
    let sc0 = c0 * recip;
    let sc1 = c1 * recip;
    if !sc0.is_finite() || !sc1.is_finite() {
        let root = -c0 / c1;
        if root.is_finite() {
            result.push(root);
        } else if c0 == 0.0 && c1 == 0.0 {
            result.push(0.0);
        }
        return result;
    }
    let arg = sc1 * sc1 - 4.0 * sc0;
    let root1 = if !arg.is_finite() {
        -sc1
    } else if arg < 0.0 {
        return result;
    } else if arg == 0.0 {
        result.push(-0.5 * sc1);
        return result;
    } else {
        -0.5 * (sc1 + arg.sqrt().copysign(sc1))
    };
    let root2 = sc0 / root1;
    if root2.is_finite() {
        if root2 > root1 {
            result.push(root1);
            result.push(root2);
        } else {
            result.push(root2);
            result.push(root1);
        }
    } else {
        result.push(root1);
    }
    result
}

fn cubic_extrema(p0: f64, p1: f64, p2: f64, p3: f64) -> Vec<f64> {
    let mut result = Vec::new();
    let d0 = p1 - p0;
    let d1 = p2 - p1;
    let d2 = p3 - p2;
    let a = d0 - 2.0 * d1 + d2;
    let b = 2.0 * (d1 - d0);
    let c = d0;
    for t in solve_quadratic(c, b, a) {
        if t > 0.0 && t < 1.0 {
            result.push(t);
        }
    }
    result.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    result
}

fn seg_bbox(seg: &Seg) -> [f64; 4] {
    match *seg {
        Seg::Line { p0, p1 } => [
            p0.x.min(p1.x),
            p0.y.min(p1.y),
            p0.x.max(p1.x),
            p0.y.max(p1.y),
        ],
        Seg::Quad { p0, p1, p2 } => {
            let mut bx0 = p0.x.min(p2.x);
            let mut by0 = p0.y.min(p2.y);
            let mut bx1 = p0.x.max(p2.x);
            let mut by1 = p0.y.max(p2.y);
            for t in quad_extrema(p0.x, p1.x, p2.x)
                .into_iter()
                .chain(quad_extrema(p0.y, p1.y, p2.y))
            {
                let p = seg_eval(seg, t);
                bx0 = bx0.min(p.x);
                by0 = by0.min(p.y);
                bx1 = bx1.max(p.x);
                by1 = by1.max(p.y);
            }
            [bx0, by0, bx1, by1]
        }
        Seg::Cubic { p0, p1, p2, p3 } => {
            let mut bx0 = p0.x.min(p3.x);
            let mut by0 = p0.y.min(p3.y);
            let mut bx1 = p0.x.max(p3.x);
            let mut by1 = p0.y.max(p3.y);
            for t in cubic_extrema(p0.x, p1.x, p2.x, p3.x)
                .into_iter()
                .chain(cubic_extrema(p0.y, p1.y, p2.y, p3.y))
            {
                let p = seg_eval(seg, t);
                bx0 = bx0.min(p.x);
                by0 = by0.min(p.y);
                bx1 = bx1.max(p.x);
                by1 = by1.max(p.y);
            }
            [bx0, by0, bx1, by1]
        }
    }
}

fn contour_bbox(contour: &PathContour) -> [f64; 4] {
    if contour.segs.is_empty() {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let mut bbox: Option<[f64; 4]> = None;
    for seg in &contour.segs {
        let bb = seg_bbox(seg);
        bbox = Some(match bbox {
            Some(b) => [
                b[0].min(bb[0]),
                b[1].min(bb[1]),
                b[2].max(bb[2]),
                b[3].max(bb[3]),
            ],
            None => bb,
        });
    }
    bbox.unwrap_or([0.0, 0.0, 0.0, 0.0])
}

// ── Arclength (kurbo ParamCurveArclen) ─────────────────────────────────────

const GL_8: [(f64, f64); 8] = [
    (0.362683783378362, -0.1834346424956498),
    (0.362683783378362, 0.1834346424956498),
    (0.3137066458778873, -0.525532409916329),
    (0.3137066458778873, 0.525532409916329),
    (0.2223810344533745, -0.7966664774136267),
    (0.2223810344533745, 0.7966664774136267),
    (0.1012285362903763, -0.9602898564975363),
    (0.1012285362903763, 0.9602898564975363),
];
const GL_8_HALF: [(f64, f64); 4] = [
    (0.362683783378362, 0.1834346424956498),
    (0.3137066458778873, 0.525532409916329),
    (0.2223810344533745, 0.7966664774136267),
    (0.1012285362903763, 0.9602898564975363),
];
const GL_16_HALF: [(f64, f64); 8] = [
    (0.1894506104550685, 0.0950125098376374),
    (0.1826034150449236, 0.2816035507792589),
    (0.1691565193950025, 0.4580167776572274),
    (0.1495959888165767, 0.6178762444026438),
    (0.1246289712555339, 0.755404408355003),
    (0.0951585116824928, 0.8656312023878318),
    (0.0622535239386479, 0.9445750230732326),
    (0.0271524594117541, 0.9894009349916499),
];
const GL_24_HALF: [(f64, f64); 12] = [
    (0.1279381953467522, 0.0640568928626056),
    (0.1258374563468283, 0.1911188674736163),
    (0.1216704729278034, 0.3150426796961634),
    (0.1155056680537256, 0.4337935076260451),
    (0.1074442701159656, 0.5454214713888396),
    (0.0976186521041139, 0.6480936519369755),
    (0.0861901615319533, 0.7401241915785544),
    (0.0733464814110803, 0.820001985973903),
    (0.0592985849154368, 0.8864155270044011),
    (0.0442774388174198, 0.9382745520027328),
    (0.0285313886289337, 0.9747285559713095),
    (0.0123412297999872, 0.9951872199970213),
];

fn hypot(x: f64, y: f64) -> f64 {
    (x * x + y * y).sqrt()
}

fn quad_arclen(seg: &Seg) -> f64 {
    let Seg::Quad { p0, p1, p2 } = *seg else {
        return 0.0;
    };
    let d2x = p0.x - 2.0 * p1.x + p2.x;
    let d2y = p0.y - 2.0 * p1.y + p2.y;
    let a = d2x * d2x + d2y * d2y;
    let d1x = p1.x - p0.x;
    let d1y = p1.y - p0.y;
    let c = d1x * d1x + d1y * d1y;
    if a < 5e-4 * c {
        let v0 = hypot(
            -0.492943519233745 * p0.x + 0.430331482911935 * p1.x + 0.0626120363218102 * p2.x,
            -0.492943519233745 * p0.y + 0.430331482911935 * p1.y + 0.0626120363218102 * p2.y,
        );
        let v1 = hypot(
            (p2.x - p0.x) * 0.4444444444444444,
            (p2.y - p0.y) * 0.4444444444444444,
        );
        let v2 = hypot(
            -0.0626120363218102 * p0.x - 0.430331482911935 * p1.x + 0.492943519233745 * p2.x,
            -0.0626120363218102 * p0.y - 0.430331482911935 * p1.y + 0.492943519233745 * p2.y,
        );
        return v0 + v1 + v2;
    }
    let b = 2.0 * (d2x * d1x + d2y * d1y);
    let sabc = (a + b + c).sqrt();
    let a2 = a.powf(-0.5);
    let a32 = a2 * a2 * a2;
    let c2 = 2.0 * c.sqrt();
    let ba_c2 = b * a2 + c2;
    let v0 = 0.25 * a2 * a2 * b * (2.0 * sabc - c2) + sabc;
    if ba_c2 * a2 < 1e-13 {
        v0
    } else {
        v0 + 0.25 * a32 * (4.0 * c * a - b * b) * (((2.0 * a + b) * a2 + 2.0 * sabc) / ba_c2).ln()
    }
}

fn arclen_quadrature_core(
    coeffs: &[(f64, f64)],
    dm: (f64, f64),
    dm1: (f64, f64),
    dm2: (f64, f64),
) -> f64 {
    coeffs
        .iter()
        .map(|&(wi, xi)| {
            let dx = dm.0 + dm2.0 * (xi * xi);
            let dy = dm.1 + dm2.1 * (xi * xi);
            let dpx = hypot(dx + dm1.0 * xi, dy + dm1.1 * xi);
            let dmx = hypot(dx - dm1.0 * xi, dy - dm1.1 * xi);
            (2.25f64.sqrt() * wi) * (dpx + dmx)
        })
        .sum()
}

fn cubic_subsegment(seg: &Seg, t0: f64, t1: f64) -> Seg {
    let p0 = seg_eval(seg, t0);
    let p3 = seg_eval(seg, t1);
    let d0 = seg_deriv(seg, t0);
    let d1 = seg_deriv(seg, t1);
    let scale = (t1 - t0) * (1.0 / 3.0);
    let p1 = Pt {
        x: p0.x + scale * d0.0,
        y: p0.y + scale * d0.1,
    };
    let p2 = Pt {
        x: p3.x - scale * d1.0,
        y: p3.y - scale * d1.1,
    };
    Seg::Cubic { p0, p1, p2, p3 }
}

fn arclen_rec(seg: &Seg, accuracy: f64, depth: usize) -> f64 {
    let Seg::Cubic { p0, p1, p2, p3 } = *seg else {
        return 0.0;
    };
    let d03 = (p3.x - p0.x, p3.y - p0.y);
    let d01 = (p1.x - p0.x, p1.y - p0.y);
    let d12 = (p2.x - p1.x, p2.y - p1.y);
    let d23 = (p3.x - p2.x, p3.y - p2.y);
    let lp_lc =
        hypot(d01.0, d01.1) + hypot(d12.0, d12.1) + hypot(d23.0, d23.1) - hypot(d03.0, d03.1);
    let dd1 = (d12.0 - d01.0, d12.1 - d01.1);
    let dd2 = (d23.0 - d12.0, d23.1 - d12.1);
    let dmx = 0.25 * (d01.0 + d23.0) + 0.5 * d12.0;
    let dmy = 0.25 * (d01.1 + d23.1) + 0.5 * d12.1;
    let dm1x = 0.5 * (dd2.0 + dd1.0);
    let dm1y = 0.5 * (dd2.1 + dd1.1);
    let dm2x = 0.25 * (dd2.0 - dd1.0);
    let dm2y = 0.25 * (dd2.1 - dd1.1);
    let est: f64 = GL_8
        .iter()
        .map(|&(wi, xi)| {
            let dx = dmx + dm1x * xi + dm2x * (xi * xi);
            let dy = dmy + dm1y * xi + dm2y * (xi * xi);
            let d_norm2 = dx * dx + dy * dy;
            let qx = dm1x + dm2x * (2.0 * xi);
            let qy = dm1y + dm2y * (2.0 * xi);
            let dd_norm2 = qx * qx + qy * qy;
            wi * (dd_norm2 / d_norm2)
        })
        .sum();
    let est3 = est * est * est;
    let est_gauss8_error = (est3 * 2.5e-6).min(3e-2) * lp_lc;
    if est_gauss8_error < accuracy {
        return arclen_quadrature_core(&GL_8_HALF, (dmx, dmy), (dm1x, dm1y), (dm2x, dm2y));
    }
    let est_gauss16_error = (est3 * est3 * 1.5e-11).min(9e-3) * lp_lc;
    if est_gauss16_error < accuracy {
        return arclen_quadrature_core(&GL_16_HALF, (dmx, dmy), (dm1x, dm1y), (dm2x, dm2y));
    }
    let est_gauss24_error = (est3 * est3 * est3 * 3.5e-16).min(3.5e-3) * lp_lc;
    if est_gauss24_error < accuracy || depth >= 20 {
        return arclen_quadrature_core(&GL_24_HALF, (dmx, dmy), (dm1x, dm1y), (dm2x, dm2y));
    }
    let c0 = cubic_subsegment(seg, 0.0, 0.5);
    let c1 = cubic_subsegment(seg, 0.5, 1.0);
    arclen_rec(&c0, accuracy * 0.5, depth + 1) + arclen_rec(&c1, accuracy * 0.5, depth + 1)
}

fn seg_arclen(seg: &Seg, accuracy: f64) -> f64 {
    match *seg {
        Seg::Line { p0, p1 } => hypot(p1.x - p0.x, p1.y - p0.y),
        Seg::Quad { .. } => quad_arclen(seg),
        Seg::Cubic { .. } => arclen_rec(seg, accuracy, 0),
    }
}

fn contour_perimeter(contour: &PathContour, accuracy: f64) -> f64 {
    contour
        .segs
        .iter()
        .map(|seg| seg_arclen(seg, accuracy))
        .sum()
}

// ── PathSeg debug rendering ────────────────────────────────────────────────

fn pt_debug(p: Pt) -> String {
    format!("({:?}, {:?})", p.x, p.y)
}

fn seg_debug(seg: &Seg) -> String {
    match *seg {
        Seg::Line { p0, p1 } => {
            format!(
                "Line(Line {{ p0: {}, p1: {} }})",
                pt_debug(p0),
                pt_debug(p1)
            )
        }
        Seg::Quad { p0, p1, p2 } => format!(
            "Quad(QuadBez {{ p0: {}, p1: {}, p2: {} }})",
            pt_debug(p0),
            pt_debug(p1),
            pt_debug(p2)
        ),
        Seg::Cubic { p0, p1, p2, p3 } => format!(
            "Cubic(CubicBez {{ p0: {}, p1: {}, p2: {}, p3: {} }})",
            pt_debug(p0),
            pt_debug(p1),
            pt_debug(p2),
            pt_debug(p3)
        ),
    }
}

// ── Flattening and overlap detection ──────────────────────────────────────

const QUAD_STEPS: usize = 8;
const CUBIC_STEPS: usize = 16;
const OVERLAP_EPSILON: f64 = 1e-9;
const OVERLAP_OFFSET: f64 = 1e-4;

fn flatten_contour(contour: &PathContour) -> Vec<Pt> {
    let mut pts = vec![contour.start];
    for seg in &contour.segs {
        match *seg {
            Seg::Line { p1, .. } => pts.push(p1),
            Seg::Quad { p0, p1, p2 } => {
                for i in 1..=QUAD_STEPS {
                    let t = i as f64 / QUAD_STEPS as f64;
                    let mt = 1.0 - t;
                    pts.push(Pt {
                        x: mt * mt * p0.x + 2.0 * mt * t * p1.x + t * t * p2.x,
                        y: mt * mt * p0.y + 2.0 * mt * t * p1.y + t * t * p2.y,
                    });
                }
            }
            Seg::Cubic { p0, p1, p2, p3 } => {
                for i in 1..=CUBIC_STEPS {
                    let t = i as f64 / CUBIC_STEPS as f64;
                    let mt = 1.0 - t;
                    let mt3 = mt * mt * mt;
                    let t3 = t * t * t;
                    pts.push(Pt {
                        x: mt3 * p0.x
                            + 3.0 * mt * mt * t * p1.x
                            + 3.0 * mt * t * t * p2.x
                            + t3 * p3.x,
                        y: mt3 * p0.y
                            + 3.0 * mt * mt * t * p1.y
                            + 3.0 * mt * t * t * p2.y
                            + t3 * p3.y,
                    });
                }
            }
        }
    }
    let last = *pts.last().unwrap_or(&contour.start);
    if last != contour.start {
        pts.push(contour.start);
    }
    pts
}

fn polygon_area(poly: &[Pt]) -> f64 {
    let mut s = 0.0;
    for i in 0..poly.len().saturating_sub(1) {
        let a = poly[i];
        let b = poly[i + 1];
        s += a.x * b.y - b.x * a.y;
    }
    s / 2.0
}

fn orient(a: Pt, b: Pt, c: Pt) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn point_in_polygon_winding(pt: Pt, poly: &[Pt]) -> i32 {
    let mut wn = 0i32;
    for i in 0..poly.len().saturating_sub(1) {
        let a = poly[i];
        let b = poly[i + 1];
        let cross = (b.x - a.x) * (pt.y - a.y) - (b.y - a.y) * (pt.x - a.x);
        if a.y <= pt.y {
            if b.y > pt.y && cross > 0.0 {
                wn += 1;
            }
        } else if b.y <= pt.y && cross < 0.0 {
            wn -= 1;
        }
    }
    wn
}

fn winding_over_polys(pt: Pt, polys: &[Vec<Pt>]) -> i32 {
    polys.iter().map(|p| point_in_polygon_winding(pt, p)).sum()
}

fn edge_sample_hits_even(a: Pt, b: Pt, polys: &[Vec<Pt>]) -> bool {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let ln = hypot(dx, dy);
    if ln == 0.0 {
        return false;
    }
    let nx = -dy / ln;
    let ny = dx / ln;
    let mx = (a.x + b.x) / 2.0;
    let my = (a.y + b.y) / 2.0;
    for sgn in [1.0f64, -1.0f64] {
        let w = winding_over_polys(
            Pt {
                x: mx + sgn * OVERLAP_OFFSET * nx,
                y: my + sgn * OVERLAP_OFFSET * ny,
            },
            polys,
        );
        if w != 0 && w % 2 == 0 {
            return true;
        }
    }
    false
}

struct Edge {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    ci: usize,
    ei: usize,
    n: usize,
    a: Pt,
    b: Pt,
}

fn gather_crossings(polys: &[Vec<Pt>]) -> (bool, HashMap<(usize, usize), Vec<f64>>) {
    let mut edges: Vec<Edge> = Vec::new();
    for (ci, poly) in polys.iter().enumerate() {
        let n = poly.len().saturating_sub(1);
        for ei in 0..n {
            let a = poly[ei];
            let b = poly[ei + 1];
            edges.push(Edge {
                x0: a.x.min(b.x),
                x1: a.x.max(b.x),
                y0: a.y.min(b.y),
                y1: a.y.max(b.y),
                ci,
                ei,
                n,
                a,
                b,
            });
        }
    }
    edges.sort_by(|p, q| {
        p.x0.partial_cmp(&q.x0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(p.ci.cmp(&q.ci))
            .then(p.ei.cmp(&q.ei))
    });
    let mut splits: HashMap<(usize, usize), Vec<f64>> = HashMap::new();
    let add_split = |splits: &mut HashMap<(usize, usize), Vec<f64>>, key, t: f64| {
        let entry = splits.entry(key).or_default();
        for v in [t, t - 1e-7, t + 1e-7] {
            entry.push(v.clamp(0.0, 1.0));
        }
    };
    let mut crossed = false;
    let m = edges.len();
    for i in 0..m {
        let a = edges[i].a;
        let b = edges[i].b;
        let x1 = edges[i].x1;
        let y0 = edges[i].y0;
        let y1 = edges[i].y1;
        let ci = edges[i].ci;
        let ei = edges[i].ei;
        let ni = edges[i].n;
        for e in edges.iter().skip(i + 1) {
            if e.x0 > x1 {
                break;
            }
            if e.y1 < y0 || y1 < e.y0 {
                continue;
            }
            if ci == e.ci && (e.ei == ei + 1 || (ei == 0 && e.ei == ni - 1)) {
                continue;
            }
            let c = e.a;
            let d = e.b;
            let cj = e.ci;
            let ej = e.ei;
            let mut hit = false;
            let o1 = orient(a, b, c);
            let o2 = orient(a, b, d);
            let o3 = orient(c, d, a);
            let o4 = orient(c, d, b);
            if ((o1 > 0.0 && o2 < 0.0) || (o1 < 0.0 && o2 > 0.0))
                && ((o3 > 0.0 && o4 < 0.0) || (o3 < 0.0 && o4 > 0.0))
            {
                let rx = b.x - a.x;
                let ry = b.y - a.y;
                let sx = d.x - c.x;
                let sy = d.y - c.y;
                let denom = rx * sy - ry * sx;
                if denom != 0.0 {
                    let t = ((c.x - a.x) * sy - (c.y - a.y) * sx) / denom;
                    let u = ((c.x - a.x) * ry - (c.y - a.y) * rx) / denom;
                    add_split(&mut splits, (ci, ei), t);
                    add_split(&mut splits, (cj, ej), u);
                }
                hit = true;
            } else if o1 == 0.0 && o2 == 0.0 && o3 == 0.0 && o4 == 0.0 {
                let rx = b.x - a.x;
                let ry = b.y - a.y;
                let rr = rx * rx + ry * ry;
                if rr > 0.0 {
                    for p in [c, d] {
                        let tt = ((p.x - a.x) * rx + (p.y - a.y) * ry) / rr;
                        if tt > 0.0 && tt < 1.0 {
                            add_split(&mut splits, (ci, ei), tt);
                        }
                    }
                }
                let sx = d.x - c.x;
                let sy = d.y - c.y;
                let ss = sx * sx + sy * sy;
                if ss > 0.0 {
                    for p in [a, b] {
                        let uu = ((p.x - c.x) * sx + (p.y - c.y) * sy) / ss;
                        if uu > 0.0 && uu < 1.0 {
                            add_split(&mut splits, (cj, ej), uu);
                        }
                    }
                }
                let (lo1, hi1, lo2, hi2) = if rx.abs() >= ry.abs() {
                    (a.x.min(b.x), a.x.max(b.x), c.x.min(d.x), c.x.max(d.x))
                } else {
                    (a.y.min(b.y), a.y.max(b.y), c.y.min(d.y), c.y.max(d.y))
                };
                hit = hi1.min(hi2) > lo1.max(lo2) + OVERLAP_EPSILON;
            }
            if hit {
                crossed = true;
            }
        }
    }
    (crossed, splits)
}

fn sample_even_winding(polys: &[Vec<Pt>], splits: &HashMap<(usize, usize), Vec<f64>>) -> bool {
    for (&(ci, ei), ts) in splits {
        let poly = &polys[ci];
        let a = poly[ei];
        let b = poly[ei + 1];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let ln = hypot(dx, dy);
        if ln == 0.0 {
            continue;
        }
        let nx = -dy / ln;
        let ny = dx / ln;
        let mut all_t: Vec<f64> = vec![0.0, 1.0];
        all_t.extend(ts.iter().map(|t| t.clamp(0.0, 1.0)));
        all_t.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for k in 0..all_t.len().saturating_sub(1) {
            let t0 = all_t[k];
            let t1 = all_t[k + 1];
            if t1 - t0 < 1e-9 {
                continue;
            }
            let tm = (t0 + t1) / 2.0;
            let px = a.x + dx * tm;
            let py = a.y + dy * tm;
            for sgn in [1.0f64, -1.0f64] {
                let w = winding_over_polys(
                    Pt {
                        x: px + sgn * OVERLAP_OFFSET * nx,
                        y: py + sgn * OVERLAP_OFFSET * ny,
                    },
                    polys,
                );
                if w != 0 && w % 2 == 0 {
                    return true;
                }
            }
        }
    }
    for poly in polys {
        if poly.len() >= 2 && edge_sample_hits_even(poly[0], poly[1], polys) {
            return true;
        }
    }
    false
}

fn glyph_overlaps(contours: &[PathContour]) -> bool {
    let mut polys: Vec<Vec<Pt>> = Vec::new();
    for contour in contours {
        let poly = flatten_contour(contour);
        if poly.len() < 4 {
            continue;
        }
        if polygon_area(&poly) == 0.0 {
            continue;
        }
        polys.push(poly);
    }
    if polys.is_empty() {
        return false;
    }
    let (crossed, splits) = gather_crossings(&polys);
    if crossed {
        return sample_even_winding(&polys, &splits);
    }
    for poly in &polys {
        if edge_sample_hits_even(poly[0], poly[1], &polys) {
            return true;
        }
    }
    false
}

fn to_degrees(radians: f64) -> f64 {
    radians * (180.0 / std::f64::consts::PI)
}

// ── 1. outline_alignment_miss ─────────────────────────────────────────────

const ALIGNMENT_MISS_EPSILON: i32 = 2;

fn saturate_i16(y: f64) -> i16 {
    y as i16
}

pub fn outline_alignment_miss(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("OS/2") {
        return Ok(Vec::new());
    }
    let os2: Os2 = font.os2().map_err(check_error)?.ok_or_else(|| {
        CheckError::new(
            "NoMethodError",
            "undefined method 's_typo_ascender' for nil",
        )
    })?;
    let mut problems: Vec<Issue> = Vec::new();
    let mut alignments: Vec<(&'static str, i32)> = vec![
        ("baseline", 0),
        ("ascender", i32::from(os2.s_typo_ascender)),
        ("descender", i32::from(os2.s_typo_descender)),
    ];
    // The Ruby OS/2 accessors return the BinData field defaults (0) when
    // version < 2 rather than nil, so both lines always participate and the
    // "skipped" warning is never emitted.
    let x_height = os2.v2.map(|v| v[0]).unwrap_or(0);
    let cap_height = os2.v2.map(|v| v[1]).unwrap_or(0);
    alignments.push(("x-height", x_height));
    alignments.push(("cap-height", cap_height));

    let outlines = font.outlines().ok().flatten();
    let names = GlyphNameTable::new(font);
    let reverse = reverse_codepoints(&cmap_mappings(font));
    let mut warnings: Vec<(String, f64, f64, &'static str, i32)> = Vec::new();
    for gid in 0..num_glyphs(font) {
        let name = glyph_name_with_codepoint(&names, &reverse, gid);
        let uppercase = name.len() > 1 || name.to_uppercase() == name;
        let contours = outlines
            .as_ref()
            .map(|o| contours_for(o, gid))
            .unwrap_or_default();
        for contour in &contours {
            for p in contour_points(contour) {
                let actual = saturate_i16(p.y);
                for &(line, expected) in &alignments {
                    if line == "x-height" && uppercase {
                        continue;
                    }
                    let diff = i32::from(actual) - expected;
                    if diff.abs() <= ALIGNMENT_MISS_EPSILON && i32::from(actual) != expected {
                        warnings.push((name.clone(), p.x, p.y, line, expected));
                    }
                }
            }
        }
        if warnings.len() > 100 {
            return Ok(problems);
        }
    }
    if !warnings.is_empty() {
        let bullets: Vec<String> = warnings
            .iter()
            .map(|(name, x, y, line, expected)| {
                format!("* - {name}: X={x},Y={y} (should be at {line} {expected}?)")
            })
            .collect();
        problems.push(warn(
            "outline_alignment_miss",
            format!(
                "The following glyphs have on-curve points which have potentially incorrect y coordinates:\n\n{}",
                bullets.join("\n")
            ),
            "outlines",
        ));
    }
    Ok(problems)
}

// ── 2. outline_colinear_vectors ───────────────────────────────────────────

const COLINEAR_EPSILON: f64 = 0.1;

pub fn outline_colinear_vectors(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let outlines = font.outlines().ok().flatten();
    let names = GlyphNameTable::new(font);
    let reverse = reverse_codepoints(&cmap_mappings(font));
    let mut warnings: Vec<(String, Seg, Seg)> = Vec::new();
    for gid in 0..num_glyphs(font) {
        let name = glyph_name_with_codepoint(&names, &reverse, gid);
        let contours = outlines
            .as_ref()
            .map(|o| contours_for(o, gid))
            .unwrap_or_default();
        for contour in &contours {
            let segs = &contour.segs;
            if segs.is_empty() {
                continue;
            }
            for i in 0..segs.len() {
                let prev = segs[i];
                let next = segs[(i + 1) % segs.len()];
                if let (Seg::Line { p0: a0, p1: a1 }, Seg::Line { p0: b0, p1: b1 }) = (prev, next) {
                    let prev_angle = (a1.y - a0.y).atan2(a1.x - a0.x);
                    let next_angle = (b1.y - b0.y).atan2(b1.x - b0.x);
                    if (prev_angle - next_angle).abs() < COLINEAR_EPSILON {
                        warnings.push((name.clone(), prev, next));
                    }
                }
            }
            if warnings.len() > 100 {
                return Ok(Vec::new());
            }
        }
    }
    if warnings.is_empty() {
        return Ok(Vec::new());
    }
    let bullets: Vec<String> = warnings
        .iter()
        .map(|(name, prev, next)| {
            let (p0, p1) = match *prev {
                Seg::Line { p0, p1 } => (p0, p1),
                _ => unreachable!(),
            };
            let p2 = seg_endpoint(next);
            format!(
                "* {name}: from {} to {} is colinear with segment from {} to {}",
                pt_debug(p0),
                pt_debug(p1),
                pt_debug(p1),
                pt_debug(p2)
            )
        })
        .collect();
    Ok(vec![warn(
        "outline_colinear_vectors",
        format!(
            "The following glyphs have colinear vectors:\n\n{}",
            bullets.join("\n")
        ),
        "outlines",
    )])
}

// ── 3. outline_direction ──────────────────────────────────────────────────

fn zero_area(rect: [f64; 4]) -> bool {
    (rect[2] - rect[0]) * (rect[3] - rect[1]) == 0.0
}

fn contains_rect(outer: [f64; 4], inner: [f64; 4]) -> bool {
    outer[0] <= inner[0] && outer[1] <= inner[1] && outer[2] >= inner[2] && outer[3] >= inner[3]
}

pub fn outline_direction(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let is_ttf = font.has_table("glyf");
    let wrong_direction = if is_ttf {
        "counter-clockwise"
    } else {
        "clockwise"
    };
    let outlines = font.outlines().ok().flatten();
    let names = GlyphNameTable::new(font);
    let reverse = reverse_codepoints(&cmap_mappings(font));
    let mut warnings: Vec<String> = Vec::new();
    for gid in 0..num_glyphs(font) {
        let name = glyph_name_with_codepoint(&names, &reverse, gid);
        let contours = outlines
            .as_ref()
            .map(|o| contours_for(o, gid))
            .unwrap_or_default();
        let bounds: Vec<[f64; 4]> = contours.iter().map(contour_bbox).collect();
        let mut is_within: Vec<Vec<usize>> = vec![Vec::new(); bounds.len()];
        for (i, &my_bounds) in bounds.iter().enumerate() {
            if zero_area(my_bounds) {
                warnings.push(format!(
                    "{name} has a path with no bounds (probably a single point)"
                ));
                continue;
            }
            for (j, &their_bounds) in bounds.iter().enumerate() {
                if i == j || zero_area(their_bounds) {
                    continue;
                }
                if contains_rect(my_bounds, their_bounds) {
                    is_within[j].push(i);
                }
            }
        }
        for (i, contour) in contours.iter().enumerate() {
            if !is_within[i].is_empty() {
                continue;
            }
            let area = contour_area(contour);
            let wrong = if is_ttf { area > 0.0 } else { area < 0.0 };
            if wrong {
                warnings.push(format!("{name} has a {wrong_direction} outer contour"));
            }
        }
    }
    if warnings.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![warn(
        "outline_direction",
        format!(
            "The following glyphs have a {wrong_direction} outer contour:\n\n{}",
            bullet_list(&warnings)
        ),
        "outlines",
    )])
}

// ── 4. outline_jaggy_segments ─────────────────────────────────────────────

const JAG_ANGLE: f64 = 0.25;

fn format_degrees(degrees: f64) -> String {
    let mut text = format!("{degrees:.8}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" { "0".to_string() } else { text }
}

pub fn outline_jaggy_segments(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let outlines = font.outlines().ok().flatten();
    let names = GlyphNameTable::new(font);
    let reverse = reverse_codepoints(&cmap_mappings(font));
    let mut warnings: Vec<(String, Seg, Seg, f64)> = Vec::new();
    for gid in 0..num_glyphs(font) {
        let name = glyph_name_with_codepoint(&names, &reverse, gid);
        let contours = outlines
            .as_ref()
            .map(|o| contours_for(o, gid))
            .unwrap_or_default();
        for contour in &contours {
            let segs = &contour.segs;
            if segs.is_empty() {
                continue;
            }
            for i in 0..segs.len() {
                let prev = segs[i];
                let cur = segs[(i + 1) % segs.len()];
                let (ix, iy) = seg_deriv(&prev, 1.0);
                let ix = -ix;
                let iy = -iy;
                let (ox, oy) = seg_deriv(&cur, 0.0);
                let in_len2 = ix * ix + iy * iy;
                let out_len2 = ox * ox + oy * oy;
                if in_len2 * out_len2 == 0.0 {
                    continue;
                }
                let dot = ix * ox + iy * oy;
                let angle = dot / (in_len2.sqrt() * out_len2.sqrt());
                if !(-1.0..=1.0).contains(&angle) {
                    continue;
                }
                let jag_angle = angle.acos();
                if jag_angle.abs() > JAG_ANGLE || jag_angle == 0.0 {
                    continue;
                }
                warnings.push((name.clone(), prev, cur, to_degrees(jag_angle)));
            }
        }
    }
    if warnings.is_empty() {
        return Ok(Vec::new());
    }
    let bullets: Vec<String> = warnings
        .iter()
        .map(|(name, prev, cur, degrees)| {
            format!(
                "* {name}: {}/{} = {} degrees",
                seg_debug(prev),
                seg_debug(cur),
                format_degrees(*degrees)
            )
        })
        .collect();
    Ok(vec![warn(
        "outline_jaggy_segments",
        format!(
            "The following glyphs have jaggy segments:\n\n{}",
            bullets.join("\n")
        ),
        "outlines",
    )])
}

// ── 5. outline_semi_vertical ──────────────────────────────────────────────

fn is_italic(font: &Font<'_>) -> bool {
    if let Ok(Some(os2)) = font.os2() {
        if os2.fs_selection & 0x0001 != 0 {
            return true;
        }
    }
    if let Ok(Some(head)) = font.head() {
        if head.mac_style & 0x0002 != 0 {
            return true;
        }
    }
    if let Ok(Some(name)) = font.name() {
        for r in &name.records {
            if r.name_id == 4 {
                if let Some(s) = name.decode(r) {
                    if s.to_lowercase().contains("italic") {
                        return true;
                    }
                }
            }
        }
    }
    if let Ok(Some(post)) = font.post() {
        if fixed(post.italic_angle_raw) != 0.0 {
            return true;
        }
    }
    false
}

fn close_but_not_on_f64(actual: f64, expected: f64, epsilon: f64) -> bool {
    (actual - expected).abs() <= epsilon && actual != expected
}

pub fn outline_semi_vertical(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if font.has_table("fvar") || is_italic(font) {
        return Ok(Vec::new());
    }
    let outlines = font.outlines().ok().flatten();
    let names = GlyphNameTable::new(font);
    let reverse = reverse_codepoints(&cmap_mappings(font));
    let mut warnings: Vec<(String, Seg, f64, f64)> = Vec::new();
    for gid in 0..num_glyphs(font) {
        let name = glyph_name_with_codepoint(&names, &reverse, gid);
        let contours = outlines
            .as_ref()
            .map(|o| contours_for(o, gid))
            .unwrap_or_default();
        for contour in &contours {
            for seg in &contour.segs {
                if let Seg::Line { p0, p1 } = *seg {
                    let angle = to_degrees((p1.y - p0.y).atan2(p1.x - p0.x));
                    for expected in [-180.0f64, -90.0, 0.0, 90.0, 180.0] {
                        if close_but_not_on_f64(angle, expected, 0.5) {
                            warnings.push((name.clone(), *seg, angle, expected));
                        }
                    }
                }
            }
        }
    }
    if warnings.is_empty() {
        return Ok(Vec::new());
    }
    let bullets: Vec<String> = warnings
        .iter()
        .map(|(name, seg, angle, expected)| {
            format!(
                "* {name}: {} (angle: {:.2} degrees, expected: {:.2} degrees)",
                seg_debug(seg),
                angle,
                expected
            )
        })
        .collect();
    Ok(vec![warn(
        "outline_semi_vertical",
        format!(
            "The following glyphs have semi-vertical/semi-horizontal lines:\n\n{}",
            bullets.join("\n")
        ),
        "outlines",
    )])
}

// ── 6. outline_short_segments ─────────────────────────────────────────────

const SHORT_ABSOLUTE_EPSILON: f64 = 3.0;
const SHORT_RELATIVE_EPSILON: f64 = 0.006;

fn segment_is_short(len: f64, is_line: bool, total_length: f64, prev_was_line: bool) -> bool {
    if len <= 1.0e-9 {
        return true;
    }
    let short_seg = len < SHORT_ABSOLUTE_EPSILON || len < SHORT_RELATIVE_EPSILON * total_length;
    let current_is_curve = !is_line;
    short_seg && (prev_was_line || current_is_curve)
}

pub fn outline_short_segments(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if font.has_table("fvar") {
        return Ok(Vec::new());
    }
    let outlines = font.outlines().ok().flatten();
    let names = GlyphNameTable::new(font);
    let reverse = reverse_codepoints(&cmap_mappings(font));
    let mut warnings: Vec<(String, Seg, f64, f64)> = Vec::new();
    for gid in 0..num_glyphs(font) {
        let name = glyph_name_with_codepoint(&names, &reverse, gid);
        let contours = outlines
            .as_ref()
            .map(|o| contours_for(o, gid))
            .unwrap_or_default();
        for contour in &contours {
            let segs = &contour.segs;
            if segs.is_empty() {
                continue;
            }
            let total = contour_perimeter(contour, 0.01);
            let mut prev_was_line = matches!(segs[segs.len() - 1], Seg::Line { .. });
            for seg in segs {
                let len = seg_arclen(seg, 0.01);
                let is_line = matches!(seg, Seg::Line { .. });
                if segment_is_short(len, is_line, total, prev_was_line) {
                    warnings.push((name.clone(), *seg, len, total));
                }
                prev_was_line = is_line;
            }
            if warnings.len() > 100 {
                return Ok(Vec::new());
            }
        }
    }
    if warnings.is_empty() {
        return Ok(Vec::new());
    }
    let bullets: Vec<String> = warnings
        .iter()
        .map(|(name, seg, len, total)| {
            format!(
                "* {name} contains a short segment {} (length: {:.2}, total outline: {:.2})",
                seg_debug(seg),
                len,
                total
            )
        })
        .collect();
    Ok(vec![warn(
        "outline_short_segments",
        format!(
            "The following glyphs have short segments:\n\n{}",
            bullets.join("\n")
        ),
        "outlines",
    )])
}

// ── 7. overlapping_path_segments ──────────────────────────────────────────

fn round_i64(v: f64) -> i64 {
    v.round() as i64
}

pub fn overlapping_path_segments(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let outlines = font.outlines().ok().flatten();
    let names = GlyphNameTable::new(font);
    let reverse = reverse_codepoints(&cmap_mappings(font));
    let mut warnings: Vec<String> = Vec::new();
    for gid in 0..num_glyphs(font) {
        let name = glyph_name_with_codepoint(&names, &reverse, gid);
        let contours = outlines
            .as_ref()
            .map(|o| contours_for(o, gid))
            .unwrap_or_default();
        let mut seen: HashSet<(i64, i64, i64, i64)> = HashSet::new();
        for contour in &contours {
            for seg in &contour.segs {
                let s = seg_startpoint(seg);
                let e = seg_endpoint(seg);
                let start = (round_i64(s.x), round_i64(s.y));
                let finish = (round_i64(e.x), round_i64(e.y));
                let normal = (start.0, start.1, finish.0, finish.1);
                let flipped = (finish.0, finish.1, start.0, start.1);
                if seen.contains(&normal) || seen.contains(&flipped) {
                    warnings.push(format!(
                        "{name}: {} has the same coordinates as a previous segment.",
                        seg_debug(seg)
                    ));
                }
                seen.insert(normal);
            }
        }
    }
    if warnings.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![warn(
        "overlapping_path_segments",
        format!(
            "The following glyphs have overlapping path segments:\n\n{}",
            bullet_list(&warnings)
        ),
        "outlines",
    )])
}

// ── Raw layout-table readers (GSUB / GPOS) ────────────────────────────────

const EXTENSION_GSUB_TYPE: u16 = 7;
const EXTENSION_GPOS_TYPE: u16 = 9;
const MARK_BASE_TYPE: u16 = 4;

fn ru8(data: &[u8], off: i64) -> Option<u8> {
    if off < 0 {
        return None;
    }
    data.get(usize::try_from(off).ok()?).copied()
}

fn ru16(data: &[u8], off: i64) -> Option<u16> {
    if off < 0 {
        return None;
    }
    let at = usize::try_from(off).ok()?;
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn ri16(data: &[u8], off: i64) -> Option<i16> {
    ru16(data, off).map(|v| v as i16)
}

fn ru32(data: &[u8], off: i64) -> Option<u32> {
    if off < 0 {
        return None;
    }
    let at = usize::try_from(off).ok()?;
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn rtag(data: &[u8], off: i64) -> Option<Tag> {
    if off < 0 {
        return None;
    }
    let at = usize::try_from(off).ok()?;
    let bytes = data.get(at..at.checked_add(4)?)?;
    let mut tag = [0u8; 4];
    tag.copy_from_slice(bytes);
    Some(tag)
}

fn layout_table_data<'a>(font: &'a Font<'_>, tag: &str) -> Option<&'a [u8]> {
    if !font.has_table(tag) {
        return None;
    }
    font.table_data(tag)
}

fn coverage_glyphs(data: &[u8], off: i64) -> Option<Vec<u16>> {
    let format = ru16(data, off)?;
    match format {
        1 => {
            let count = usize::from(ru16(data, off + 2)?);
            let start = usize::try_from(off + 4).ok()?;
            let bytes = data.get(start..start.checked_add(count * 2)?)?;
            Some(
                bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect(),
            )
        }
        2 => {
            let count = usize::from(ru16(data, off + 2)?);
            let start = usize::try_from(off + 4).ok()?;
            let bytes = data.get(start..start.checked_add(count * 6)?)?;
            let mut out = Vec::new();
            for c in bytes.chunks_exact(6) {
                let first = u16::from_be_bytes([c[0], c[1]]);
                let last = u16::from_be_bytes([c[2], c[3]]);
                if first > last {
                    continue;
                }
                for g in first..=last {
                    out.push(g);
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn lookup_offsets(data: &[u8]) -> Vec<i64> {
    let Some(lookup_list) = ru16(data, 8) else {
        return Vec::new();
    };
    if lookup_list == 0 {
        return Vec::new();
    }
    let base = i64::from(lookup_list);
    let Some(count) = ru16(data, base) else {
        return Vec::new();
    };
    let Some(start) = base.checked_add(2) else {
        return Vec::new();
    };
    let count_usize = usize::from(count);
    let Ok(at) = usize::try_from(start) else {
        return Vec::new();
    };
    let Some(bytes) = data.get(at..at.saturating_add(count_usize * 2)) else {
        return Vec::new();
    };
    if bytes.len() != count_usize * 2 {
        return Vec::new();
    }
    bytes
        .chunks_exact(2)
        .map(|c| base + i64::from(u16::from_be_bytes([c[0], c[1]])))
        .collect()
}

fn lookup_subtables(data: &[u8], lookup_off: i64) -> Vec<(u16, i64)> {
    let Some(lookup_type) = ru16(data, lookup_off) else {
        return Vec::new();
    };
    let Some(subtable_count) = ru16(data, lookup_off + 4) else {
        return Vec::new();
    };
    let count = usize::from(subtable_count);
    let Some(start) = lookup_off
        .checked_add(6)
        .and_then(|v| usize::try_from(v).ok())
    else {
        return Vec::new();
    };
    let Some(bytes) = data.get(start..start.saturating_add(count * 2)) else {
        return Vec::new();
    };
    if bytes.len() != count * 2 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for c in bytes.chunks_exact(2) {
        let sub_off = i64::from(u16::from_be_bytes([c[0], c[1]]));
        let sub = lookup_off + sub_off;
        if lookup_type == EXTENSION_GSUB_TYPE || lookup_type == EXTENSION_GPOS_TYPE {
            let Some(ext_type) = ru16(data, sub + 2) else {
                continue;
            };
            let Some(ext_offset) = ru32(data, sub + 4) else {
                continue;
            };
            out.push((ext_type, sub + i64::from(ext_offset)));
        } else {
            out.push((lookup_type, sub));
        }
    }
    out
}

fn gsub_lhs_glyphs(font: &Font<'_>, indices: &[u16]) -> Vec<u16> {
    let Some(data) = layout_table_data(font, "GSUB") else {
        return Vec::new();
    };
    let offsets = lookup_offsets(data);
    let mut result = Vec::new();
    for index in indices {
        let Some(&lookup_off) = offsets.get(usize::from(*index)) else {
            continue;
        };
        for (lookup_type, sub) in lookup_subtables(data, lookup_off) {
            if !matches!(lookup_type, 1 | 2 | 3 | 4 | 8) {
                continue;
            }
            let Some(cov_off) = ru16(data, sub + 2) else {
                continue;
            };
            if let Some(glyphs) = coverage_glyphs(data, sub + i64::from(cov_off)) {
                result.extend(glyphs);
            }
        }
    }
    result
}

fn gsub_feature_lookup_indices(font: &Font<'_>, wanted: &str) -> Vec<u16> {
    let Some(data) = layout_table_data(font, "GSUB") else {
        return Vec::new();
    };
    let Some(feature_list) = ru16(data, 6) else {
        return Vec::new();
    };
    if feature_list == 0 {
        return Vec::new();
    }
    let base = i64::from(feature_list);
    let Some(count) = ru16(data, base) else {
        return Vec::new();
    };
    let want_tag = wanted.as_bytes();
    let mut out = Vec::new();
    for i in 0..usize::from(count) {
        let rec = base + 2 + (i as i64) * 6;
        let Some(tag) = rtag(data, rec) else {
            continue;
        };
        if tag.as_slice() != want_tag {
            continue;
        }
        let Some(feat_off) = ru16(data, rec + 4) else {
            continue;
        };
        let feat = base + i64::from(feat_off);
        let Some(lookup_count) = ru16(data, feat + 2) else {
            continue;
        };
        let start = feat + 4;
        let Ok(at) = usize::try_from(start) else {
            continue;
        };
        let Some(bytes) = data.get(at..at.saturating_add(usize::from(lookup_count) * 2)) else {
            continue;
        };
        if bytes.len() != usize::from(lookup_count) * 2 {
            continue;
        }
        out.extend(
            bytes
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]])),
        );
    }
    out
}

#[derive(Clone, Debug)]
enum SubMap {
    Pairs(Vec<(Vec<u16>, Vec<u16>)>),
    Empty,
}

fn gsub_substitutions(font: &Font<'_>) -> Vec<(Vec<u16>, Vec<u16>)> {
    let Some(data) = layout_table_data(font, "GSUB") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for lookup_off in lookup_offsets(data) {
        for (lookup_type, sub) in lookup_subtables(data, lookup_off) {
            match substitutions_for_subtable(data, lookup_type, sub) {
                SubMap::Pairs(pairs) => out.extend(pairs),
                SubMap::Empty => {}
            }
        }
    }
    out
}

fn single_substitutions(data: &[u8], sub: i64) -> Vec<(Vec<u16>, Vec<u16>)> {
    let Some(format) = ru16(data, sub) else {
        return Vec::new();
    };
    let Some(cov_off) = ru16(data, sub + 2) else {
        return Vec::new();
    };
    let Some(coverage) = coverage_glyphs(data, sub + i64::from(cov_off)) else {
        return Vec::new();
    };
    if format == 1 {
        let Some(delta) = ri16(data, sub + 4) else {
            return Vec::new();
        };
        coverage
            .into_iter()
            .map(|gid| {
                let new_gid = (i32::from(gid) + i32::from(delta)) as u16;
                (vec![gid], vec![new_gid])
            })
            .collect()
    } else if format == 2 {
        let Some(count) = ru16(data, sub + 4) else {
            return Vec::new();
        };
        let Ok(at) = usize::try_from(sub + 6) else {
            return Vec::new();
        };
        let Some(bytes) = data.get(at..at.saturating_add(usize::from(count) * 2)) else {
            return Vec::new();
        };
        if bytes.len() != usize::from(count) * 2 {
            return Vec::new();
        }
        let subs: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        coverage
            .into_iter()
            .zip(subs)
            .map(|(gid, new_gid)| (vec![gid], vec![new_gid]))
            .collect()
    } else {
        Vec::new()
    }
}

fn sequence_substitutions(data: &[u8], sub: i64) -> Vec<(Vec<u16>, Vec<u16>)> {
    let Some(format) = ru16(data, sub) else {
        return Vec::new();
    };
    if format != 1 {
        return Vec::new();
    }
    let Some(cov_off) = ru16(data, sub + 2) else {
        return Vec::new();
    };
    let Some(count) = ru16(data, sub + 4) else {
        return Vec::new();
    };
    let Ok(at) = usize::try_from(sub + 6) else {
        return Vec::new();
    };
    let Some(bytes) = data.get(at..at.saturating_add(usize::from(count) * 2)) else {
        return Vec::new();
    };
    if bytes.len() != usize::from(count) * 2 {
        return Vec::new();
    }
    let Some(coverage) = coverage_glyphs(data, sub + i64::from(cov_off)) else {
        return Vec::new();
    };
    let offsets: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    let mut out = Vec::new();
    for (gid, seq_off) in coverage.into_iter().zip(offsets) {
        let seq = sub + i64::from(seq_off);
        let Some(n) = ru16(data, seq) else {
            continue;
        };
        let Ok(sat) = usize::try_from(seq + 2) else {
            continue;
        };
        let Some(sbytes) = data.get(sat..sat.saturating_add(usize::from(n) * 2)) else {
            continue;
        };
        if sbytes.len() != usize::from(n) * 2 {
            continue;
        }
        let rhs: Vec<u16> = sbytes
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        out.push((vec![gid], rhs));
    }
    out
}

fn ligature_substitutions(data: &[u8], sub: i64) -> Vec<(Vec<u16>, Vec<u16>)> {
    let Some(format) = ru16(data, sub) else {
        return Vec::new();
    };
    if format != 1 {
        return Vec::new();
    }
    let Some(cov_off) = ru16(data, sub + 2) else {
        return Vec::new();
    };
    let Some(count) = ru16(data, sub + 4) else {
        return Vec::new();
    };
    let Ok(at) = usize::try_from(sub + 6) else {
        return Vec::new();
    };
    let Some(bytes) = data.get(at..at.saturating_add(usize::from(count) * 2)) else {
        return Vec::new();
    };
    if bytes.len() != usize::from(count) * 2 {
        return Vec::new();
    }
    let Some(coverage) = coverage_glyphs(data, sub + i64::from(cov_off)) else {
        return Vec::new();
    };
    let offsets: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    let mut out = Vec::new();
    for (first_gid, set_off) in coverage.into_iter().zip(offsets) {
        let set = sub + i64::from(set_off);
        let Some(lig_count) = ru16(data, set) else {
            continue;
        };
        let Ok(sat) = usize::try_from(set + 2) else {
            continue;
        };
        let Some(lbytes) = data.get(sat..sat.saturating_add(usize::from(lig_count) * 2)) else {
            continue;
        };
        if lbytes.len() != usize::from(lig_count) * 2 {
            continue;
        }
        for lc in lbytes.chunks_exact(2) {
            let lig_off = i64::from(u16::from_be_bytes([lc[0], lc[1]]));
            let lig = set + lig_off;
            let Some(lig_glyph) = ru16(data, lig) else {
                continue;
            };
            let Some(comp_count) = ru16(data, lig + 2) else {
                continue;
            };
            let mut lhs = vec![first_gid];
            if comp_count > 1 {
                let Ok(cat) = usize::try_from(lig + 4) else {
                    continue;
                };
                if let Some(cbytes) =
                    data.get(cat..cat.saturating_add(usize::from(comp_count - 1) * 2))
                {
                    if cbytes.len() == usize::from(comp_count - 1) * 2 {
                        lhs.extend(
                            cbytes
                                .chunks_exact(2)
                                .map(|c| u16::from_be_bytes([c[0], c[1]])),
                        );
                    }
                }
            }
            out.push((lhs, vec![lig_glyph]));
        }
    }
    out
}

fn reverse_substitutions(data: &[u8], sub: i64) -> Vec<(Vec<u16>, Vec<u16>)> {
    let Some(format) = ru16(data, sub) else {
        return Vec::new();
    };
    if format != 1 {
        return Vec::new();
    }
    let Some(cov_off) = ru16(data, sub + 2) else {
        return Vec::new();
    };
    let mut pos = sub + 4;
    let Some(backtrack_count) = ru16(data, pos) else {
        return Vec::new();
    };
    pos += 2 + i64::from(backtrack_count) * 2;
    let Some(lookahead_count) = ru16(data, pos) else {
        return Vec::new();
    };
    pos += 2 + i64::from(lookahead_count) * 2;
    let Some(glyph_count) = ru16(data, pos) else {
        return Vec::new();
    };
    let Ok(at) = usize::try_from(pos + 2) else {
        return Vec::new();
    };
    let Some(bytes) = data.get(at..at.saturating_add(usize::from(glyph_count) * 2)) else {
        return Vec::new();
    };
    if bytes.len() != usize::from(glyph_count) * 2 {
        return Vec::new();
    }
    let Some(coverage) = coverage_glyphs(data, sub + i64::from(cov_off)) else {
        return Vec::new();
    };
    let subs: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    coverage
        .into_iter()
        .zip(subs)
        .map(|(gid, new_gid)| (vec![gid], vec![new_gid]))
        .collect()
}

fn substitutions_for_subtable(data: &[u8], lookup_type: u16, sub: i64) -> SubMap {
    match lookup_type {
        1 => SubMap::Pairs(single_substitutions(data, sub)),
        2 | 3 => SubMap::Pairs(sequence_substitutions(data, sub)),
        4 => SubMap::Pairs(ligature_substitutions(data, sub)),
        8 => SubMap::Pairs(reverse_substitutions(data, sub)),
        _ => SubMap::Empty,
    }
}

fn script_tags(font: &Font<'_>, table_tag: &str) -> Vec<Tag> {
    let Some(data) = layout_table_data(font, table_tag) else {
        return Vec::new();
    };
    let Some(offset) = ru16(data, 4) else {
        return Vec::new();
    };
    if offset == 0 {
        return Vec::new();
    }
    let base = i64::from(offset);
    let Some(count) = ru16(data, base) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..usize::from(count) {
        if let Some(t) = rtag(data, base + 2 + (i as i64) * 6) {
            out.push(t);
        }
    }
    out
}

fn mark_base_attachments(font: &Font<'_>) -> (HashSet<u32>, HashMap<u32, HashSet<u32>>) {
    let mut does_attach: HashSet<u32> = HashSet::new();
    let mut attachments: HashMap<u32, HashSet<u32>> = HashMap::new();
    let Some(data) = layout_table_data(font, "GPOS") else {
        return (does_attach, attachments);
    };
    for lookup_off in lookup_offsets(data) {
        for (lookup_type, sub) in lookup_subtables(data, lookup_off) {
            if lookup_type != MARK_BASE_TYPE {
                continue;
            }
            let Some(format) = ru16(data, sub) else {
                continue;
            };
            if !matches!(format, 1 | 2) {
                continue;
            }
            let Some(mark_cov_off) = ru16(data, sub + 2) else {
                continue;
            };
            let Some(base_cov_off) = ru16(data, sub + 4) else {
                continue;
            };
            let Some(marks) = coverage_glyphs(data, sub + i64::from(mark_cov_off)) else {
                continue;
            };
            let Some(bases) = coverage_glyphs(data, sub + i64::from(base_cov_off)) else {
                continue;
            };
            for &m in &marks {
                does_attach.insert(u32::from(m));
            }
            for &base in &bases {
                let entry = attachments.entry(u32::from(base)).or_default();
                for &mark in &marks {
                    entry.insert(u32::from(mark));
                }
            }
        }
    }
    (does_attach, attachments)
}

// ── 8. missing_small_caps_glyphs ──────────────────────────────────────────

type SmallCapsFeature<'a> = (&'a str, &'a [u16], fn(u32) -> bool);

pub fn missing_small_caps_glyphs(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let smcp_lookups = gsub_feature_lookup_indices(font, "smcp");
    let c2sc_lookups = gsub_feature_lookup_indices(font, "c2sc");
    if smcp_lookups.is_empty() && c2sc_lookups.is_empty() {
        return Ok(Vec::new());
    }
    let mappings = cmap_mappings(font);
    let names = GlyphNameTable::new(font);
    let mut problems = Vec::new();
    let features: [SmallCapsFeature<'_>; 2] = [
        (
            "smcp",
            smcp_lookups.as_slice(),
            crate::audit::unicode17::is_lower_letter,
        ),
        (
            "c2sc",
            c2sc_lookups.as_slice(),
            crate::audit::unicode17::is_upper_letter,
        ),
    ];
    for (feature, lookups, in_category) in features {
        let mut glyphset: HashSet<u32> = HashSet::new();
        for &(cp, gid) in &mappings {
            if in_category(cp) {
                glyphset.insert(gid);
            }
        }
        for gid in gsub_lhs_glyphs(font, lookups) {
            glyphset.remove(&u32::from(gid));
        }
        if glyphset.is_empty() {
            continue;
        }
        let mut gids: Vec<u32> = glyphset.into_iter().collect();
        gids.sort_unstable();
        let bullets: Vec<String> = gids
            .iter()
            .map(|gid| format!("* {}", names.name_or_glyph(*gid)))
            .collect();
        problems.push(err(
            "missing_small_caps_glyphs",
            format!(
                "The following letters did not take part in {feature} substitutions:\n\n{}",
                bullets.join("\n")
            ),
            "GSUB.features",
        ));
    }
    Ok(problems)
}

// ── 9. overlaps_bit ───────────────────────────────────────────────────────

fn simple_overlap_bit(glyph: &[u8]) -> bool {
    if glyph.len() < 10 {
        return false;
    }
    let nc = i16::from_be_bytes([glyph[0], glyph[1]]);
    if nc < 0 {
        return false;
    }
    let Some(mut pos) = 10usize.checked_add(usize::from(nc as u16) * 2) else {
        return false;
    };
    let Some(len_bytes) = glyph.get(pos..pos + 2) else {
        return false;
    };
    let il = usize::from(u16::from_be_bytes([len_bytes[0], len_bytes[1]]));
    pos += 2 + il;
    glyph.get(pos).is_some_and(|b| b & 0x40 != 0)
}

fn overlap_bit(outlines: Option<&Outlines<'_>>, gid: u32) -> bool {
    let Some(outlines) = outlines else {
        return false;
    };
    if outlines.kind != OutlineKind::Glyf {
        return false;
    }
    match outlines.glyf_composite(gid as usize) {
        Ok(Some(composite)) => composite.components.iter().any(|c| c.overlap()),
        Ok(None) => match outlines.glyphs.get(gid as usize) {
            Some(glyph) => simple_overlap_bit(glyph),
            None => false,
        },
        Err(_) => false,
    }
}

pub fn overlaps_bit(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let outlines = font.outlines().ok().flatten();
    let names = GlyphNameTable::new(font);
    let reverse = reverse_codepoints(&cmap_mappings(font));
    let mut should_set: Vec<String> = Vec::new();
    let mut should_clear: Vec<String> = Vec::new();
    for gid in 0..num_glyphs(font) {
        let any_overlap = outlines
            .as_ref()
            .map(|o| glyph_overlaps(&contours_for(o, gid)))
            .unwrap_or(false);
        let bit = overlap_bit(outlines.as_ref(), gid);
        let name = glyph_name_with_codepoint(&names, &reverse, gid);
        if any_overlap && !bit {
            should_set.push(name);
        } else if !any_overlap && bit {
            should_clear.push(name);
        }
    }
    let mut issues = Vec::new();
    if !should_set.is_empty() {
        issues.push(warn(
            "overlaps_bit",
            format!(
                "The following glyphs have overlaps but the overlaps bit is not set:\n{}",
                bullet_list(&should_set)
            ),
            "glyf",
        ));
    }
    if !should_clear.is_empty() {
        issues.push(warn(
            "overlaps_bit",
            format!(
                "The following glyphs do not have overlaps but the overlaps bit is set:\n{}",
                bullet_list(&should_clear)
            ),
            "glyf",
        ));
    }
    Ok(issues)
}

// ── 10. unreachable_glyphs ────────────────────────────────────────────────

fn uvs_glyph_ids(font: &Font<'_>) -> Vec<u16> {
    let Some(data) = layout_table_data(font, "cmap") else {
        return Vec::new();
    };
    let Some(num_tables) = ru16(data, 2) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for i in 0..usize::from(num_tables) {
        let rec = 4 + (i as i64) * 8;
        let Some(off) = ru32(data, rec + 4) else {
            continue;
        };
        let off = i64::from(off);
        if off + 10 > data.len() as i64 {
            continue;
        }
        if ru16(data, off) != Some(14) {
            continue;
        }
        let Some(count) = ru32(data, off + 6) else {
            continue;
        };
        for j in 0..count as i64 {
            let r = off + 10 + j * 11;
            if r + 11 > data.len() as i64 {
                continue;
            }
            let Some(non_default) = ru32(data, r + 7) else {
                continue;
            };
            if non_default == 0 {
                continue;
            }
            let base = off + i64::from(non_default);
            let Some(n) = ru32(data, base) else {
                continue;
            };
            for k in 0..i64::from(n) {
                let m = base + 4 + k * 5;
                if m + 5 > data.len() as i64 {
                    continue;
                }
                if let Some(gid) = ru16(data, m + 3) {
                    ids.push(gid);
                }
            }
        }
    }
    ids
}

fn paint_glyph_ref(data: &[u8], paint: i64) -> Vec<u16> {
    let format = ru8(data, paint);
    if !matches!(format, Some(10) | Some(11)) {
        return Vec::new();
    }
    ru16(data, paint + 1).into_iter().collect()
}

fn colr_glyph_ids(font: &Font<'_>) -> Vec<u16> {
    let Some(data) = layout_table_data(font, "COLR") else {
        return Vec::new();
    };
    let Some(version) = ru16(data, 0) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    let num_base = ru16(data, 2).unwrap_or(0);
    let base_off = i64::from(ru32(data, 4).unwrap_or(0));
    let layer_off = i64::from(ru32(data, 8).unwrap_or(0));
    let num_layer = ru16(data, 12).unwrap_or(0);
    for i in 0..usize::from(num_base) {
        if let Some(gid) = ru16(data, base_off + (i as i64) * 6) {
            ids.push(gid);
        }
    }
    for i in 0..usize::from(num_layer) {
        if let Some(gid) = ru16(data, layer_off + (i as i64) * 4) {
            ids.push(gid);
        }
    }
    if version == 1 {
        let base_list = i64::from(ru32(data, 14).unwrap_or(0));
        let layer_list = i64::from(ru32(data, 18).unwrap_or(0));
        if base_list > 0 {
            let count = ru32(data, base_list).unwrap_or(0);
            for i in 0..i64::from(count) {
                let rec = base_list + 4 + i * 6;
                if let Some(gid) = ru16(data, rec) {
                    ids.push(gid);
                }
                let paint_off = i64::from(ru32(data, rec + 2).unwrap_or(0));
                ids.extend(paint_glyph_ref(data, base_list + paint_off));
            }
        }
        if layer_list > 0 {
            let count = ru32(data, layer_list).unwrap_or(0);
            for i in 0..i64::from(count) {
                let paint_off = i64::from(ru32(data, layer_list + 4 + i * 4).unwrap_or(0));
                ids.extend(paint_glyph_ref(data, layer_list + paint_off));
            }
        }
    }
    ids
}

pub fn unreachable_glyphs(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let count = num_glyphs(font);
    let mut glyphs: HashSet<u32> = (0..count).collect();
    for &(_cp, gid) in &cmap_mappings(font) {
        glyphs.remove(&gid);
    }
    for gid in uvs_glyph_ids(font) {
        glyphs.remove(&u32::from(gid));
    }
    for gid in colr_glyph_ids(font) {
        glyphs.remove(&u32::from(gid));
    }
    for (_lhs, rhs) in gsub_substitutions(font) {
        for gid in rhs {
            glyphs.remove(&u32::from(gid));
        }
    }
    if font.has_table("glyf") {
        if let Ok(Some(outlines)) = font.outlines() {
            for gid in 0..count {
                if let Ok(Some(composite)) = outlines.glyf_composite(gid as usize) {
                    for component in &composite.components {
                        glyphs.remove(&u32::from(component.glyph_index));
                    }
                }
            }
        }
    }
    glyphs.remove(&0);
    if glyphs.is_empty() {
        return Ok(Vec::new());
    }
    let names = GlyphNameTable::new(font);
    let mut gids: Vec<u32> = glyphs.into_iter().collect();
    gids.sort_unstable();
    let bullets: Vec<String> = gids
        .iter()
        .map(|gid| format!("* {}", names.name_or_glyph(*gid)))
        .collect();
    Ok(vec![warn(
        "unreachable_glyphs",
        format!(
            "The following glyphs could not be reached by codepoint or substitution rules:\n\n{}",
            bullets.join("\n")
        ),
        "glyf",
    )])
}

// ── 11. arabic_high_hamza ─────────────────────────────────────────────────

const ARABIC_LETTER_HAMZA: u32 = 0x0621;
const ARABIC_LETTER_HIGH_HAMZA: u32 = 0x0674;

fn gdef_class(font: &Font<'_>, gid: u32) -> u16 {
    let Ok(gid16) = u16::try_from(gid) else {
        return 0;
    };
    match font.gdef() {
        Ok(Some(gdef)) => gdef
            .glyph_class_def
            .as_ref()
            .map(|cd| cd.class_of(gid16))
            .unwrap_or(0),
        _ => 0,
    }
}

fn area_pen(contours: &[PathContour]) -> f64 {
    let mut area = 0.0;
    for contour in contours {
        let mut p0x = contour.start.x;
        let mut p0y = contour.start.y;
        for seg in &contour.segs {
            match *seg {
                Seg::Line { p1, .. } => {
                    area -= (p1.x - p0x) * (p1.y + p0y) * 0.5;
                    p0x = p1.x;
                    p0y = p1.y;
                }
                Seg::Quad { p1, p2, .. } => {
                    let x1 = p1.x - p0x;
                    let y1 = p1.y - p0y;
                    let x2 = p2.x - p0x;
                    let y2 = p2.y - p0y;
                    area -= (x2 * y1 - x1 * y2) / 3.0;
                    area -= (p2.x - p0x) * (p2.y + p0y) * 0.5;
                    p0x = p2.x;
                    p0y = p2.y;
                }
                Seg::Cubic { p1, p2, p3, .. } => {
                    let x1 = p1.x - p0x;
                    let y1 = p1.y - p0y;
                    let x2 = p2.x - p0x;
                    let y2 = p2.y - p0y;
                    let x3 = p3.x - p0x;
                    let y3 = p3.y - p0y;
                    area -= (x1 * (-y2 - y3) + x2 * (y1 - 2.0 * y3) + x3 * (y1 + 2.0 * y2)) * 0.15;
                    area -= (p3.x - p0x) * (p3.y + p0y) * 0.5;
                    p0x = p3.x;
                    p0y = p3.y;
                }
            }
        }
    }
    area
}

pub fn arabic_high_hamza(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let map: HashMap<u32, u32> = cmap_mappings(font).into_iter().collect();
    let (Some(&high_gid), Some(&hamza_gid)) = (
        map.get(&ARABIC_LETTER_HIGH_HAMZA),
        map.get(&ARABIC_LETTER_HAMZA),
    ) else {
        return Ok(Vec::new());
    };
    let outlines = font.outlines().ok().flatten();
    let names = GlyphNameTable::new(font);
    let high_name = names.name_or_glyph(high_gid);
    let mut problems = Vec::new();
    if gdef_class(font, high_gid) == 3 {
        problems.push(err(
            "arabic_high_hamza",
            format!("{high_name} is defined in GDEF as a mark (class 3)."),
            "GDEF.glyphClassDef",
        ));
    }
    let high_area = outlines
        .as_ref()
        .map(|o| area_pen(&contours_for(o, high_gid)))
        .unwrap_or(0.0);
    let hamza_area = outlines
        .as_ref()
        .map(|o| area_pen(&contours_for(o, hamza_gid)))
        .unwrap_or(0.0);
    let ratio = if hamza_area != 0.0 {
        (high_area - hamza_area) / hamza_area
    } else {
        0.0
    };
    if ratio.abs() > 0.1 {
        problems.push(err(
            "arabic_high_hamza",
            "The arabic letter high hamza (U+0674) should have roughly the same size the arabic letter hamza (U+0621), but a different glyph outline area was detected.",
            "outlines",
        ));
    }
    Ok(problems)
}

// ── 12. case_mapping ──────────────────────────────────────────────────────

const CASE_MAPPING_EXCEPTIONS: [u32; 22] = [
    0x0192, 0x00B5, 0x03C0, 0x2126, 0x03BC, 0x03A9, 0x0394, 0x0251, 0x0261, 0x00FF, 0x0250, 0x025C,
    0x0252, 0x0271, 0x0282, 0x029E, 0x0287, 0x0127, 0x0140, 0x023F, 0x0240, 0x026B,
];

fn swapcase(cp: u32) -> Option<u32> {
    crate::audit::unicode17::swap_case(cp)
}

pub fn case_mapping(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mappings = cmap_mappings(font);
    let codepoints: Vec<u32> = mappings.iter().map(|&(cp, _)| cp).collect();
    let present: HashSet<u32> = codepoints.iter().copied().collect();
    let mut problems = Vec::new();
    for &cp in &codepoints {
        if CASE_MAPPING_EXCEPTIONS.contains(&cp) {
            continue;
        }
        if !crate::audit::unicode_categories::is_letter(cp) {
            continue;
        }
        let Some(swapped) = swapcase(cp) else {
            continue;
        };
        if present.contains(&swapped) {
            continue;
        }
        problems.push(err(
            "case_mapping",
            format!("Missing case-swapping counterpart for U+{cp:04X}"),
            "cmap",
        ));
    }
    Ok(problems)
}

// ── 13. dotted_circle ─────────────────────────────────────────────────────

const INDIC_SCRIPT_TAGS: [&str; 19] = [
    "beng", "bng2", "deva", "dev2", "gujr", "gjr2", "guru", "gur2", "knda", "knd2", "mlym", "mlm2",
    "orya", "ory2", "sinh", "taml", "tml2", "telu", "tel2",
];
const USE_SCRIPT_TAGS: [&str; 76] = [
    "adlm", "ahom", "bali", "batk", "bhks", "brah", "bugi", "buhd", "cakm", "cham", "chrs", "cpmn",
    "diak", "dogr", "dupl", "egyp", "elym", "gong", "gonm", "gran", "hano", "hmng", "hmnp", "java",
    "kali", "kawi", "khar", "khoj", "kits", "kthi", "lana", "lepc", "limb", "mahj", "maka", "mand",
    "mani", "marc", "medf", "modi", "mong", "mtei", "mult", "nagm", "nand", "newa", "nko ", "ougr",
    "phag", "phlp", "plrd", "rjng", "rohg", "saur", "shrd", "sidd", "sind", "sogd", "sogo", "soyo",
    "sund", "sylo", "tagb", "takr", "tale", "tavt", "tfng", "tglg", "tibt", "tirh", "tnsa", "toto",
    "vith", "wcho", "yezi", "zanb",
];

fn tag_is_complex(tag: &Tag) -> bool {
    let text = std::str::from_utf8(tag).unwrap_or("");
    USE_SCRIPT_TAGS.contains(&text)
        || INDIC_SCRIPT_TAGS.contains(&text)
        || text == "khmr"
        || text == "mymr"
}

fn complex_shaper_font(font: &Font<'_>) -> bool {
    let mut tags = script_tags(font, "GSUB");
    tags.extend(script_tags(font, "GPOS"));
    tags.iter().any(tag_is_complex)
}

pub fn dotted_circle(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mappings = cmap_mappings(font);
    let by_cp: HashMap<u32, u32> = mappings.iter().copied().collect();
    let mapped: HashSet<u32> = mappings.iter().map(|&(_cp, gid)| gid).collect();
    let maxp = if font.has_table("maxp") {
        match font.maxp().map_err(check_error)? {
            Some(m) => m,
            None => return Ok(Vec::new()),
        }
    } else {
        return Ok(Vec::new());
    };
    if !font.has_table("hmtx") {
        return Ok(Vec::new());
    }
    let metrics: Option<Hmtx> = if font.has_table("hhea") {
        match font.hhea().map_err(check_error)? {
            Some(hhea) => Some(
                font.hmtx(hhea.number_of_h_metrics, maxp.num_glyphs)
                    .map_err(check_error)?,
            ),
            None => None,
        }
    } else {
        None
    };
    let advance = |gid: u32| -> u32 {
        metrics
            .as_ref()
            .and_then(|m| m.advance_width(gid))
            .map(u32::from)
            .unwrap_or(0)
    };
    let mut nonspacing: Vec<u32> = Vec::new();
    for gid in 0..u32::from(maxp.num_glyphs) {
        if gdef_class(font, gid) == 3 && mapped.contains(&gid) && advance(gid) == 0 {
            nonspacing.push(gid);
        }
    }
    if nonspacing.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(&dotted) = by_cp.get(&0x25CC) {
        let (does_attach, attachments) = mark_base_attachments(font);
        let dc_marks = attachments.get(&dotted);
        let unattached: Vec<u32> = nonspacing
            .into_iter()
            .filter(|gid| {
                does_attach.contains(gid) && !dc_marks.is_some_and(|marks| marks.contains(gid))
            })
            .collect();
        if unattached.is_empty() {
            return Ok(Vec::new());
        }
        let names = GlyphNameTable::new(font);
        let bullets: Vec<String> = unattached
            .iter()
            .map(|gid| format!("* {}", names.name_or_glyph(*gid)))
            .collect();
        return Ok(vec![err(
            "dotted_circle",
            format!(
                "The following glyphs could not be attached to the dotted circle glyph:\n\n{}",
                bullets.join("\n")
            ),
            "GPOS.lookups",
        )]);
    }
    if complex_shaper_font(font) {
        Ok(vec![err(
            "dotted_circle",
            "No dotted circle glyph present and font uses a complex shaper",
            "cmap",
        )])
    } else {
        Ok(vec![warn(
            "dotted_circle",
            "No dotted circle glyph present",
            "cmap",
        )])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: f64, y: f64) -> Pt {
        Pt { x, y }
    }

    fn square_contour(x: f64, y: f64, size: f64, reverse: bool) -> PathContour {
        let mut pts = [(x, y), (x + size, y), (x + size, y + size), (x, y + size)];
        if reverse {
            pts.reverse();
        }
        let start = pt(pts[0].0, pts[0].1);
        let mut segs = Vec::new();
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            segs.push(Seg::Line {
                p0: pt(a.0, a.1),
                p1: pt(b.0, b.1),
            });
        }
        PathContour { start, segs }
    }

    #[test]
    fn midpoint_truncates_toward_zero() {
        assert_eq!(midpoint_i32(0, 1), 0);
        assert_eq!(midpoint_i32(-1, 0), 0);
        assert_eq!(midpoint_i32(-3, 0), -1);
        assert_eq!(midpoint_i32(10, 20), 15);
    }

    #[test]
    fn overlap_detection_matches_nonzero_vs_evenodd() {
        let a = square_contour(0.0, 0.0, 100.0, false);
        let b = square_contour(50.0, 50.0, 100.0, false);
        let disjoint = square_contour(200.0, 200.0, 50.0, false);
        let hole_opposite = square_contour(25.0, 25.0, 50.0, true);
        let nested_same = square_contour(25.0, 25.0, 50.0, false);
        assert!(!glyph_overlaps(std::slice::from_ref(&a)));
        assert!(glyph_overlaps(&[a.clone(), b.clone()]));
        assert!(!glyph_overlaps(&[a.clone(), disjoint]));
        assert!(!glyph_overlaps(&[a.clone(), hole_opposite]));
        assert!(glyph_overlaps(&[a, nested_same]));
    }

    #[test]
    fn segment_debug_matches_kurbo() {
        let line = Seg::Line {
            p0: pt(180.0, 68.0),
            p1: pt(195.0, 68.0),
        };
        assert_eq!(
            seg_debug(&line),
            "Line(Line { p0: (180.0, 68.0), p1: (195.0, 68.0) })"
        );
        assert_eq!(
            seg_debug(&Seg::Quad {
                p0: pt(0.0, 0.0),
                p1: pt(1.5, 2.0),
                p2: pt(3.0, 0.0)
            }),
            "Quad(QuadBez { p0: (0.0, 0.0), p1: (1.5, 2.0), p2: (3.0, 0.0) })"
        );
    }

    #[test]
    fn arclen_line_and_quad() {
        let line = Seg::Line {
            p0: pt(0.0, 0.0),
            p1: pt(3.0, 4.0),
        };
        assert_eq!(seg_arclen(&line, 0.01), 5.0);
        let quad = Seg::Quad {
            p0: pt(0.0, 0.0),
            p1: pt(50.0, 0.0),
            p2: pt(100.0, 0.0),
        };
        assert!((seg_arclen(&quad, 0.01) - 100.0).abs() < 1e-6);
    }

    #[test]
    fn coverage_reads_both_formats() {
        let mut data = vec![0u8; 0];
        data.extend_from_slice(&[0, 1, 0, 2, 0, 5, 0, 9]); // format 1, count 2, [5, 9]
        assert_eq!(coverage_glyphs(&data, 0), Some(vec![5, 9]));
        let mut data2 = vec![0u8; 0];
        data2.extend_from_slice(&[0, 2, 0, 1, 0, 4, 0, 6, 0, 0]); // format 2: 4..=6
        assert_eq!(coverage_glyphs(&data2, 0), Some(vec![4, 5, 6]));
    }

    #[test]
    fn simple_overlap_bit_reads_first_flag() {
        // nc=1, bbox 0, endPts [0], instructionLength 0, flag 0x41 (on-curve + overlap)
        let mut g = Vec::new();
        g.extend_from_slice(&1i16.to_be_bytes());
        g.extend_from_slice(&[0u8; 8]);
        g.extend_from_slice(&0u16.to_be_bytes());
        g.extend_from_slice(&0u16.to_be_bytes());
        g.push(0x41);
        assert!(simple_overlap_bit(&g));
        *g.last_mut().unwrap() = 0x01;
        assert!(!simple_overlap_bit(&g));
    }

    #[test]
    fn swapcase_single_char_only() {
        assert_eq!(swapcase(0x41), Some(0x61));
        assert_eq!(swapcase(0x61), Some(0x41));
        assert_eq!(swapcase(0xDF), None); // ß -> SS is multi-character
        assert_eq!(swapcase(0x30), None);
    }

    #[test]
    fn unicode_tables_cover_ascii_cases() {
        assert!(crate::audit::unicode17::is_upper_letter(0x41));
        assert!(!crate::audit::unicode17::is_upper_letter(0x61));
        assert!(crate::audit::unicode17::is_lower_letter(0x61));
        assert!(!crate::audit::unicode17::is_lower_letter(0x41));
    }
}
