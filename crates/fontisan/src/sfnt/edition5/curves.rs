//! Cubic and conic `glyf` outlines (ISO/IEC 14496-22:2026, 5.2.8).
//!
//! The 5th edition adds a `CUBIC` bit (0x80) to the simple-glyph point flags:
//! a quadratic off-curve point is a conic (TrueType quadratic) control point,
//! and an off-curve point with the `CUBIC` bit set is one of the two control
//! points of a cubic Bézier segment. The two curve kinds can be mixed within
//! one contour (glyf format 1); a format-0 glyph is the special case with no
//! `CUBIC` bit set.
//!
//! The restrictions the specification puts on the flag (5.2.8, "Simple Glyph
//! Description"), all checked by [`validate_contour`]:
//!  * `CUBIC` must only be set on off-curve points;
//!  * consecutive cubic off-curve points without wrap-around must be even;
//!  * the off-curve points between two on-curve points (with wrap-around) must
//!    either all have `CUBIC` clear or all have it set.
//!
//! [`contour_segments`] decomposes a contour into the line/quadratic/cubic
//! segments the flag rules describe, inserting the implied on-curve midpoints
//! (between every second cubic off-curve point and the next one, and between
//! two quadratic off-curve points). The state machine mirrors FreeType's and
//! read-fonts' path walker (ISO OFF rules).

use super::super::outlines::{Contour, GlyphOutline, Point};

/// The `CUBIC` simple-glyph flag (bit 7).
pub const FLAG_CUBIC: u8 = 0x80;

/// A reason a contour's curve flags violate the specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurveViolation {
    /// Index of the offending point (when the violation names one).
    pub point: Option<usize>,
    pub message: String,
}

impl CurveViolation {
    fn at(point: usize, message: impl Into<String>) -> Self {
        Self {
            point: Some(point),
            message: message.into(),
        }
    }
}

/// One decomposed contour segment in font units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveSegment {
    /// Straight segment to the point.
    Line(i32, i32),
    /// Quadratic (conic) segment with one control point and the end point.
    Quad(i32, i32, i32, i32),
    /// Cubic segment with two control points and the end point.
    Cubic(i32, i32, i32, i32, i32, i32),
}

/// Checks the `CUBIC`-flag restrictions on one contour (cyclically, as the
/// spec describes). A contour with both `on_curve` and `cubic` set on a point
/// is rejected.
pub fn validate_contour(contour: &Contour) -> Vec<CurveViolation> {
    let pts = &contour.points;
    let n = pts.len();
    let mut out = Vec::new();
    if n == 0 {
        return out;
    }
    for (i, p) in pts.iter().enumerate() {
        if p.on_curve && p.cubic {
            out.push(CurveViolation::at(
                i,
                format!("point {i}: CUBIC flag must be clear on on-curve points"),
            ));
        }
    }
    // Consecutive cubic off-curve points without wrap-around must be even.
    let mut i = 0usize;
    while i < n {
        if pts[i].on_curve || !pts[i].cubic {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && !pts[i].on_curve && pts[i].cubic {
            i += 1;
        }
        let run = i - start;
        if run % 2 != 0 {
            out.push(CurveViolation::at(
                start,
                format!(
                    "points {start}..{}: odd run of {run} cubic off-curve points",
                    i - 1
                ),
            ));
        }
    }
    // Off-curve points between two on-curve points (with wrap-around) must all
    // agree on the CUBIC flag. Each gap after an on-curve point up to the next
    // on-curve point is checked cyclically.
    let on_indices: Vec<usize> = pts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.on_curve)
        .map(|(i, _)| i)
        .collect();
    if on_indices.is_empty() {
        // A contour with no on-curve point at all: the whole contour is one
        // run and every point must have the same curve kind.
        let cubic = pts.iter().filter(|p| p.cubic).count();
        if cubic != 0 && cubic != n {
            out.push(CurveViolation::at(
                0,
                "contour mixes cubic and quadratic off-curve points with no on-curve point",
            ));
        }
        return out;
    }
    for (k, &on) in on_indices.iter().enumerate() {
        let next_on = on_indices[(k + 1) % on_indices.len()];
        let mut j = (on + 1) % n;
        let mut have_cubic = false;
        let mut have_quad = false;
        let mut first_off = None;
        while j != next_on {
            if !pts[j].on_curve {
                if pts[j].cubic {
                    have_cubic = true;
                } else {
                    have_quad = true;
                }
                if first_off.is_none() {
                    first_off = Some(j);
                }
            }
            j = (j + 1) % n;
        }
        if have_cubic && have_quad {
            out.push(CurveViolation::at(
                first_off.unwrap_or(on),
                format!(
                    "off-curve points between on-curve points {on} and {next_on} mix CUBIC and quadratic flags"
                ),
            ));
        }
    }
    out
}

/// Checks every contour of a decoded outline.
pub fn validate_outline(outline: &GlyphOutline) -> Vec<CurveViolation> {
    let mut out = Vec::new();
    for (ci, contour) in outline.contours.iter().enumerate() {
        for v in validate_contour(contour) {
            out.push(CurveViolation {
                point: v.point,
                message: format!("contour {ci}: {}", v.message),
            });
        }
    }
    out
}

/// Whether any point of a decoded outline carries the `CUBIC` flag.
pub fn outline_has_cubic(outline: &GlyphOutline) -> bool {
    outline
        .contours
        .iter()
        .any(|c| c.points.iter().any(|p| p.cubic))
}

fn midpoint(a: Point, b: Point) -> (i32, i32) {
    ((a.x + b.x) / 2, (a.y + b.y) / 2)
}

fn is_quad(p: Point) -> bool {
    !p.on_curve && !p.cubic
}

fn is_cubic(p: Point) -> bool {
    !p.on_curve && p.cubic
}

/// Pending off-curve points while emitting a contour's path (read-fonts'
/// `PendingState`).
#[derive(Clone, Copy)]
enum Pending {
    Empty,
    Quad(Point),
    Cubic(Point),
    TwoCubics(Point, Point),
}

impl Pending {
    fn emit(&mut self, p: Point, out: &mut Vec<CurveSegment>) -> bool {
        if p.on_curve {
            match *self {
                Pending::Empty => {
                    out.push(CurveSegment::Line(p.x, p.y));
                }
                Pending::Quad(c) => {
                    out.push(CurveSegment::Quad(c.x, c.y, p.x, p.y));
                    *self = Pending::Empty;
                }
                Pending::Cubic(_) => return false,
                Pending::TwoCubics(c0, c1) => {
                    out.push(CurveSegment::Cubic(c0.x, c0.y, c1.x, c1.y, p.x, p.y));
                    *self = Pending::Empty;
                }
            }
            return true;
        }
        let cubic = p.cubic;
        match *self {
            Pending::Empty => {
                *self = if cubic {
                    Pending::Cubic(p)
                } else {
                    Pending::Quad(p)
                };
            }
            Pending::Quad(q) => {
                if cubic {
                    return false;
                }
                let (mx, my) = midpoint(q, p);
                out.push(CurveSegment::Quad(q.x, q.y, mx, my));
                *self = Pending::Quad(p);
            }
            Pending::Cubic(c) => {
                if !cubic {
                    return false;
                }
                *self = Pending::TwoCubics(c, p);
            }
            Pending::TwoCubics(c0, c1) => {
                if !cubic {
                    return false;
                }
                let (mx, my) = midpoint(c1, p);
                out.push(CurveSegment::Cubic(c0.x, c0.y, c1.x, c1.y, mx, my));
                *self = Pending::Cubic(p);
            }
        }
        true
    }

    fn finish(mut self, start: Point, out: &mut Vec<CurveSegment>) -> bool {
        if !matches!(self, Pending::Empty) {
            // A contour always ends on an explicit on-curve point.
            let mut p = start;
            p.on_curve = true;
            p.cubic = false;
            if !self.emit(p, out) {
                return false;
            }
        }
        true
    }
}

/// The point a contour starts at under FreeType's `ScanBackward` rule: the
/// first point when it is on-curve, the last point when it is on-curve, else
/// the midpoint between the last and first points. `None` when the stream
/// mixes curve kinds at the start without an on-curve anchor.
pub fn contour_start(contour: &Contour) -> Option<Point> {
    let pts = &contour.points;
    let n = pts.len();
    if n == 0 {
        return None;
    }
    let first = pts[0];
    if first.on_curve {
        return Some(first);
    }
    let last = pts[n - 1];
    if last.on_curve {
        return Some(last);
    }
    if is_cubic(first) && is_cubic(last) {
        let (mx, my) = midpoint(last, first);
        return Some(Point {
            x: mx,
            y: my,
            on_curve: false,
            cubic: true,
        });
    }
    if is_quad(first) && is_quad(last) {
        let (mx, my) = midpoint(last, first);
        return Some(Point {
            x: mx,
            y: my,
            on_curve: false,
            cubic: false,
        });
    }
    None
}

/// Decomposes a contour's points into line, quadratic and cubic segments.
///
/// FreeType's `ScanBackward` start rule: an on-curve first point starts the
/// contour; an off-curve first point starts at the last point when it is
/// on-curve, at the midpoint between the last and first points otherwise.
/// Returns an empty list when the point stream does not describe a path
/// (mixing curve kinds in one run, an incomplete cubic pair): [`validate_contour`]
/// reports why.
pub fn contour_segments(contour: &Contour) -> Vec<CurveSegment> {
    let pts = &contour.points;
    let n = pts.len();
    let mut out = Vec::new();
    if n == 0 {
        return out;
    }
    let first = pts[0];
    let (start_point, base, count) = if first.on_curve {
        (first, 1, n - 1)
    } else if is_cubic(first) {
        let last = pts[n - 1];
        if last.on_curve {
            (last, 0, n - 1)
        } else if is_cubic(last) {
            // ISO OFF treats the first point as the first cubic control,
            // including contours consisting entirely of cubic controls.
            let (mx, my) = midpoint(last, first);
            (
                Point {
                    x: mx,
                    y: my,
                    on_curve: false,
                    cubic: true,
                },
                0,
                n,
            )
        } else {
            return out;
        }
    } else {
        let last = pts[n - 1];
        if last.on_curve {
            (last, 0, n - 1)
        } else if is_quad(last) {
            let (mx, my) = midpoint(last, first);
            (
                Point {
                    x: mx,
                    y: my,
                    on_curve: false,
                    cubic: false,
                },
                0,
                n,
            )
        } else {
            return out;
        }
    };
    let mut state = Pending::Empty;
    for k in 0..count {
        let p = pts[(base + k) % n];
        if !state.emit(p, &mut out) {
            return Vec::new();
        }
    }
    if !state.finish(start_point, &mut out) {
        return Vec::new();
    }
    out
}

/// Scans a simple glyph's flag stream for an off-curve `CUBIC` point without
/// decoding coordinates. Composite glyphs return false (their components are
/// scanned individually). Malformed or truncated glyphs return false.
pub fn glyf_glyph_has_cubic(glyph: &[u8]) -> bool {
    if glyph.len() < 10 {
        return false;
    }
    let nc = i16::from_be_bytes([glyph[0], glyph[1]]);
    if nc < 0 {
        return false;
    }
    let n = nc as usize;
    let ends_at = 10usize;
    let Some(ends) = glyph.get(ends_at..ends_at + n * 2) else {
        return false;
    };
    let point_count = if n == 0 {
        0
    } else {
        let last = &ends[ends.len() - 2..];
        usize::from(u16::from_be_bytes([last[0], last[1]])) + 1
    };
    let mut pos = ends_at + n * 2;
    let Some(il) = glyph.get(pos..pos + 2) else {
        return false;
    };
    let ilen = usize::from(u16::from_be_bytes([il[0], il[1]]));
    pos += 2 + ilen;
    let mut seen = 0usize;
    while seen < point_count {
        let Some(&flag) = glyph.get(pos) else {
            return false;
        };
        pos += 1;
        seen += 1;
        if flag & 0x08 != 0 {
            let Some(&rep) = glyph.get(pos) else {
                return false;
            };
            pos += 1;
            seen += usize::from(rep);
        }
        if flag & FLAG_CUBIC != 0 && flag & 0x01 == 0 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: i32, y: i32, on_curve: bool, cubic: bool) -> Point {
        Point {
            x,
            y,
            on_curve,
            cubic,
        }
    }

    fn contour(points: Vec<Point>) -> Contour {
        Contour {
            points,
            cubic: false,
        }
    }

    #[test]
    fn a_pure_quadratic_contour_has_no_violations() {
        let c = contour(vec![
            pt(0, 0, true, false),
            pt(10, 10, false, false),
            pt(20, 0, true, false),
        ]);
        assert!(validate_contour(&c).is_empty());
        // The closing edge back to the start point is implicit in a contour.
        assert_eq!(
            contour_segments(&c),
            vec![CurveSegment::Quad(10, 10, 20, 0)]
        );
    }

    #[test]
    fn a_cubic_segment_decomposes_to_one_cubic() {
        // Same Y-shape as read-fonts' cubic glyf test.
        let c = contour(vec![
            pt(278, 710, true, false),
            pt(278, 470, true, false),
            pt(300, 500, false, true),
            pt(800, 500, false, true),
            pt(998, 470, true, false),
            pt(998, 710, true, false),
        ]);
        assert!(validate_contour(&c).is_empty());
        assert_eq!(
            contour_segments(&c),
            vec![
                CurveSegment::Line(278, 470),
                CurveSegment::Cubic(300, 500, 800, 500, 998, 470),
                CurveSegment::Line(998, 710),
            ]
        );
    }

    #[test]
    fn cubic_on_an_on_curve_point_is_rejected() {
        let c = contour(vec![pt(0, 0, true, true), pt(10, 0, true, false)]);
        let v = validate_contour(&c);
        assert!(!v.is_empty());
        assert!(v[0].message.contains("CUBIC flag must be clear"));
    }

    #[test]
    fn an_odd_cubic_run_is_rejected() {
        let c = contour(vec![
            pt(0, 0, true, false),
            pt(10, 0, false, true),
            pt(20, 0, false, true),
            pt(30, 0, false, true),
            pt(40, 0, true, false),
        ]);
        let v = validate_contour(&c);
        assert!(v.iter().any(|x| x.message.contains("odd run of 3")));
    }

    #[test]
    fn mixing_cubic_and_quadratic_between_on_curve_points_is_rejected() {
        let c = contour(vec![
            pt(0, 0, true, false),
            pt(10, 0, false, true),
            pt(20, 0, false, false),
            pt(30, 0, true, false),
        ]);
        let v = validate_contour(&c);
        assert!(v.iter().any(|x| x.message.contains("mix CUBIC")));
    }

    #[test]
    fn a_contour_with_only_cubic_controls_is_valid_when_even() {
        let c = contour(vec![
            pt(0, 0, false, true),
            pt(10, 0, false, true),
            pt(20, 0, false, true),
            pt(30, 0, false, true),
        ]);
        assert!(validate_contour(&c).is_empty());
    }

    #[test]
    fn two_cubics_in_a_row_imply_a_midpoint_end() {
        let c = contour(vec![
            pt(0, 0, true, false),
            pt(0, 0, false, true),
            pt(8, 0, false, true),
            pt(16, 0, false, true),
            pt(24, 0, false, true),
            pt(32, 0, true, false),
        ]);
        assert_eq!(
            contour_segments(&c),
            vec![
                CurveSegment::Cubic(0, 0, 8, 0, 12, 0),
                CurveSegment::Cubic(16, 0, 24, 0, 32, 0),
            ]
        );
    }
}
