//! Beyond-65,535 glyphs: the uppercase extended tables of
//! ISO/IEC 14496-22:2026 (5th edition).
//!
//! A font with more than 65,535 glyphs carries its profile, outlines, metrics
//! and variations in uppercase tables whose glyph counts and long-metric counts
//! are 24-bit or 32-bit:
//!
//! | legacy | extended |
//! |---|---|
//! | `maxp` | `MAXP` (24-bit `numGlyphs`) |
//! | `glyf`/`loca` | `GLYF`/`LOCA` (`GID_IS_24_BIT` composite flag 0x2000) |
//! | `hhea` | `HHEA` (`numberOfHMetrics` is `uint32`) |
//! | `vhea` | `VHEA` (`numberOfLongVerMetrics` is `uint32`) |
//! | `hmtx` | `HMTX` |
//! | `vmtx` | `VMTX` |
//! | `gvar` | `GVAR` (24-bit `glyphCount`, `Offset24` per-glyph data offset) |
//! | `cmap` | `DMAP` (adds format 15 UVS subtables with 24-bit glyph ids) |
//!
//! This module holds the typed parsers for those tables. The accessors on
//! [`Font`] that prefer them over the legacy tables live in [`super`].
//!
//! Error surface: the extended tables are not parsed by the Ruby reference, so
//! these parsers follow the same cursor contract as the legacy typed models
//! (a field with no bytes left is `EOFError`, a partial field `IOError`), with
//! `CorruptedTable` for cross-field inconsistencies found during validation.

use super::super::cursor::Cursor;
use super::super::error::{Error, ErrorClass};
use super::super::hmtx::LongHorMetric;
use super::super::tables::{Snapshot, Value};

/// `(legacy tag, extended tag)` pairs defined by the 5th edition.
pub const PAIRS: [(&str, &str); 9] = [
    ("maxp", "MAXP"),
    ("glyf", "GLYF"),
    ("loca", "LOCA"),
    ("hhea", "HHEA"),
    ("vhea", "VHEA"),
    ("hmtx", "HMTX"),
    ("vmtx", "VMTX"),
    ("gvar", "GVAR"),
    ("cmap", "DMAP"),
];

/// The uppercase table that replaces `legacy`, if one exists.
pub fn extended_tag(legacy: &str) -> Option<&'static str> {
    PAIRS.iter().find(|(l, _)| *l == legacy).map(|(_, e)| *e)
}

/// The legacy table that `extended` replaces, if any.
pub fn legacy_tag(extended: &str) -> Option<&'static str> {
    PAIRS.iter().find(|(_, e)| *e == extended).map(|(l, _)| *l)
}

/// Whether `tag` is one of the uppercase extended table tags.
pub fn is_extended_tag(tag: &str) -> bool {
    PAIRS.iter().any(|(_, e)| *e == tag)
}

/// Whether the tag selects DMAP-first mapping (`DMAP` is consulted before `cmap`).
pub fn has_extended_pair(font: &super::super::Font<'_>, legacy: &str) -> bool {
    font.has_table(legacy) || extended_tag(legacy).is_some_and(|e| font.has_table(e))
}

fn u24(c: &mut Cursor<'_>) -> Result<u32, Error> {
    let b = c.bytes(3)?;
    Ok((u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]))
}

// ---- MAXP ---------------------------------------------------------------

/// The uppercase `MAXP` table: `maxp` with a 24-bit glyph count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MaxpExtended {
    pub version_raw: i32,
    pub num_glyphs: u32,
    pub v1: Option<[u16; 13]>,
}

const MAXP_V1_NAMES: [&str; 13] = [
    "max_points",
    "max_contours",
    "max_composite_points",
    "max_composite_contours",
    "max_zones",
    "max_twilight_points",
    "max_storage",
    "max_function_defs",
    "max_instruction_defs",
    "max_stack_elements",
    "max_size_of_instructions",
    "max_component_elements",
    "max_component_depth",
];

/// maxp version 1.0, the only version with the TrueType fields.
const MAXP_VERSION_1_0: i32 = 0x0001_0000;

impl MaxpExtended {
    /// Parses a `MAXP` table from raw bytes.
    pub fn parse_bytes(data: &[u8]) -> Result<Self, Error> {
        Self::parse(data)
    }

    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.is_empty() {
            return Ok(Self::default());
        }
        let mut c = Cursor::new(data, 0);
        let version_raw = c.i32()?;
        let num_glyphs = u24(&mut c)?;
        let v1 = if version_raw == MAXP_VERSION_1_0 {
            let mut f = [0u16; 13];
            for x in &mut f {
                *x = c.u16()?;
            }
            Some(f)
        } else {
            None
        };
        Ok(Self {
            version_raw,
            num_glyphs,
            v1,
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut v = vec![
            ("version_raw", Value::Int(i64::from(self.version_raw))),
            ("num_glyphs", Value::Int(i64::from(self.num_glyphs))),
        ];
        if let Some(f) = &self.v1 {
            v.extend(
                MAXP_V1_NAMES
                    .iter()
                    .zip(f)
                    .map(|(n, x)| (*n, Value::Int(i64::from(*x)))),
            );
        }
        v
    }
}

// ---- HHEA / VHEA ---------------------------------------------------------

/// The uppercase `HHEA` table: `hhea` with a `uint32` `numberOfHMetrics`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HheaExtended {
    pub version_raw: i32,
    pub ascent: i16,
    pub descent: i16,
    pub line_gap: i16,
    pub advance_width_max: u16,
    pub min_left_side_bearing: i16,
    pub min_right_side_bearing: i16,
    pub x_max_extent: i16,
    pub caret_slope_rise: i16,
    pub caret_slope_run: i16,
    pub caret_offset: i16,
    pub reserved: [i16; 4],
    pub metric_data_format: i16,
    pub number_of_h_metrics: u32,
}

impl HheaExtended {
    /// Parses a `HHEA` table from raw bytes.
    pub fn parse_bytes(data: &[u8]) -> Result<Self, Error> {
        Self::parse(data)
    }

    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.is_empty() {
            return Ok(Self::default());
        }
        let mut c = Cursor::new(data, 0);
        let version_raw = c.i32()?;
        let (ascent, descent, line_gap) = (c.i16()?, c.i16()?, c.i16()?);
        let advance_width_max = c.u16()?;
        let (min_left_side_bearing, min_right_side_bearing, x_max_extent) =
            (c.i16()?, c.i16()?, c.i16()?);
        let (caret_slope_rise, caret_slope_run, caret_offset) = (c.i16()?, c.i16()?, c.i16()?);
        let mut reserved = [0i16; 4];
        for x in &mut reserved {
            *x = c.i16()?;
        }
        let metric_data_format = c.i16()?;
        let number_of_h_metrics = c.u32()?;
        Ok(Self {
            version_raw,
            ascent,
            descent,
            line_gap,
            advance_width_max,
            min_left_side_bearing,
            min_right_side_bearing,
            x_max_extent,
            caret_slope_rise,
            caret_slope_run,
            caret_offset,
            reserved,
            metric_data_format,
            number_of_h_metrics,
        })
    }
}

/// The fields `HHEA`, `hhea` and `VHEA`/`vhea` share, with a 32-bit metric
/// count. `snapshot` reproduces the Ruby `Hhea` field names for the legacy
/// table so `read` output stays byte-identical on non-edition-5 fonts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HheaProfile {
    pub version_raw: i32,
    pub ascent: i16,
    pub descent: i16,
    pub line_gap: i16,
    pub advance_width_max: u16,
    pub min_left_side_bearing: i16,
    pub min_right_side_bearing: i16,
    pub x_max_extent: i16,
    pub caret_slope_rise: i16,
    pub caret_slope_run: i16,
    pub caret_offset: i16,
    pub metric_data_format: i16,
    pub number_of_h_metrics: u32,
    /// True when parsed from the uppercase `HHEA` table.
    pub extended: bool,
}

impl HheaProfile {
    pub fn from_legacy(t: &super::super::Hhea) -> Self {
        Self {
            version_raw: t.version_raw,
            ascent: t.ascent,
            descent: t.descent,
            line_gap: t.line_gap,
            advance_width_max: t.advance_width_max,
            min_left_side_bearing: t.min_left_side_bearing,
            min_right_side_bearing: t.min_right_side_bearing,
            x_max_extent: t.x_max_extent,
            caret_slope_rise: t.caret_slope_rise,
            caret_slope_run: t.caret_slope_run,
            caret_offset: t.caret_offset,
            metric_data_format: t.metric_data_format,
            number_of_h_metrics: u32::from(t.number_of_h_metrics),
            extended: false,
        }
    }

    pub fn from_extended(t: &HheaExtended) -> Self {
        Self {
            version_raw: t.version_raw,
            ascent: t.ascent,
            descent: t.descent,
            line_gap: t.line_gap,
            advance_width_max: t.advance_width_max,
            min_left_side_bearing: t.min_left_side_bearing,
            min_right_side_bearing: t.min_right_side_bearing,
            x_max_extent: t.x_max_extent,
            caret_slope_rise: t.caret_slope_rise,
            caret_slope_run: t.caret_slope_run,
            caret_offset: t.caret_offset,
            metric_data_format: t.metric_data_format,
            number_of_h_metrics: t.number_of_h_metrics,
            extended: true,
        }
    }

    /// Ruby `Hhea` field names and values, in declaration order.
    pub fn snapshot(&self) -> Snapshot {
        vec![
            ("version_raw", Value::Int(i64::from(self.version_raw))),
            ("ascent", Value::Int(i64::from(self.ascent))),
            ("descent", Value::Int(i64::from(self.descent))),
            ("line_gap", Value::Int(i64::from(self.line_gap))),
            (
                "advance_width_max",
                Value::Int(i64::from(self.advance_width_max)),
            ),
            (
                "min_left_side_bearing",
                Value::Int(i64::from(self.min_left_side_bearing)),
            ),
            (
                "min_right_side_bearing",
                Value::Int(i64::from(self.min_right_side_bearing)),
            ),
            ("x_max_extent", Value::Int(i64::from(self.x_max_extent))),
            (
                "caret_slope_rise",
                Value::Int(i64::from(self.caret_slope_rise)),
            ),
            (
                "caret_slope_run",
                Value::Int(i64::from(self.caret_slope_run)),
            ),
            ("caret_offset", Value::Int(i64::from(self.caret_offset))),
            (
                "metric_data_format",
                Value::Int(i64::from(self.metric_data_format)),
            ),
            (
                "number_of_h_metrics",
                Value::Int(i64::from(self.number_of_h_metrics)),
            ),
        ]
    }
}

/// The uppercase `VHEA` table: `vhea` with a `uint32` metric count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VheaExtended {
    pub version_raw: i32,
    pub ascent: i16,
    pub descent: i16,
    pub line_gap: i16,
    pub advance_height_max: i16,
    pub min_top_side_bearing: i16,
    pub min_bottom_side_bearing: i16,
    pub y_max_extent: i16,
    pub caret_slope_rise: i16,
    pub caret_slope_run: i16,
    pub caret_offset: i16,
    pub reserved: [i16; 4],
    pub metric_data_format: i16,
    pub number_of_long_ver_metrics: u32,
}

/// The legacy `vhea` table (16-bit metric count).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VheaLegacy {
    pub version_raw: i32,
    pub ascent: i16,
    pub descent: i16,
    pub line_gap: i16,
    pub advance_height_max: u16,
    pub min_top_side_bearing: i16,
    pub min_bottom_side_bearing: i16,
    pub y_max_extent: i16,
    pub caret_slope_rise: i16,
    pub caret_slope_run: i16,
    pub caret_offset: i16,
    pub reserved: [i16; 4],
    pub metric_data_format: i16,
    pub number_of_long_ver_metrics: u16,
}

impl VheaLegacy {
    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.is_empty() {
            return Ok(Self::default());
        }
        let mut c = Cursor::new(data, 0);
        let version_raw = c.i32()?;
        let (ascent, descent, line_gap) = (c.i16()?, c.i16()?, c.i16()?);
        let advance_height_max = c.u16()?;
        let (min_top_side_bearing, min_bottom_side_bearing, y_max_extent) =
            (c.i16()?, c.i16()?, c.i16()?);
        let (caret_slope_rise, caret_slope_run, caret_offset) = (c.i16()?, c.i16()?, c.i16()?);
        let mut reserved = [0i16; 4];
        for x in &mut reserved {
            *x = c.i16()?;
        }
        let metric_data_format = c.i16()?;
        let number_of_long_ver_metrics = c.u16()?;
        Ok(Self {
            version_raw,
            ascent,
            descent,
            line_gap,
            advance_height_max,
            min_top_side_bearing,
            min_bottom_side_bearing,
            y_max_extent,
            caret_slope_rise,
            caret_slope_run,
            caret_offset,
            reserved,
            metric_data_format,
            number_of_long_ver_metrics,
        })
    }
}

impl VheaExtended {
    /// Parses a `VHEA` table from raw bytes.
    pub fn parse_bytes(data: &[u8]) -> Result<Self, Error> {
        Self::parse(data)
    }

    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.is_empty() {
            return Ok(Self::default());
        }
        let mut c = Cursor::new(data, 0);
        let version_raw = c.i32()?;
        let (ascent, descent, line_gap) = (c.i16()?, c.i16()?, c.i16()?);
        let advance_height_max = c.i16()?;
        let (min_top_side_bearing, min_bottom_side_bearing, y_max_extent) =
            (c.i16()?, c.i16()?, c.i16()?);
        let (caret_slope_rise, caret_slope_run, caret_offset) = (c.i16()?, c.i16()?, c.i16()?);
        let mut reserved = [0i16; 4];
        for x in &mut reserved {
            *x = c.i16()?;
        }
        let metric_data_format = c.i16()?;
        let number_of_long_ver_metrics = c.u32()?;
        Ok(Self {
            version_raw,
            ascent,
            descent,
            line_gap,
            advance_height_max,
            min_top_side_bearing,
            min_bottom_side_bearing,
            y_max_extent,
            caret_slope_rise,
            caret_slope_run,
            caret_offset,
            reserved,
            metric_data_format,
            number_of_long_ver_metrics,
        })
    }
}

/// The fields `VHEA` and `vhea` share, with a 32-bit metric count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VheaProfile {
    pub version_raw: i32,
    pub ascent: i16,
    pub descent: i16,
    pub line_gap: i16,
    pub advance_height_max: i16,
    pub min_top_side_bearing: i16,
    pub min_bottom_side_bearing: i16,
    pub y_max_extent: i16,
    pub caret_slope_rise: i16,
    pub caret_slope_run: i16,
    pub caret_offset: i16,
    pub metric_data_format: i16,
    pub number_of_long_ver_metrics: u32,
    pub extended: bool,
}

impl VheaProfile {
    pub fn from_legacy(t: &VheaLegacy) -> Self {
        Self {
            version_raw: t.version_raw,
            ascent: t.ascent,
            descent: t.descent,
            line_gap: t.line_gap,
            advance_height_max: t.advance_height_max as i16,
            min_top_side_bearing: t.min_top_side_bearing,
            min_bottom_side_bearing: t.min_bottom_side_bearing,
            y_max_extent: t.y_max_extent,
            caret_slope_rise: t.caret_slope_rise,
            caret_slope_run: t.caret_slope_run,
            caret_offset: t.caret_offset,
            metric_data_format: t.metric_data_format,
            number_of_long_ver_metrics: u32::from(t.number_of_long_ver_metrics),
            extended: false,
        }
    }

    pub fn from_extended(t: &VheaExtended) -> Self {
        Self {
            version_raw: t.version_raw,
            ascent: t.ascent,
            descent: t.descent,
            line_gap: t.line_gap,
            advance_height_max: t.advance_height_max,
            min_top_side_bearing: t.min_top_side_bearing,
            min_bottom_side_bearing: t.min_bottom_side_bearing,
            y_max_extent: t.y_max_extent,
            caret_slope_rise: t.caret_slope_rise,
            caret_slope_run: t.caret_slope_run,
            caret_offset: t.caret_offset,
            metric_data_format: t.metric_data_format,
            number_of_long_ver_metrics: t.number_of_long_ver_metrics,
            extended: true,
        }
    }
}

// ---- HMTX / VMTX ---------------------------------------------------------

/// Horizontal metrics from `hmtx` or the extended `HMTX` table, with a 32-bit
/// long-metric count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HmtxProfile {
    pub number_of_h_metrics: u32,
    pub num_glyphs: u32,
    pub h_metrics: Vec<LongHorMetric>,
    pub left_side_bearings: Vec<i16>,
    /// True when parsed from the uppercase `HMTX` table.
    pub extended: bool,
}

impl HmtxProfile {
    /// Parses `hmtx`/`HMTX` bytes with the metric counts its header carries.
    pub fn parse(
        data: &[u8],
        number_of_h_metrics: u32,
        num_glyphs: u32,
        extended: bool,
    ) -> Result<Self, Error> {
        let arg = |message: String| Error::new(ErrorClass::Argument, message);
        if number_of_h_metrics < 1 {
            return Err(arg(format!(
                "numberOfHMetrics must be >= 1, got: {number_of_h_metrics}"
            )));
        }
        if num_glyphs < 1 {
            return Err(arg(format!("numGlyphs must be >= 1, got: {num_glyphs}")));
        }
        if number_of_h_metrics > num_glyphs {
            return Err(arg(format!(
                "numberOfHMetrics ({number_of_h_metrics}) cannot exceed numGlyphs ({num_glyphs})"
            )));
        }
        let corrupted = |message: String| Error::new(ErrorClass::CorruptedTable, message);
        let n = number_of_h_metrics as usize;
        let mut h_metrics = Vec::with_capacity(n);
        for i in 0..n {
            let off = i * 4;
            let Some(metric) = data.get(off..off + 4) else {
                return Err(corrupted(format!(
                    "Insufficient data for hMetric at index {i}"
                )));
            };
            h_metrics.push(LongHorMetric {
                advance_width: u16::from_be_bytes([metric[0], metric[1]]),
                lsb: i16::from_be_bytes([metric[2], metric[3]]),
            });
        }
        let lsb_count = (num_glyphs - number_of_h_metrics) as usize;
        let mut left_side_bearings = Vec::with_capacity(lsb_count);
        for j in 0..lsb_count {
            let off = n * 4 + j * 2;
            let Some(lsb) = data.get(off..off + 2) else {
                return Err(corrupted(format!("Insufficient data for LSB at index {j}")));
            };
            left_side_bearings.push(i16::from_be_bytes([lsb[0], lsb[1]]));
        }
        Ok(Self {
            number_of_h_metrics,
            num_glyphs,
            h_metrics,
            left_side_bearings,
            extended,
        })
    }

    pub fn metric_for(&self, glyph_id: u32) -> Option<LongHorMetric> {
        if glyph_id >= self.num_glyphs {
            return None;
        }
        let gid = glyph_id as usize;
        if let Some(metric) = self.h_metrics.get(gid) {
            return Some(*metric);
        }
        let advance_width = self.h_metrics.last()?.advance_width;
        let lsb = *self.left_side_bearings.get(gid - self.h_metrics.len())?;
        Some(LongHorMetric { advance_width, lsb })
    }

    pub fn advance_width(&self, glyph_id: u32) -> Option<u16> {
        self.metric_for(glyph_id).map(|m| m.advance_width)
    }
}

/// One vertical metric record (`LongVerMetric`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LongVerMetric {
    pub advance_height: u16,
    pub tsb: i16,
}

/// Vertical metrics from `vmtx` or `VMTX`, with a 32-bit long-metric count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VmtxProfile {
    pub number_of_long_ver_metrics: u32,
    pub num_glyphs: u32,
    pub v_metrics: Vec<LongVerMetric>,
    pub top_side_bearings: Vec<i16>,
    pub extended: bool,
}

impl VmtxProfile {
    pub fn parse(
        data: &[u8],
        number_of_long_ver_metrics: u32,
        num_glyphs: u32,
        extended: bool,
    ) -> Result<Self, Error> {
        let arg = |message: String| Error::new(ErrorClass::Argument, message);
        if number_of_long_ver_metrics < 1 {
            return Err(arg(format!(
                "numberOfLongVerMetrics must be >= 1, got: {number_of_long_ver_metrics}"
            )));
        }
        if num_glyphs < 1 {
            return Err(arg(format!("numGlyphs must be >= 1, got: {num_glyphs}")));
        }
        if number_of_long_ver_metrics > num_glyphs {
            return Err(arg(format!(
                "numberOfLongVerMetrics ({number_of_long_ver_metrics}) cannot exceed numGlyphs ({num_glyphs})"
            )));
        }
        let corrupted = |message: String| Error::new(ErrorClass::CorruptedTable, message);
        let n = number_of_long_ver_metrics as usize;
        let mut v_metrics = Vec::with_capacity(n);
        for i in 0..n {
            let off = i * 4;
            let Some(m) = data.get(off..off + 4) else {
                return Err(corrupted(format!(
                    "Insufficient data for vMetric at index {i}"
                )));
            };
            v_metrics.push(LongVerMetric {
                advance_height: u16::from_be_bytes([m[0], m[1]]),
                tsb: i16::from_be_bytes([m[2], m[3]]),
            });
        }
        let tsb_count = (num_glyphs - number_of_long_ver_metrics) as usize;
        let mut top_side_bearings = Vec::with_capacity(tsb_count);
        for j in 0..tsb_count {
            let off = n * 4 + j * 2;
            let Some(tsb) = data.get(off..off + 2) else {
                return Err(corrupted(format!("Insufficient data for TSB at index {j}")));
            };
            top_side_bearings.push(i16::from_be_bytes([tsb[0], tsb[1]]));
        }
        Ok(Self {
            number_of_long_ver_metrics,
            num_glyphs,
            v_metrics,
            top_side_bearings,
            extended,
        })
    }

    pub fn metric_for(&self, glyph_id: u32) -> Option<LongVerMetric> {
        if glyph_id >= self.num_glyphs {
            return None;
        }
        let gid = glyph_id as usize;
        if let Some(m) = self.v_metrics.get(gid) {
            return Some(*m);
        }
        let advance_height = self.v_metrics.last()?.advance_height;
        let tsb = *self.top_side_bearings.get(gid - self.v_metrics.len())?;
        Some(LongVerMetric {
            advance_height,
            tsb,
        })
    }
}

// ---- GVAR ----------------------------------------------------------------

/// The uppercase `GVAR` header (ISO/IEC 14496-22:2026, 7.3.9): `gvar` with a
/// 24-bit `glyphCount` and `Offset24` per-glyph data offsets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GvarExtended {
    pub version: (u16, u16),
    pub axis_count: u16,
    pub shared_tuple_count: u16,
    pub shared_tuples_offset: u32,
    pub glyph_count: u32,
    pub flags: u16,
    pub glyph_variation_data_array_offset: u32,
}

impl GvarExtended {
    /// Parses a `GVAR` table from raw bytes.
    pub fn parse_bytes(data: &[u8]) -> Result<Self, Error> {
        Self::parse(data)
    }

    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.is_empty() {
            return Ok(Self::default());
        }
        let mut c = Cursor::new(data, 0);
        let version = (c.u16()?, c.u16()?);
        let axis_count = c.u16()?;
        let shared_tuple_count = c.u16()?;
        let shared_tuples_offset = c.u32()?;
        let glyph_count = u24(&mut c)?;
        let flags = c.u16()?;
        let glyph_variation_data_array_offset = c.u32()?;
        Ok(Self {
            version,
            axis_count,
            shared_tuple_count,
            shared_tuples_offset,
            glyph_count,
            flags,
            glyph_variation_data_array_offset,
        })
    }

    /// Length of a per-glyph offset entry: 4 bytes with `LONG_OFFSETS` set
    /// (flag bit 0), else 2 bytes in units of 2.
    pub fn offset_entry_size(&self) -> usize {
        if self.flags & 1 != 0 { 4 } else { 2 }
    }

    /// Byte offset of the glyph variation data offsets array.
    pub fn offsets_offset(&self) -> usize {
        21
    }

    /// The glyph variation data offset for `index` (`0..=glyph_count`), or
    /// `None` when the table runs short.
    pub fn glyph_data_offset(&self, data: &[u8], index: usize) -> Option<usize> {
        if index > self.glyph_count as usize {
            return None;
        }
        let at = self.offsets_offset() + index * self.offset_entry_size();
        if self.offset_entry_size() == 4 {
            let b = data.get(at..at + 4)?;
            Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
        } else {
            let b = data.get(at..at + 2)?;
            Some(usize::from(u16::from_be_bytes([b[0], b[1]])) * 2)
        }
    }

    /// Checks the offsets array is present and monotonic; returns the number
    /// of glyph entries that carry variation data.
    pub fn validate(&self, data: &[u8]) -> Result<usize, Error> {
        let corrupt = |m: String| Error::new(ErrorClass::CorruptedTable, m);
        let mut prev = 0usize;
        let mut with_data = 0usize;
        for i in 0..=self.glyph_count as usize {
            let off = self
                .glyph_data_offset(data, i)
                .ok_or_else(|| corrupt(format!("GVAR offsets array is truncated at index {i}")))?;
            if i > 0 && off < prev {
                return Err(corrupt(format!(
                    "GVAR glyph variation data offsets are not monotonic at index {i}"
                )));
            }
            if i > 0 && off > prev {
                with_data += 1;
            }
            prev = off;
        }
        let end = (self.glyph_variation_data_array_offset as usize)
            .checked_add(prev)
            .ok_or_else(|| corrupt("GVAR data offset overflows".to_string()))?;
        if end > data.len() {
            return Err(corrupt(format!(
                "GVAR glyph variation data array ends at {end} past the table ({} bytes)",
                data.len()
            )));
        }
        Ok(with_data)
    }
}

/// The per-glyph variation data header of `GVAR` (offset size 24-bit).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GvarGlyphHeaderExtended {
    pub tuple_variation_count: u16,
    pub serialized_data_offset: u32,
}

impl GvarGlyphHeaderExtended {
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.len() < 5 {
            return Err(Error::new(ErrorClass::Eof, "End of file reached"));
        }
        let tuple_variation_count = u16::from_be_bytes([data[0], data[1]]);
        let serialized_data_offset =
            (u32::from(data[2]) << 16) | (u32::from(data[3]) << 8) | u32::from(data[4]);
        Ok(Self {
            tuple_variation_count,
            serialized_data_offset,
        })
    }

    pub fn tuple_count(&self) -> usize {
        usize::from(self.tuple_variation_count & 0x0FFF)
    }

    pub fn has_shared_points(&self) -> bool {
        self.tuple_variation_count & 0x8000 != 0
    }
}

// ---- LOCA / GLYF ---------------------------------------------------------

/// Parses `loca` for a 32-bit glyph count (extended tables) into the byte
/// offsets of every glyph; `glyphs` are then sliced against `glyf`. A glyph
/// whose range starts past `glyf` is empty and one running past it is cut
/// short.
pub(crate) fn glyf_ranges<'a>(
    glyf: &'a [u8],
    loca: &[u8],
    index_to_loc_format: i16,
    num_glyphs: u32,
) -> Result<Vec<&'a [u8]>, Error> {
    let corrupted = |msg: String| Error::new(ErrorClass::CorruptedTable, msg);
    if index_to_loc_format != 0 && index_to_loc_format != 1 {
        return Err(Error::new(
            ErrorClass::Argument,
            format!("indexToLocFormat must be 0 (short) or 1 (long), got: {index_to_loc_format}"),
        ));
    }
    if num_glyphs < 1 {
        return Err(Error::new(
            ErrorClass::Argument,
            format!("numGlyphs must be >= 1, got: {num_glyphs}"),
        ));
    }
    let count = num_glyphs as usize + 1;
    let (width, kind, scale) = if index_to_loc_format == 0 {
        (2, "short", 2u64)
    } else {
        (4, "long", 1u64)
    };
    let mut offsets = Vec::with_capacity(count);
    for i in 0..count {
        let b = loca.get(i * width..(i + 1) * width).ok_or_else(|| {
            corrupted(format!("Insufficient data for {kind} offset at index {i}"))
        })?;
        let v = if width == 2 {
            u64::from(u16::from_be_bytes([b[0], b[1]]))
        } else {
            u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        };
        offsets.push(v * scale);
    }
    for (i, w) in offsets.windows(2).enumerate() {
        if w[1] < w[0] {
            return Err(corrupted(format!(
                "Offsets are not monotonically increasing: offset[{i}]={}, offset[{}]={}",
                w[0],
                i + 1,
                w[1]
            )));
        }
    }
    Ok(offsets
        .windows(2)
        .map(|w| {
            let start = usize::try_from(w[0]).unwrap_or(usize::MAX);
            let len = usize::try_from(w[1] - w[0]).unwrap_or(usize::MAX);
            match glyf.get(start..) {
                Some(rest) => &rest[..len.min(rest.len())],
                None => &[][..],
            }
        })
        .collect())
}

/// The number of glyphs `loca` holds for a 4-byte-per-offset long table, as
/// the extended tables define it (length / entry size, minus the final
/// offset). Used only as a fallback when `MAXP` is absent.
pub fn loca_glyph_count(loca: &[u8], index_to_loc_format: i16) -> Option<u32> {
    let width = if index_to_loc_format == 0 { 2 } else { 4 };
    let entries = loca.len() / width;
    entries.checked_sub(1).map(|n| n as u32)
}

// ---- DMAP ----------------------------------------------------------------

/// A 24-bit UVS glyph mapping record from a format-15 `DMAP` subtable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UvsMapping24 {
    pub unicode_value: u32,
    pub glyph_id: u32,
}

/// One `DMAP` format-15 variation-selector record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UvsSelectorRecord {
    pub selector: u32,
    /// Codepoints in the default UVS ranges: the selector is ignored and the
    /// ordinary mapping of the codepoint is used.
    pub default_ranges: Vec<(u32, u8)>,
    /// Explicit (codepoint, glyph) mappings.
    pub mappings: Vec<UvsMapping24>,
}

/// The `DMAP` table (ISO/IEC 14496-22:2026, 5.6.15). Its layout is the `cmap`
/// layout; the 5th edition adds format 15 (UVS mappings with 24-bit glyph ids).
/// Ordinary character mapping uses the same subtable shapes as `cmap` and is
/// decoded by [`super::super::Cmap`]; this type holds format-15 support and the
/// DMAP-before-cmap lookup rule.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DmapFormat15 {
    pub records: Vec<UvsSelectorRecord>,
}

impl DmapFormat15 {
    fn parse(d: &[u8]) -> Option<Self> {
        if d.len() < 10 {
            return None;
        }
        let format = u16::from_be_bytes([d[0], d[1]]);
        if format != 15 {
            return None;
        }
        // Header: format u16, length u32, numVarSelectorRecords u32.
        let length = u32::from_be_bytes([d[2], d[3], d[4], d[5]]) as usize;
        if length > d.len() || length < 10 {
            return None;
        }
        let n = u32::from_be_bytes([d[6], d[7], d[8], d[9]]) as usize;
        let mut records = Vec::new();
        for i in 0..n {
            let at = 10 + i * 11;
            if at + 11 > length {
                break;
            }
            let selector =
                (u32::from(d[at]) << 16) | (u32::from(d[at + 1]) << 8) | u32::from(d[at + 2]);
            let default_off = u32::from_be_bytes([d[at + 3], d[at + 4], d[at + 5], d[at + 6]]);
            let non_default_off = u32::from_be_bytes([d[at + 7], d[at + 8], d[at + 9], d[at + 10]]);
            let mut default_ranges = Vec::new();
            if default_off != 0 {
                let o = default_off as usize;
                if o + 4 <= length {
                    let count = u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
                    for j in 0..count {
                        let r = o + 4 + j * 4;
                        if r + 4 > length {
                            break;
                        }
                        let start = (u32::from(d[r]) << 16)
                            | (u32::from(d[r + 1]) << 8)
                            | u32::from(d[r + 2]);
                        default_ranges.push((start, d[r + 3]));
                    }
                }
            }
            let mut mappings = Vec::new();
            if non_default_off != 0 {
                let o = non_default_off as usize;
                if o + 4 <= length {
                    let count = u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
                    for j in 0..count {
                        let r = o + 4 + j * 6;
                        if r + 6 > length {
                            break;
                        }
                        let unicode_value = (u32::from(d[r]) << 16)
                            | (u32::from(d[r + 1]) << 8)
                            | u32::from(d[r + 2]);
                        let glyph_id = (u32::from(d[r + 3]) << 16)
                            | (u32::from(d[r + 4]) << 8)
                            | u32::from(d[r + 5]);
                        mappings.push(UvsMapping24 {
                            unicode_value,
                            glyph_id,
                        });
                    }
                }
            }
            records.push(UvsSelectorRecord {
                selector,
                default_ranges,
                mappings,
            });
        }
        Some(Self { records })
    }
}

/// Extracts every format-15 UVS subtable from `DMAP` bytes (encoding records
/// whose subtable starts with format 15).
pub fn dmap_format15_subtables(data: &[u8]) -> Vec<DmapFormat15> {
    if data.len() < 4 {
        return Vec::new();
    }
    let num_tables = u16::from_be_bytes([data[2], data[3]]) as usize;
    let mut out = Vec::new();
    for i in 0..num_tables {
        let off = 4 + i * 8;
        let Some(rec) = data.get(off..off + 8) else {
            break;
        };
        let sub_off = u32::from_be_bytes([rec[4], rec[5], rec[6], rec[7]]) as usize;
        if let Some(sub) = data.get(sub_off..) {
            if let Some(f) = DmapFormat15::parse(sub) {
                out.push(f);
            }
        }
    }
    out
}

impl DmapFormat15 {
    /// Maps `(codepoint, selector)` following the DMAP rule: a default-range
    /// match succeeds with the ordinary character mapping (DMAP before cmap);
    /// otherwise the explicit mapping applies.
    pub fn map_variant(&self, codepoint: u32, selector: u32) -> Option<UvsLookup> {
        let rec = self.records.iter().find(|r| r.selector == selector)?;
        for &(start, extra) in &rec.default_ranges {
            let end = start.saturating_add(u32::from(extra));
            if (start..=end).contains(&codepoint) {
                return Some(UvsLookup::Default);
            }
        }
        rec.mappings
            .iter()
            .find(|m| m.unicode_value == codepoint)
            .map(|m| UvsLookup::Glyph(m.glyph_id))
    }
}

/// What a format-15 UVS lookup found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UvsLookup {
    /// A default UVS range match: use the ordinary mapping of the codepoint.
    Default,
    /// An explicit 24-bit glyph id.
    Glyph(u32),
}
