//! 5th-edition static instancing (ISO/IEC 14496-22:2026).
//!
//! Edition-5 fonts bring VARC variable composites, cubic/conic `glyf`
//! outlines, `avar` version 2 and the uppercase extended tables for more than
//! 65,535 glyphs. Instancing those through the legacy Ruby-port instancer
//! would drop cubic flags, misread 24-bit glyph counts and cannot expand
//! VARC composites at all, so this module draws every glyph at the requested
//! normalized location through skrifa (the substrate's reference outline and
//! VARC engine) and writes a static sfnt:
//!
//! * outlines are flattened into simple `glyf` glyphs (cubic controls keep the
//!   `CUBIC` flag; VARC components are transformed and composed);
//! * metric, profile and header tables are rewritten, using the uppercase
//!   `MAXP`/`GLYF`/`LOCA`/`HHEA`/`HMTX` pair when the glyph count exceeds
//!   65,535 and the legacy lowercase tables otherwise;
//! * variation tables (`fvar`, `gvar`/`GVAR`, `avar`, `HVAR`, `VVAR`, `MVAR`,
//!   `STAT`, `cvar`, `DSIG`, `VARC`) are dropped;
//! * `OS/2` and `name` are updated the same way the legacy instancer does,
//!   and MVAR/cvar/layout variation data are resolved with the same helpers.

use super::axis::AxisSpace;
use super::bytes::*;
use super::mvar::MvarApplier;
use crate::convert::{ConvertError, Tables, write_font_alphabetical};
use crate::sfnt::edition5::extended::{HheaExtended, MaxpExtended, VheaExtended, VheaLegacy};
use crate::sfnt::{Hhea, HheaProfile, Maxp, MaxpProfile, VheaProfile, VmtxProfile};
use skrifa::MetadataProvider;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};

const MISSING_CLASS: &str = "Fontisan::MissingVariationTableError";
const TABLE_CLASS: &str = "Fontisan::MissingTableError";

/// Tables the 5th-edition instancer drops or rewrites.
const DROPPED: [&[u8; 4]; 27] = [
    b"fvar", b"gvar", b"GVAR", b"avar", b"HVAR", b"VVAR", b"MVAR", b"STAT", b"cvar", b"DSIG",
    b"VARC", b"glyf", b"loca", b"GLYF", b"LOCA", b"maxp", b"MAXP", b"hhea", b"HHEA", b"hmtx",
    b"HMTX", b"vhea", b"VHEA", b"vmtx", b"VMTX", b"CFF ", b"CFF2",
];

fn get<'a>(t: &'a Tables, tag: &[u8; 4]) -> Option<&'a Vec<u8>> {
    t.iter().find(|(k, _)| k == tag).map(|(_, v)| v)
}

fn put(t: &mut Tables, tag: &[u8; 4], data: Vec<u8>) {
    match t.iter_mut().find(|(k, _)| k == tag) {
        Some(slot) => slot.1 = data,
        None => t.push((*tag, data)),
    }
}

fn has(t: &Tables, tag: &[u8; 4]) -> bool {
    get(t, tag).is_some()
}

fn sfnt_err(e: crate::sfnt::Error) -> ConvertError {
    ConvertError::new(
        match e.class.ruby_name() {
            "Fontisan::CorruptedTableError" => "Fontisan::CorruptedTableError",
            _ => crate::convert::ERROR_CLASS,
        },
        e.message,
    )
}

/// Whether a font has to go through the 5th-edition instancer: VARC, an
/// uppercase extended table, avar version 2, or a glyf with cubic flags.
pub(crate) fn needs_edition5(tables: &Tables) -> bool {
    if [
        b"VARC", b"GLYF", b"LOCA", b"MAXP", b"HHEA", b"VHEA", b"HMTX", b"VMTX", b"GVAR", b"DMAP",
    ]
    .iter()
    .any(|tag| has(tables, tag))
    {
        return true;
    }
    if get(tables, b"avar")
        .and_then(|d| d.get(0..2))
        .is_some_and(|b| u16::from_be_bytes([b[0], b[1]]) >= 2)
    {
        return true;
    }
    if get(tables, b"head")
        .and_then(|d| d.get(52..54))
        .is_some_and(|b| i16::from_be_bytes([b[0], b[1]]) == 1)
    {
        return true;
    }
    glyf_has_cubic(tables)
}

fn glyf_has_cubic(tables: &Tables) -> bool {
    let wide = get(tables, b"GLYF").is_some();
    let (glyf, loca) = if wide {
        match (get(tables, b"GLYF"), get(tables, b"LOCA")) {
            (Some(g), Some(l)) => (g.as_slice(), l.as_slice()),
            _ => return false,
        }
    } else {
        match (get(tables, b"glyf"), get(tables, b"loca")) {
            (Some(g), Some(l)) => (g.as_slice(), l.as_slice()),
            _ => return false,
        }
    };
    let Some(head) = get(tables, b"head").filter(|d| d.len() >= 54) else {
        return false;
    };
    let format = i16::from_be_bytes([head[50], head[51]]);
    if format != 0 && format != 1 {
        return false;
    }
    let count = if let Some(d) = get(tables, b"MAXP") {
        match MaxpExtended::parse(d) {
            Ok(m) => m.num_glyphs,
            Err(_) => return false,
        }
    } else if let Some(d) = get(tables, b"maxp") {
        match Maxp::parse(d) {
            Ok(m) => u32::from(m.num_glyphs),
            Err(_) => return false,
        }
    } else {
        return false;
    };
    let slices = if wide {
        crate::sfnt::edition5::extended::glyf_ranges(glyf, loca, format, count)
    } else {
        // Legacy loca has a 16-bit count, which the slice helper maps.
        crate::sfnt::glyf_slices(glyf, loca, format, count as u16)
    };
    let Ok(slices) = slices else {
        return false;
    };
    slices
        .iter()
        .any(|g| crate::sfnt::edition5::curves::glyf_glyph_has_cubic(g))
}

/// A flattened glyph outline point: `(x, y, on_curve, cubic)`.
type Pt = (i32, i32, bool, bool);

#[derive(Default)]
struct GlyfPen {
    contours: Vec<Vec<Pt>>,
    current: Vec<Pt>,
}

type EncodedGlyph = (Vec<u8>, Option<[i16; 4]>, usize, usize);

impl GlyfPen {
    fn r(v: f32) -> i32 {
        v.round() as i32
    }
    fn flush(&mut self) {
        if !self.current.is_empty() {
            self.contours.push(std::mem::take(&mut self.current));
        }
    }
    fn finish(mut self) -> Vec<Vec<Pt>> {
        self.flush();
        for c in &mut self.contours {
            // The closing point equal to the start is implicit in glyf.
            if c.len() > 1 {
                let first = c[0];
                let last = *c.last().unwrap();
                if last.2 && last.0 == first.0 && last.1 == first.1 {
                    c.pop();
                }
            }
        }
        self.contours.retain(|c| !c.is_empty());
        self.contours
    }
}

impl OutlinePen for GlyfPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.flush();
        self.current.push((Self::r(x), Self::r(y), true, false));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.current.push((Self::r(x), Self::r(y), true, false));
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.current
            .push((Self::r(cx0), Self::r(cy0), false, false));
        self.current.push((Self::r(x), Self::r(y), true, false));
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.current.push((Self::r(cx0), Self::r(cy0), false, true));
        self.current.push((Self::r(cx1), Self::r(cy1), false, true));
        self.current.push((Self::r(x), Self::r(y), true, false));
    }
    fn close(&mut self) {
        self.flush();
    }
}

struct StaticGlyph {
    data: Vec<u8>,
    bbox: Option<[i16; 4]>,
    advance: i64,
    metric_lsb: i64,
}

fn encode_glyph(contours: &[Vec<Pt>]) -> Result<EncodedGlyph, ConvertError> {
    if contours.is_empty() {
        return Ok((Vec::new(), None, 0, 0));
    }
    if contours.len() > i16::MAX as usize {
        return Err(corrupted("too many contours in one glyph"));
    }
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut total = 0usize;
    for c in contours {
        for &(x, y, _, _) in c {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        total += c.len();
    }
    if total > usize::from(u16::MAX) + 1 {
        return Err(corrupted("too many points in one glyph"));
    }
    let bbox = [
        i16::try_from(min_x).map_err(|_| bad())?,
        i16::try_from(min_y).map_err(|_| bad())?,
        i16::try_from(max_x).map_err(|_| bad())?,
        i16::try_from(max_y).map_err(|_| bad())?,
    ];
    let mut out = Vec::new();
    out.extend_from_slice(&(contours.len() as i16).to_be_bytes());
    for v in bbox {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut end = 0usize;
    for c in contours {
        end += c.len();
        out.extend_from_slice(&((end - 1) as u16).to_be_bytes());
    }
    out.extend_from_slice(&0u16.to_be_bytes()); // instructions
    let mut flags = Vec::with_capacity(total);
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    let (mut px, mut py) = (0i32, 0i32);
    for c in contours {
        for &(x, y, on_curve, cubic) in c {
            let mut f = if on_curve { 0x01u8 } else { 0 };
            if cubic && !on_curve {
                f |= 0x80;
            }
            let dx = i16::try_from(x - px).map_err(|_| bad())?;
            let dy = i16::try_from(y - py).map_err(|_| bad())?;
            if dx == 0 {
                f |= 0x10;
            } else {
                xs.extend_from_slice(&dx.to_be_bytes());
            }
            if dy == 0 {
                f |= 0x20;
            } else {
                ys.extend_from_slice(&dy.to_be_bytes());
            }
            flags.push(f);
            px = x;
            py = y;
        }
    }
    out.extend_from_slice(&flags);
    out.extend_from_slice(&xs);
    out.extend_from_slice(&ys);
    Ok((out, Some(bbox), total, contours.len()))
}

fn maxp_from_tables(tables: &Tables) -> Result<MaxpProfile, ConvertError> {
    if let Some(d) = get(tables, b"MAXP") {
        let m = MaxpExtended::parse(d).map_err(sfnt_err)?;
        return Ok(MaxpProfile {
            version_raw: m.version_raw,
            num_glyphs: m.num_glyphs,
            v1: m.v1,
            extended: true,
        });
    }
    if let Some(d) = get(tables, b"maxp") {
        let m = Maxp::parse(d).map_err(sfnt_err)?;
        return Ok(MaxpProfile::from_legacy(&m));
    }
    Err(ConvertError::new(
        TABLE_CLASS,
        "Font missing required maxp table",
    ))
}

fn hhea_from_tables(tables: &Tables) -> Result<HheaProfile, ConvertError> {
    if let Some(d) = get(tables, b"HHEA") {
        let h = HheaExtended::parse(d).map_err(sfnt_err)?;
        return Ok(HheaProfile::from_extended(&h));
    }
    if let Some(d) = get(tables, b"hhea") {
        let h = Hhea::parse(d).map_err(sfnt_err)?;
        return Ok(HheaProfile::from_legacy(&h));
    }
    Err(ConvertError::new(
        TABLE_CLASS,
        "Font missing required hhea table",
    ))
}

fn write_hhea(
    profile: &HheaProfile,
    wide: bool,
    lsbs: &[i64],
    advances: &[i64],
    bboxes: &[Option<[i16; 4]>],
) -> Vec<u8> {
    let drawn: Vec<usize> = bboxes
        .iter()
        .enumerate()
        .filter(|(_, b)| b.is_some())
        .map(|(i, _)| i)
        .collect();
    let advance_max = advances.iter().copied().max().unwrap_or(0);
    let (min_lsb, min_rsb, x_extent) = if drawn.is_empty() {
        (0i64, 0i64, 0i64)
    } else {
        let min_lsb = drawn.iter().map(|&i| lsbs[i]).min().unwrap_or(0);
        let min_rsb = drawn
            .iter()
            .map(|&i| {
                let b = bboxes[i].unwrap();
                advances[i] - lsbs[i] - i64::from(b[2] - b[0])
            })
            .min()
            .unwrap_or(0);
        let x_extent = drawn
            .iter()
            .map(|&i| {
                let b = bboxes[i].unwrap();
                lsbs[i] + i64::from(b[2] - b[0])
            })
            .max()
            .unwrap_or(0);
        (min_lsb, min_rsb, x_extent)
    };
    let mut out = Vec::with_capacity(if wide { 38 } else { 36 });
    out.extend_from_slice(&profile.version_raw.to_be_bytes());
    out.extend_from_slice(&profile.ascent.to_be_bytes());
    out.extend_from_slice(&profile.descent.to_be_bytes());
    out.extend_from_slice(&profile.line_gap.to_be_bytes());
    out.extend_from_slice(&(clamp_u16(advance_max) as u16).to_be_bytes());
    out.extend_from_slice(&(clamp_i16(min_lsb) as i16).to_be_bytes());
    out.extend_from_slice(&(clamp_i16(min_rsb) as i16).to_be_bytes());
    out.extend_from_slice(&(clamp_i16(x_extent) as i16).to_be_bytes());
    out.extend_from_slice(&profile.caret_slope_rise.to_be_bytes());
    out.extend_from_slice(&profile.caret_slope_run.to_be_bytes());
    out.extend_from_slice(&profile.caret_offset.to_be_bytes());
    out.extend_from_slice(&[0u8; 8]); // reserved
    out.extend_from_slice(&profile.metric_data_format.to_be_bytes());
    let count = advances.len() as u32;
    if wide {
        out.extend_from_slice(&count.to_be_bytes());
    } else {
        out.extend_from_slice(&(count.min(u32::from(u16::MAX)) as u16).to_be_bytes());
    }
    out
}

fn write_maxp(wide: bool, count: u32, v1: [u16; 13]) -> Vec<u8> {
    let mut out = Vec::with_capacity(if wide { 33 } else { 32 });
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    if wide {
        out.push((count >> 16) as u8);
        out.push((count >> 8) as u8);
        out.push(count as u8);
    } else {
        out.extend_from_slice(&(count as u16).to_be_bytes());
    }
    for v in v1 {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out
}

fn write_hmtx(glyphs: &[StaticGlyph], lsbs: &[i64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(glyphs.len() * 4);
    for (i, g) in glyphs.iter().enumerate() {
        out.extend_from_slice(&(g.advance.min(i64::from(u16::MAX)) as u16).to_be_bytes());
        out.extend_from_slice(&(clamp_i16(lsbs[i]) as i16).to_be_bytes());
    }
    out
}

fn vertical_tables(tables: &Tables) -> Option<(VheaProfile, VmtxProfile, u32)> {
    let vhea = if let Some(d) = get(tables, b"VHEA") {
        VheaExtended::parse(d)
            .ok()
            .map(|h| VheaProfile::from_extended(&h))
    } else if let Some(d) = get(tables, b"vhea") {
        VheaLegacy::parse(d)
            .ok()
            .map(|h| VheaProfile::from_legacy(&h))
    } else {
        None
    }?;
    let (data, extended) = if let Some(d) = get(tables, b"VMTX") {
        (d, true)
    } else {
        (get(tables, b"vmtx")?, false)
    };
    let count = maxp_from_tables(tables).ok()?.num_glyphs;
    let vmtx = VmtxProfile::parse(data, vhea.number_of_long_ver_metrics, count, extended).ok()?;
    Some((vhea, vmtx, count))
}

fn write_vhea(vhea: &VheaProfile, wide: bool, glyph_count: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(if wide { 38 } else { 36 });
    out.extend_from_slice(&vhea.version_raw.to_be_bytes());
    out.extend_from_slice(&vhea.ascent.to_be_bytes());
    out.extend_from_slice(&vhea.descent.to_be_bytes());
    out.extend_from_slice(&vhea.line_gap.to_be_bytes());
    out.extend_from_slice(&vhea.advance_height_max.to_be_bytes());
    out.extend_from_slice(&vhea.min_top_side_bearing.to_be_bytes());
    out.extend_from_slice(&vhea.min_bottom_side_bearing.to_be_bytes());
    out.extend_from_slice(&vhea.y_max_extent.to_be_bytes());
    out.extend_from_slice(&vhea.caret_slope_rise.to_be_bytes());
    out.extend_from_slice(&vhea.caret_slope_run.to_be_bytes());
    out.extend_from_slice(&vhea.caret_offset.to_be_bytes());
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&vhea.metric_data_format.to_be_bytes());
    if wide {
        out.extend_from_slice(&glyph_count.to_be_bytes());
    } else {
        out.extend_from_slice(&(glyph_count.min(u32::from(u16::MAX)) as u16).to_be_bytes());
    }
    out
}

fn write_vmtx(vmtx: &VmtxProfile, glyph_count: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(glyph_count as usize * 4);
    let last = vmtx.v_metrics.last().copied().unwrap_or_default();
    for gid in 0..glyph_count {
        let m = vmtx.metric_for(gid).unwrap_or(last);
        out.extend_from_slice(&m.advance_height.to_be_bytes());
        out.extend_from_slice(&m.tsb.to_be_bytes());
    }
    out
}

/// `TrueTypeInstancer#call` for a 5th-edition font (or one carrying cubic
/// `glyf` outlines), on a table map (directory order kept on input).
pub(crate) fn instance_tables_edition5(
    tables: &Tables,
    coords: &[([u8; 4], f64)],
) -> Result<Tables, ConvertError> {
    let Some(fvar) = get(tables, b"fvar") else {
        return Err(ConvertError::new(
            MISSING_CLASS,
            "Missing required variation table: fvar",
        ));
    };
    let space = AxisSpace::new(fvar, get(tables, b"avar").map(Vec::as_slice))?;
    let location = space.validate(coords)?;

    // Required table check, naming the legacy tag (as the legacy instancer
    // does) while accepting the 5th edition uppercase replacement.
    let has_pair =
        |legacy: &[u8; 4], extended: &[u8; 4]| has(tables, legacy) || has(tables, extended);
    let is_cff2 = has(tables, b"CFF2");
    if !has_pair(b"head", b"HEAD") {
        return Err(ConvertError::new(
            TABLE_CLASS,
            "Font missing required head table",
        ));
    }
    if get(tables, b"head").is_some_and(|d| d.len() < 54) {
        return Err(ConvertError::new(
            TABLE_CLASS,
            "head table is too short for indexToLocFormat",
        ));
    }
    for (legacy, ext, name) in [
        (b"hhea", b"HHEA", "hhea"),
        (b"hmtx", b"HMTX", "hmtx"),
        (b"maxp", b"MAXP", "maxp"),
    ] {
        if !has_pair(legacy, ext) {
            return Err(ConvertError::new(
                TABLE_CLASS,
                format!("Font missing required {name} table"),
            ));
        }
    }
    if !is_cff2 && !has_pair(b"loca", b"LOCA") {
        return Err(ConvertError::new(
            TABLE_CLASS,
            "Font missing required loca table",
        ));
    }

    let maxp = maxp_from_tables(tables)?;
    let hhea_profile = hhea_from_tables(tables)?;
    let glyph_count = maxp.num_glyphs as usize;
    if glyph_count == 0 {
        return Err(bad());
    }

    // Build an sfnt with a sorted table directory for skrifa; skrifa applies
    // fvar/avar (including avar version 2), VARC composites, cubic glyf and
    // the 24-bit extended tables.
    let sfnt_version = if is_cff2 || has(tables, b"CFF ") {
        0x4F54_544F
    } else {
        0x0001_0000
    };
    let sfnt = write_font_alphabetical(tables, sfnt_version);
    let font = skrifa::FontRef::new(&sfnt)
        .map_err(|e| ConvertError::transform(format!("5th-edition instancing: {e:?}")))?;
    let settings: Vec<(skrifa::Tag, f32)> = coords
        .iter()
        .map(|(tag, value)| (skrifa::Tag::new(tag), *value as f32))
        .collect();
    let loc = font.axes().location(settings);
    let loc_ref = LocationRef::new(loc.coords());
    let norm: Vec<f64> = loc.coords().iter().map(|c| c.to_f64()).collect();
    let size = Size::unscaled();
    let metrics = font.glyph_metrics(size, loc_ref);
    let metrics_count = metrics.glyph_count() as usize;
    if metrics_count != glyph_count {
        return Err(ConvertError::transform(format!(
            "5th-edition instancing: glyph count {metrics_count} does not match MAXP/maxp ({glyph_count})"
        )));
    }
    let outlines = font.outline_glyphs();
    let mut glyphs: Vec<StaticGlyph> = Vec::with_capacity(glyph_count);
    let mut any_cubic = false;
    let (mut max_points, mut max_contours) = (0usize, 0usize);
    let mut maxp_v1 = maxp.v1.unwrap_or([0, 0, 0, 0, 2, 0, 0, 0, 0, 64, 0, 0, 0]);
    for gid in 0..glyph_count {
        let id = skrifa::GlyphId::new(gid as u32);
        let mut pen = GlyfPen::default();
        if let Some(glyph) = outlines.get(id) {
            glyph
                .draw(DrawSettings::unhinted(size, loc_ref), &mut pen)
                .map_err(|e| {
                    ConvertError::transform(format!(
                        "5th-edition instancing: glyph {gid} outline failed: {e:?}"
                    ))
                })?;
        }
        let contours = pen.finish();
        if contours
            .iter()
            .any(|c| c.iter().any(|&(_, _, on, cubic)| cubic && !on))
        {
            any_cubic = true;
        }
        let (data, bbox, points, ncontours) = encode_glyph(&contours)?;
        max_points = max_points.max(points);
        max_contours = max_contours.max(ncontours);
        let advance = super::round(f64::from(metrics.advance_width(id).unwrap_or(0.0)))
            .clamp(0, i64::from(u16::MAX));
        let metric_lsb = clamp_i16(super::round(f64::from(
            metrics.left_side_bearing(id).unwrap_or(0.0),
        )));
        glyphs.push(StaticGlyph {
            data,
            bbox,
            advance,
            metric_lsb,
        });
    }
    maxp_v1[0] = max_points.min(usize::from(u16::MAX)) as u16;
    maxp_v1[1] = max_contours.min(usize::from(u16::MAX)) as u16;
    maxp_v1[2] = 0;
    maxp_v1[3] = 0;

    // Metrics and bounds.
    let lsbs: Vec<i64> = glyphs
        .iter()
        .map(|g| match g.bbox {
            Some(b) => i64::from(b[0]),
            None => g.metric_lsb,
        })
        .collect();
    let advances: Vec<i64> = glyphs.iter().map(|g| g.advance).collect();
    let bboxes: Vec<Option<[i16; 4]>> = glyphs.iter().map(|g| g.bbox).collect();

    let wide = glyph_count > 0xFFFF;
    let mut out: Tables = tables
        .iter()
        .filter(|(t, _)| !DROPPED.contains(&t))
        .cloned()
        .collect();

    // Outlines + location table.
    let mut glyf_bytes = Vec::new();
    let mut loca_offsets: Vec<u32> = Vec::with_capacity(glyph_count + 1);
    loca_offsets.push(0);
    for g in &glyphs {
        let mut data = g.data.clone();
        while data.len() % 4 != 0 {
            data.push(0);
        }
        glyf_bytes.extend_from_slice(&data);
        loca_offsets.push(glyf_bytes.len() as u32);
    }
    let loca_bytes: Vec<u8> = loca_offsets.iter().flat_map(|v| v.to_be_bytes()).collect();
    if wide {
        put(&mut out, b"GLYF", glyf_bytes);
        put(&mut out, b"LOCA", loca_bytes);
        put(
            &mut out,
            b"MAXP",
            write_maxp(true, glyph_count as u32, maxp_v1),
        );
        let hhea = write_hhea(&hhea_profile, true, &lsbs, &advances, &bboxes);
        put(&mut out, b"HHEA", hhea);
        put(&mut out, b"HMTX", write_hmtx(&glyphs, &lsbs));
    } else {
        put(&mut out, b"glyf", glyf_bytes);
        put(&mut out, b"loca", loca_bytes);
        put(
            &mut out,
            b"maxp",
            write_maxp(false, glyph_count as u32, maxp_v1),
        );
        let hhea = write_hhea(&hhea_profile, false, &lsbs, &advances, &bboxes);
        put(&mut out, b"hhea", hhea);
        put(&mut out, b"hmtx", write_hmtx(&glyphs, &lsbs));
    }
    if let Some((vhea, vmtx, count)) = vertical_tables(tables) {
        if wide {
            put(&mut out, b"VHEA", write_vhea(&vhea, true, count));
            put(&mut out, b"VMTX", write_vmtx(&vmtx, count));
        } else {
            put(&mut out, b"vhea", write_vhea(&vhea, false, count));
            put(&mut out, b"vmtx", write_vmtx(&vmtx, count));
        }
    }

    super::apply_cvar(&mut out, tables, &space, &norm)?;
    if let Some(mvar) = get(tables, b"MVAR") {
        MvarApplier::new(mvar).apply(&mut out, &norm)?;
    }
    super::layout::resolve_layout(&mut out, &norm)?;
    super::update_os2(&mut out, &space, &location);
    super::update_name(&mut out, fvar, &space, &location)?;

    // head: bbox, long loca, glyf data format.
    if let Some(head) = get(&out, b"head").cloned() {
        let mut head = head;
        let drawn: Vec<usize> = glyphs
            .iter()
            .enumerate()
            .filter(|(_, g)| g.bbox.is_some())
            .map(|(i, _)| i)
            .collect();
        if !drawn.is_empty() {
            let mins = |f: fn(&[i16; 4]) -> i16| {
                drawn
                    .iter()
                    .map(|&i| f(&glyphs[i].bbox.unwrap()))
                    .min()
                    .unwrap_or(0)
            };
            let maxs = |f: fn(&[i16; 4]) -> i16| {
                drawn
                    .iter()
                    .map(|&i| f(&glyphs[i].bbox.unwrap()))
                    .max()
                    .unwrap_or(0)
            };
            let vals = [
                mins(|b| b[0]),
                mins(|b| b[1]),
                maxs(|b| b[2]),
                maxs(|b| b[3]),
            ];
            if head.len() < 54 {
                return Err(bad());
            }
            for (i, v) in vals.iter().enumerate() {
                head[36 + i * 2..38 + i * 2].copy_from_slice(&v.to_be_bytes());
            }
        }
        if head.len() >= 54 {
            head[50..52].copy_from_slice(&1i16.to_be_bytes()); // long loca
            head[52..54].copy_from_slice(&(if any_cubic { 1i16 } else { 0 }).to_be_bytes());
        }
        put(&mut out, b"head", head);
    }

    Ok(out)
}
