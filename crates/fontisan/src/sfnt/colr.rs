//! `COLR`, mirroring the Ruby `Fontisan::Tables::Colr` parser (versions 0 and 1):
//!
//! * the header is read with `StringIO#read(n).unpack1`: a read past the end
//!   is `nil`, and calling `unpack1`/`zero?`/`negative?` on `nil` is Ruby's
//!   `NoMethodError`; every failure inside `parse!` is re-raised as
//!   `CorruptedTableError "Failed to parse COLR table: <message>"`;
//! * base glyph records and layer records are read at their header offsets
//!   with BinData's fixed-record rule: `nil` or empty data is an all-zero
//!   record, a partial field is `EOFError`/`IOError`;
//! * version 0 is preserved unchanged; version 1 adds the header offsets,
//!   `BaseGlyphList`, `LayerList`, `ClipList` (format 1, ClipBox formats 1/2),
//!   the variation-store offsets, and the paint graph (`paint_for_glyph` /
//!   `paint_for_layer` resolve Paint formats 1-32 with their ColorLine,
//!   Affine2x3 and child paint tables).
//!
//! Fixed-point fields stay raw integers, following the crate's `fvar`/`avar`
//! convention: F2DOT14 fields end in `_raw` (`f2dot14_to_f64` decodes them) and
//! Fixed 16.16 fields end in `_raw` (`fixed_to_f64` decodes them).
//!
//! Paint graphs are resolved lazily so hostile tables fail without hanging or
//! overflowing the stack: cycles, a nesting depth over `MAX_PAINT_DEPTH`, and a
//! total node (paint + color stop) count over `MAX_PAINT_NODES` all return
//! `CorruptedTable` errors with the same table prefix.
use super::cursor::Cursor;
use super::error::{Error, ErrorClass};
use super::font::Font;
use std::collections::HashSet;

/// `LayerRecord::FOREGROUND_COLOR` (the palette index meaning "use text color").
pub const FOREGROUND_COLOR: u16 = 0xFFFF;

/// `varIndexBase` value meaning the variable fields of a paint or record carry
/// no variation data (COLR v1).
pub const NO_VARIATION_INDEX: u32 = 0xFFFF_FFFF;

/// Maximum paint nesting depth accepted by [`Colr::paint_for_glyph`] and
/// [`Colr::paint_for_layer`].
const MAX_PAINT_DEPTH: usize = 64;
/// Maximum number of paint nodes (plus color stops) parsed for one paint graph.
const MAX_PAINT_NODES: usize = 65_536;

/// Decode an F2DOT14 raw value (signed 14-bit fraction).
pub fn f2dot14_to_f64(raw: i16) -> f64 {
    f64::from(raw) / 16_384.0
}

/// Decode a Fixed 16.16 raw value.
pub fn fixed_to_f64(raw: i32) -> f64 {
    f64::from(raw) / 65_536.0
}

/// One COLR base glyph record (6 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColrBaseGlyphRecord {
    pub glyph_id: u16,
    pub first_layer_index: u16,
    pub num_layers: u16,
}

impl ColrBaseGlyphRecord {
    pub fn has_layers(&self) -> bool {
        self.num_layers > 0
    }

    fn parse(data: Option<&[u8]>) -> Result<Self, Error> {
        let Some(data) = data.filter(|d| !d.is_empty()) else {
            return Ok(Self::default());
        };
        let mut c = Cursor::new(data, 0);
        Ok(Self {
            glyph_id: c.u16()?,
            first_layer_index: c.u16()?,
            num_layers: c.u16()?,
        })
    }
}

/// One COLR layer record (4 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColrLayerRecord {
    pub glyph_id: u16,
    pub palette_index: u16,
}

impl ColrLayerRecord {
    pub const FOREGROUND_COLOR: u16 = FOREGROUND_COLOR;

    pub fn uses_foreground_color(&self) -> bool {
        self.palette_index == FOREGROUND_COLOR
    }

    pub fn uses_palette_color(&self) -> bool {
        !self.uses_foreground_color()
    }

    fn parse(data: Option<&[u8]>) -> Result<Self, Error> {
        let Some(data) = data.filter(|d| !d.is_empty()) else {
            return Ok(Self::default());
        };
        let mut c = Cursor::new(data, 0);
        Ok(Self {
            glyph_id: c.u16()?,
            palette_index: c.u16()?,
        })
    }
}

/// One COLR v1 `BaseGlyphPaintRecord`: glyph ID and the paint offset relative
/// to the start of the `BaseGlyphList` table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColrBaseGlyphPaintRecord {
    pub glyph_id: u16,
    pub paint_offset: u32,
}

/// A COLR v1 `ClipBox` (format 1: FWord bounds; format 2: bounds plus a
/// variation index base).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipBox {
    Format1 {
        x_min: i16,
        y_min: i16,
        x_max: i16,
        y_max: i16,
    },
    Format2 {
        x_min: i16,
        y_min: i16,
        x_max: i16,
        y_max: i16,
        var_index_base: u32,
    },
}

impl Default for ClipBox {
    fn default() -> Self {
        Self::Format1 {
            x_min: 0,
            y_min: 0,
            x_max: 0,
            y_max: 0,
        }
    }
}

impl ClipBox {
    /// The ClipBox format number (1 or 2).
    pub fn format(&self) -> u8 {
        match self {
            Self::Format1 { .. } => 1,
            Self::Format2 { .. } => 2,
        }
    }

    /// `(xMin, yMin, xMax, yMax)` in font units.
    pub fn bounds(&self) -> (i16, i16, i16, i16) {
        match self {
            Self::Format1 {
                x_min,
                y_min,
                x_max,
                y_max,
            }
            | Self::Format2 {
                x_min,
                y_min,
                x_max,
                y_max,
                ..
            } => (*x_min, *y_min, *x_max, *y_max),
        }
    }

    /// The variation index base of a format 2 ClipBox.
    pub fn var_index_base(&self) -> Option<u32> {
        match self {
            Self::Format1 { .. } => None,
            Self::Format2 { var_index_base, .. } => Some(*var_index_base),
        }
    }
}

/// One COLR v1 `ClipRecord`: a glyph ID range and its optional ClipBox.
/// `clip_box_offset` is relative to the start of the `ClipList` table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClipRecord {
    pub start_glyph_id: u16,
    pub end_glyph_id: u16,
    pub clip_box_offset: u32,
    pub clip_box: Option<ClipBox>,
}

/// The COLR v1 `ClipList` (format 1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipList {
    pub format: u8,
    pub clips: Vec<ClipRecord>,
}

/// COLR v1 `DeltaSetIndexMap` (formats 0 and 1): maps a variable-item index
/// to a delta-set `(outer, inner)` pair in the table's `ItemVariationStore`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeltaSetIndexMap {
    /// Map format: 0 (16-bit `mapCount`) or 1 (32-bit `mapCount`).
    pub format: u8,
    /// The packed `entryFormat` byte: low nibble + 1 bits of inner index,
    /// bits 4-5 + 1 bytes per entry.
    pub entry_format: u8,
    /// Number of logical mapping entries.
    pub map_count: u32,
    entry_size: usize,
    inner_bits: u32,
    /// The packed `mapData` entries (`map_count * entry_size` bytes).
    data: Vec<u8>,
}

impl DeltaSetIndexMap {
    /// Parse the map at `offset` (from the start of the COLR table).
    pub fn parse(data: &[u8], offset: u32) -> Result<Self, Error> {
        let start = offset_to_usize(offset, "DeltaSetIndexMap")?;
        if start >= data.len() {
            return Err(failed(format!(
                "DeltaSetIndexMap offset {offset} is out of bounds"
            )));
        }
        let format = u8_at(data, start, "DeltaSetIndexMap")?;
        let entry_format = u8_at(data, start.saturating_add(1), "DeltaSetIndexMap")?;
        let (map_count, payload) = match format {
            0 => (
                u32::from(u16_at(data, start.saturating_add(2), "DeltaSetIndexMap")?),
                start.saturating_add(4),
            ),
            1 => (
                u32_at(data, start.saturating_add(2), "DeltaSetIndexMap")?,
                start.saturating_add(6),
            ),
            other => {
                return Err(failed(format!(
                    "Unsupported DeltaSetIndexMap format: {other} (only formats 0 and 1 supported)"
                )));
            }
        };
        let inner_bits = u32::from(entry_format & 0x0F) + 1;
        let entry_size = usize::from((entry_format & 0x30) >> 4) + 1;
        let count = usize::try_from(map_count).map_err(|_| truncated("DeltaSetIndexMap"))?;
        let bytes = count
            .checked_mul(entry_size)
            .ok_or_else(|| truncated("DeltaSetIndexMap"))?;
        let map = read_bytes(data, payload, bytes, "DeltaSetIndexMap")?.to_vec();
        Ok(Self {
            format,
            entry_format,
            map_count,
            entry_size,
            inner_bits,
            data: map,
        })
    }

    /// Map variable-item `index` to `(outer, inner)`; an index at or past
    /// `mapCount` uses the last map entry, and an empty map has no entry.
    pub fn map(&self, index: u32) -> Option<(u32, u32)> {
        if self.map_count == 0 {
            return None;
        }
        let i = usize::try_from(index.min(self.map_count - 1)).ok()?;
        let at = i.checked_mul(self.entry_size)?;
        let bytes = self.data.get(at..at + self.entry_size)?;
        let entry = bytes.iter().fold(0u32, |acc, &b| (acc << 8) | u32::from(b));
        let inner_mask = (1u32 << self.inner_bits) - 1;
        Some((entry >> self.inner_bits, entry & inner_mask))
    }
}

/// What kind of COLR structure or reference problem a [`ColrIssue`] reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColrIssueKind {
    /// A glyph ID at or past `maxp.numGlyphs`.
    GlyphId,
    /// A palette index at or past `CPAL.numPaletteEntries` (`0xFFFF` is the
    /// text foreground colour and is always valid).
    PaletteIndex,
    /// A `varIndexBase` sequence that overflows `u32`.
    VarIndex,
    /// A paint graph or LayerList entry that fails to resolve.
    Paint,
    /// A malformed, unsorted or overlapping ClipList record.
    Clip,
    /// Records not in increasing glyph ID order.
    Order,
}

impl ColrIssueKind {
    /// The validation location (`strict_spec` category location) for this kind.
    pub fn location(self) -> &'static str {
        match self {
            Self::GlyphId => "colr.glyph_id",
            Self::PaletteIndex => "colr.palette_index",
            Self::VarIndex => "colr.var_index",
            Self::Paint => "colr.paint",
            Self::Clip => "colr.clip",
            Self::Order => "colr.order",
        }
    }
}

/// One COLR structure or reference problem found by
/// [`Colr::validate_references`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColrIssue {
    pub kind: ColrIssueKind,
    pub message: String,
}

/// ColorLine `extend` enumeration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Extend {
    #[default]
    Pad,
    Repeat,
    Reflect,
    Unknown(u8),
}

impl Extend {
    pub fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Pad,
            1 => Self::Repeat,
            2 => Self::Reflect,
            other => Self::Unknown(other),
        }
    }

    pub fn raw(self) -> u8 {
        match self {
            Self::Pad => 0,
            Self::Repeat => 1,
            Self::Reflect => 2,
            Self::Unknown(raw) => raw,
        }
    }
}

/// One `ColorStop` (6 bytes):
/// `stopOffset` F2DOT14, `paletteIndex` uint16, `alpha` F2DOT14.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorStop {
    pub stop_offset_raw: i16,
    pub palette_index: u16,
    pub alpha_raw: i16,
}

/// One `VarColorStop` (10 bytes): a `ColorStop` plus `varIndexBase`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VarColorStop {
    pub stop_offset_raw: i16,
    pub palette_index: u16,
    pub alpha_raw: i16,
    pub var_index_base: u32,
}

/// A `ColorLine` with plain `ColorStop` records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ColorLine {
    pub extend: Extend,
    pub color_stops: Vec<ColorStop>,
}

/// A `VarColorLine` with `VarColorStop` records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VarColorLine {
    pub extend: Extend,
    pub color_stops: Vec<VarColorStop>,
}

/// `Affine2x3`: six Fixed 16.16 values (raw integers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Affine2x3 {
    pub xx_raw: i32,
    pub yx_raw: i32,
    pub xy_raw: i32,
    pub yy_raw: i32,
    pub dx_raw: i32,
    pub dy_raw: i32,
}

/// `VarAffine2x3`: an `Affine2x3` plus `varIndexBase`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VarAffine2x3 {
    pub xx_raw: i32,
    pub yx_raw: i32,
    pub xy_raw: i32,
    pub yy_raw: i32,
    pub dx_raw: i32,
    pub dy_raw: i32,
    pub var_index_base: u32,
}

/// `PaintComposite` composite mode enumeration (0-27).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompositeMode {
    Clear,
    Src,
    Dest,
    #[default]
    SrcOver,
    DestOver,
    SrcIn,
    DestIn,
    SrcOut,
    DestOut,
    SrcAtop,
    DestAtop,
    Xor,
    Plus,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Multiply,
    HslHue,
    HslSaturation,
    HslColor,
    HslLuminosity,
    Unknown(u8),
}

impl CompositeMode {
    pub fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Clear,
            1 => Self::Src,
            2 => Self::Dest,
            3 => Self::SrcOver,
            4 => Self::DestOver,
            5 => Self::SrcIn,
            6 => Self::DestIn,
            7 => Self::SrcOut,
            8 => Self::DestOut,
            9 => Self::SrcAtop,
            10 => Self::DestAtop,
            11 => Self::Xor,
            12 => Self::Plus,
            13 => Self::Screen,
            14 => Self::Overlay,
            15 => Self::Darken,
            16 => Self::Lighten,
            17 => Self::ColorDodge,
            18 => Self::ColorBurn,
            19 => Self::HardLight,
            20 => Self::SoftLight,
            21 => Self::Difference,
            22 => Self::Exclusion,
            23 => Self::Multiply,
            24 => Self::HslHue,
            25 => Self::HslSaturation,
            26 => Self::HslColor,
            27 => Self::HslLuminosity,
            other => Self::Unknown(other),
        }
    }

    pub fn raw(self) -> u8 {
        match self {
            Self::Clear => 0,
            Self::Src => 1,
            Self::Dest => 2,
            Self::SrcOver => 3,
            Self::DestOver => 4,
            Self::SrcIn => 5,
            Self::DestIn => 6,
            Self::SrcOut => 7,
            Self::DestOut => 8,
            Self::SrcAtop => 9,
            Self::DestAtop => 10,
            Self::Xor => 11,
            Self::Plus => 12,
            Self::Screen => 13,
            Self::Overlay => 14,
            Self::Darken => 15,
            Self::Lighten => 16,
            Self::ColorDodge => 17,
            Self::ColorBurn => 18,
            Self::HardLight => 19,
            Self::SoftLight => 20,
            Self::Difference => 21,
            Self::Exclusion => 22,
            Self::Multiply => 23,
            Self::HslHue => 24,
            Self::HslSaturation => 25,
            Self::HslColor => 26,
            Self::HslLuminosity => 27,
            Self::Unknown(raw) => raw,
        }
    }
}

/// A resolved COLR v1 `Paint` node: its format number (1-32), absolute offset
/// into the COLR table, and decoded fields with resolved children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paint {
    pub format: u8,
    pub offset: usize,
    pub kind: PaintKind,
}

/// Decoded paint fields. Child paints (`PaintGlyph`, `PaintColrGlyph`,
/// transforms and `PaintComposite`) are already resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaintKind {
    /// Format 1: `num_layers` layers from `LayerList` starting at
    /// `first_layer_index`, resolved into `layers`.
    ColrLayers {
        num_layers: u8,
        first_layer_index: u32,
        layers: Vec<Paint>,
    },
    /// Format 2.
    Solid { palette_index: u16, alpha_raw: i16 },
    /// Format 3.
    VarSolid {
        palette_index: u16,
        alpha_raw: i16,
        var_index_base: u32,
    },
    /// Format 4.
    LinearGradient {
        color_line: ColorLine,
        x0: i16,
        y0: i16,
        x1: i16,
        y1: i16,
        x2: i16,
        y2: i16,
    },
    /// Format 5.
    VarLinearGradient {
        color_line: VarColorLine,
        x0: i16,
        y0: i16,
        x1: i16,
        y1: i16,
        x2: i16,
        y2: i16,
        var_index_base: u32,
    },
    /// Format 6.
    RadialGradient {
        color_line: ColorLine,
        x0: i16,
        y0: i16,
        radius0: u16,
        x1: i16,
        y1: i16,
        radius1: u16,
    },
    /// Format 7.
    VarRadialGradient {
        color_line: VarColorLine,
        x0: i16,
        y0: i16,
        radius0: u16,
        x1: i16,
        y1: i16,
        radius1: u16,
        var_index_base: u32,
    },
    /// Format 8.
    SweepGradient {
        color_line: ColorLine,
        center_x: i16,
        center_y: i16,
        start_angle_raw: i16,
        end_angle_raw: i16,
    },
    /// Format 9.
    VarSweepGradient {
        color_line: VarColorLine,
        center_x: i16,
        center_y: i16,
        start_angle_raw: i16,
        end_angle_raw: i16,
        var_index_base: u32,
    },
    /// Format 10: `PaintGlyph`.
    Glyph { glyph_id: u16, paint: Box<Paint> },
    /// Format 11: `PaintColrGlyph`; `paint` is the referenced base glyph's
    /// resolved paint.
    ColrGlyph { glyph_id: u16, paint: Box<Paint> },
    /// Format 12.
    Transform {
        paint: Box<Paint>,
        transform: Affine2x3,
    },
    /// Format 13.
    VarTransform {
        paint: Box<Paint>,
        transform: VarAffine2x3,
    },
    /// Format 14.
    Translate { paint: Box<Paint>, dx: i16, dy: i16 },
    /// Format 15.
    VarTranslate {
        paint: Box<Paint>,
        dx: i16,
        dy: i16,
        var_index_base: u32,
    },
    /// Format 16.
    Scale {
        paint: Box<Paint>,
        scale_x_raw: i16,
        scale_y_raw: i16,
    },
    /// Format 17.
    VarScale {
        paint: Box<Paint>,
        scale_x_raw: i16,
        scale_y_raw: i16,
        var_index_base: u32,
    },
    /// Format 18.
    ScaleAroundCenter {
        paint: Box<Paint>,
        scale_x_raw: i16,
        scale_y_raw: i16,
        center_x: i16,
        center_y: i16,
    },
    /// Format 19.
    VarScaleAroundCenter {
        paint: Box<Paint>,
        scale_x_raw: i16,
        scale_y_raw: i16,
        center_x: i16,
        center_y: i16,
        var_index_base: u32,
    },
    /// Format 20.
    ScaleUniform { paint: Box<Paint>, scale_raw: i16 },
    /// Format 21.
    VarScaleUniform {
        paint: Box<Paint>,
        scale_raw: i16,
        var_index_base: u32,
    },
    /// Format 22.
    ScaleUniformAroundCenter {
        paint: Box<Paint>,
        scale_raw: i16,
        center_x: i16,
        center_y: i16,
    },
    /// Format 23.
    VarScaleUniformAroundCenter {
        paint: Box<Paint>,
        scale_raw: i16,
        center_x: i16,
        center_y: i16,
        var_index_base: u32,
    },
    /// Format 24.
    Rotate { paint: Box<Paint>, angle_raw: i16 },
    /// Format 25.
    VarRotate {
        paint: Box<Paint>,
        angle_raw: i16,
        var_index_base: u32,
    },
    /// Format 26.
    RotateAroundCenter {
        paint: Box<Paint>,
        angle_raw: i16,
        center_x: i16,
        center_y: i16,
    },
    /// Format 27.
    VarRotateAroundCenter {
        paint: Box<Paint>,
        angle_raw: i16,
        center_x: i16,
        center_y: i16,
        var_index_base: u32,
    },
    /// Format 28.
    Skew {
        paint: Box<Paint>,
        x_skew_angle_raw: i16,
        y_skew_angle_raw: i16,
    },
    /// Format 29.
    VarSkew {
        paint: Box<Paint>,
        x_skew_angle_raw: i16,
        y_skew_angle_raw: i16,
        var_index_base: u32,
    },
    /// Format 30.
    SkewAroundCenter {
        paint: Box<Paint>,
        x_skew_angle_raw: i16,
        y_skew_angle_raw: i16,
        center_x: i16,
        center_y: i16,
    },
    /// Format 31.
    VarSkewAroundCenter {
        paint: Box<Paint>,
        x_skew_angle_raw: i16,
        y_skew_angle_raw: i16,
        center_x: i16,
        center_y: i16,
        var_index_base: u32,
    },
    /// Format 32.
    Composite {
        source: Box<Paint>,
        composite_mode: CompositeMode,
        backdrop: Box<Paint>,
    },
}

impl PaintKind {
    /// The `(varIndexBase, variable field count)` of a `PaintVar*` node, or
    /// `None` for the static paint formats. The count is the number of
    /// consecutive `DeltaSetIndexMap` entries the node consumes, starting at
    /// `varIndexBase` (COLR v1 base/sequence scheme).
    pub fn var_index(&self) -> Option<(u32, u32)> {
        match self {
            Self::VarSolid { var_index_base, .. } => Some((*var_index_base, 1)),
            Self::VarLinearGradient { var_index_base, .. } => Some((*var_index_base, 6)),
            Self::VarRadialGradient { var_index_base, .. } => Some((*var_index_base, 6)),
            Self::VarSweepGradient { var_index_base, .. } => Some((*var_index_base, 4)),
            Self::VarTransform { transform, .. } => Some((transform.var_index_base, 6)),
            Self::VarTranslate { var_index_base, .. } => Some((*var_index_base, 2)),
            Self::VarScale { var_index_base, .. } => Some((*var_index_base, 2)),
            Self::VarScaleAroundCenter { var_index_base, .. } => Some((*var_index_base, 4)),
            Self::VarScaleUniform { var_index_base, .. } => Some((*var_index_base, 1)),
            Self::VarScaleUniformAroundCenter { var_index_base, .. } => Some((*var_index_base, 3)),
            Self::VarRotate { var_index_base, .. } => Some((*var_index_base, 1)),
            Self::VarRotateAroundCenter { var_index_base, .. } => Some((*var_index_base, 3)),
            Self::VarSkew { var_index_base, .. } => Some((*var_index_base, 2)),
            Self::VarSkewAroundCenter { var_index_base, .. } => Some((*var_index_base, 4)),
            _ => None,
        }
    }
}

/// The parsed `COLR` table (version 0 fields, plus the version 1 extension
/// fields; v1 fields stay empty/`None` for version 0).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Colr {
    pub version: u16,
    pub num_base_glyph_records: u16,
    pub base_glyph_records_offset: u32,
    pub layer_records_offset: u32,
    pub num_layer_records: u16,
    pub base_glyph_records: Vec<ColrBaseGlyphRecord>,
    pub layer_records: Vec<ColrLayerRecord>,
    /// Header offset (from the COLR table start) of `BaseGlyphList`, or `None`
    /// when the header field is 0.
    pub base_glyph_list_offset: Option<u32>,
    /// Header offset (from the COLR table start) of `LayerList`, or `None`
    /// when the header field is 0.
    pub layer_list_offset: Option<u32>,
    /// Header offset (from the COLR table start) of `ClipList`, or `None`
    /// when the header field is 0.
    pub clip_list_offset: Option<u32>,
    /// Header offset of the `DeltaSetIndexMap`, or `None` when 0.
    pub var_index_map_offset: Option<u32>,
    /// Header offset of the `ItemVariationStore`, or `None` when 0.
    pub item_variation_store_offset: Option<u32>,
    /// `BaseGlyphList` records; `paint_offset` is relative to the start of the
    /// `BaseGlyphList` table.
    pub base_glyph_paint_records: Vec<ColrBaseGlyphPaintRecord>,
    /// `LayerList` paint offsets, relative to the start of the `LayerList`
    /// table.
    pub layer_paint_offsets: Vec<u32>,
    /// `ClipList` (format 1), when present.
    pub clip_list: Option<ClipList>,
    raw_data: Vec<u8>,
}

fn failed(message: impl std::fmt::Display) -> Error {
    Error::new(
        ErrorClass::CorruptedTable,
        format!("Failed to parse COLR table: {message}"),
    )
}

fn truncated(what: &str) -> Error {
    failed(format!("{what} is truncated"))
}

fn offset_to_usize(offset: u32, what: &str) -> Result<usize, Error> {
    usize::try_from(offset).map_err(|_| failed(format!("{what} offset {offset} is out of bounds")))
}

/// Read `len` bytes at `offset`, failing with `<what> is truncated` when they
/// do not fit in the table.
fn read_bytes<'a>(
    data: &'a [u8],
    offset: usize,
    len: usize,
    what: &str,
) -> Result<&'a [u8], Error> {
    let end = offset.checked_add(len).ok_or_else(|| truncated(what))?;
    data.get(offset..end).ok_or_else(|| truncated(what))
}

fn u8_at(data: &[u8], offset: usize, what: &str) -> Result<u8, Error> {
    Ok(read_bytes(data, offset, 1, what)?[0])
}

fn u16_at(data: &[u8], offset: usize, what: &str) -> Result<u16, Error> {
    let b = read_bytes(data, offset, 2, what)?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

fn i16_at(data: &[u8], offset: usize, what: &str) -> Result<i16, Error> {
    let b = read_bytes(data, offset, 2, what)?;
    Ok(i16::from_be_bytes([b[0], b[1]]))
}

fn u24_at(data: &[u8], offset: usize, what: &str) -> Result<u32, Error> {
    let b = read_bytes(data, offset, 3, what)?;
    Ok((u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]))
}

fn u32_at(data: &[u8], offset: usize, what: &str) -> Result<u32, Error> {
    let b = read_bytes(data, offset, 4, what)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn i32_at(data: &[u8], offset: usize, what: &str) -> Result<i32, Error> {
    let b = read_bytes(data, offset, 4, what)?;
    Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Resolve a non-zero relative offset against its parent table start.
fn relative_offset(base: usize, rel: u32, what: &str) -> Result<usize, Error> {
    if rel == 0 {
        return Err(failed(format!("{what} offset is zero")));
    }
    let rel = offset_to_usize(rel, what)?;
    base.checked_add(rel)
        .ok_or_else(|| failed(format!("{what} offset is out of bounds")))
}

/// Resolve a `BaseGlyphPaintRecord.paint_offset` (relative to the
/// `BaseGlyphList` table start).
fn base_glyph_paint_absolute(
    base_glyph_list_offset: u32,
    record: &ColrBaseGlyphPaintRecord,
) -> Result<usize, Error> {
    let base = offset_to_usize(base_glyph_list_offset, "BaseGlyphList")?;
    if record.paint_offset == 0 {
        return Err(failed(format!(
            "BaseGlyph paint offset for glyph {} is zero",
            record.glyph_id
        )));
    }
    let rel = offset_to_usize(record.paint_offset, "BaseGlyph paint")?;
    base.checked_add(rel)
        .ok_or_else(|| failed("BaseGlyph paint offset is out of bounds"))
}

/// Resolve a `LayerList` paint offset (relative to the `LayerList` table
/// start).
fn layer_paint_absolute(layer_list_offset: u32, rel: u32, index: u32) -> Result<usize, Error> {
    let base = offset_to_usize(layer_list_offset, "LayerList")?;
    if rel == 0 {
        return Err(failed(format!(
            "LayerList paint offset at index {index} is zero"
        )));
    }
    let rel = offset_to_usize(rel, "LayerList paint")?;
    base.checked_add(rel)
        .ok_or_else(|| failed("LayerList paint offset is out of bounds"))
}

/// Ruby `StringIO#read(n)`: `None` at or past the end, else up to `n` bytes.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read(&mut self, n: usize) -> Option<&'a [u8]> {
        if n == 0 {
            return Some(&[]);
        }
        if self.pos >= self.data.len() {
            return None;
        }
        let end = self.pos.saturating_add(n).min(self.data.len());
        let s = &self.data[self.pos..end];
        self.pos = end;
        Some(s)
    }

    /// `io.read(2).unpack1("n")`: nil read is NoMethodError on `unpack1`,
    /// a one-byte string unpacks to nil.
    fn u16(&mut self) -> Result<Option<u16>, Error> {
        match self.read(2) {
            None => Err(failed("undefined method 'unpack1' for nil")),
            Some(b) if b.len() < 2 => Ok(None),
            Some(b) => Ok(Some(u16::from_be_bytes([b[0], b[1]]))),
        }
    }

    /// `io.read(4).unpack1("N")`.
    fn u32(&mut self) -> Result<Option<u32>, Error> {
        match self.read(4) {
            None => Err(failed("undefined method 'unpack1' for nil")),
            Some(b) if b.len() < 4 => Ok(None),
            Some(b) => Ok(Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))),
        }
    }

    /// `io.seek(offset)`.
    fn seek(&mut self, offset: u32) {
        self.pos = usize::try_from(offset).unwrap_or(usize::MAX);
    }
}

impl Colr {
    /// `Colr.read(data)` / `parse!`.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut io = Reader::new(data);
        let version = io.u16()?;
        let num_base = io.u16()?;
        let base_off = io.u32()?;
        let layer_off = io.u32()?;
        let num_layer = io.u16()?;

        let version = version.ok_or_else(|| failed("undefined method 'zero?' for nil"))?;
        if version != 0 && version != 1 {
            return Err(failed(format!(
                "Unsupported COLR version: {version} (only versions 0 and 1 supported)"
            )));
        }
        let mut v1_offsets = [0u32; 5];
        if version == 1 {
            for slot in &mut v1_offsets {
                let value = io.u32()?;
                *slot =
                    value.ok_or_else(|| failed("no implicit conversion from nil to integer"))?;
            }
        }
        // `negative?` on the unsigned counts is always false in Ruby (the
        // fields read as unsigned u16); only a nil field raises here.
        let num_base = num_base.ok_or_else(|| failed("undefined method 'negative?' for nil"))?;
        let num_layer = num_layer.ok_or_else(|| failed("undefined method 'negative?' for nil"))?;
        let base_off =
            base_off.ok_or_else(|| failed("no implicit conversion from nil to integer"))?;
        let layer_off =
            layer_off.ok_or_else(|| failed("no implicit conversion from nil to integer"))?;

        let mut base_glyph_records = Vec::new();
        if num_base > 0 {
            io.seek(base_off);
            for _ in 0..num_base {
                let chunk = io.read(6);
                let record = ColrBaseGlyphRecord::parse(chunk).map_err(|e| failed(e.message))?;
                base_glyph_records.push(record);
            }
        }
        let mut layer_records = Vec::new();
        if num_layer > 0 {
            io.seek(layer_off);
            for _ in 0..num_layer {
                let chunk = io.read(4);
                let record = ColrLayerRecord::parse(chunk).map_err(|e| failed(e.message))?;
                layer_records.push(record);
            }
        }

        let mut base_glyph_list_offset = None;
        let mut layer_list_offset = None;
        let mut clip_list_offset = None;
        let mut var_index_map_offset = None;
        let mut item_variation_store_offset = None;
        let mut base_glyph_paint_records = Vec::new();
        let mut layer_paint_offsets = Vec::new();
        let mut clip_list = None;
        if version == 1 {
            let [bgl, ll, cl, vim, ivs] = v1_offsets;
            validate_v1_offset(data, vim, "varIndexMapOffset")?;
            validate_v1_offset(data, ivs, "itemVariationStoreOffset")?;
            base_glyph_list_offset = (bgl != 0).then_some(bgl);
            layer_list_offset = (ll != 0).then_some(ll);
            clip_list_offset = (cl != 0).then_some(cl);
            var_index_map_offset = (vim != 0).then_some(vim);
            item_variation_store_offset = (ivs != 0).then_some(ivs);
            if let Some(offset) = base_glyph_list_offset {
                base_glyph_paint_records = parse_base_glyph_list(data, offset)?;
            }
            if let Some(offset) = layer_list_offset {
                layer_paint_offsets = parse_layer_list(data, offset)?;
            }
            if let Some(offset) = clip_list_offset {
                clip_list = Some(parse_clip_list(data, offset)?);
            }
        }

        Ok(Self {
            version,
            num_base_glyph_records: num_base,
            base_glyph_records_offset: base_off,
            layer_records_offset: layer_off,
            num_layer_records: num_layer,
            base_glyph_records,
            layer_records,
            base_glyph_list_offset,
            layer_list_offset,
            clip_list_offset,
            var_index_map_offset,
            item_variation_store_offset,
            base_glyph_paint_records,
            layer_paint_offsets,
            clip_list,
            raw_data: data.to_vec(),
        })
    }

    /// The raw COLR table bytes this value was parsed from.
    pub fn raw_data(&self) -> &[u8] {
        &self.raw_data
    }

    /// Whether this is a COLR version 1 table.
    pub fn is_v1(&self) -> bool {
        self.version == 1
    }

    /// `find_base_glyph_record`: Ruby's binary search over the record array.
    fn find_base_glyph_record(&self, glyph_id: u16) -> Option<&ColrBaseGlyphRecord> {
        let mut left: isize = 0;
        let mut right: isize = self.base_glyph_records.len() as isize - 1;
        while left <= right {
            let mid = usize::try_from((left + right) / 2).ok()?;
            let record = &self.base_glyph_records[mid];
            match record.glyph_id.cmp(&glyph_id) {
                std::cmp::Ordering::Equal => return Some(record),
                std::cmp::Ordering::Less => left = mid as isize + 1,
                std::cmp::Ordering::Greater => right = mid as isize - 1,
            }
        }
        None
    }

    /// `layers_for_glyph(glyph_id)`: `[]` when the glyph has no base record
    /// or no layers.
    pub fn layers_for_glyph(&self, glyph_id: u16) -> Vec<ColrLayerRecord> {
        let Some(record) = self.find_base_glyph_record(glyph_id) else {
            return vec![];
        };
        if record.num_layers == 0 {
            return vec![];
        }
        let start = usize::from(record.first_layer_index);
        let end = start.saturating_add(usize::from(record.num_layers));
        self.layer_records
            .get(start..end.min(self.layer_records.len()))
            .map(<[_]>::to_vec)
            .unwrap_or_default()
    }

    /// `has_color_glyph?(glyph_id)`: a COLR v0 layer list or a COLR v1 base
    /// glyph paint record for the glyph.
    pub fn has_color_glyph(&self, glyph_id: u16) -> bool {
        if !self.layers_for_glyph(glyph_id).is_empty() {
            return true;
        }
        self.version == 1 && self.base_glyph_paint_record(glyph_id).is_some()
    }

    /// `color_glyph_ids`: the v0 base glyph IDs followed by the v1 base glyph
    /// paint record glyph IDs not already listed (Ruby's `Array#|` order).
    pub fn color_glyph_ids(&self) -> Vec<u16> {
        let mut ids: Vec<u16> = self.base_glyph_records.iter().map(|r| r.glyph_id).collect();
        if self.version == 1 {
            for record in &self.base_glyph_paint_records {
                if !ids.contains(&record.glyph_id) {
                    ids.push(record.glyph_id);
                }
            }
        }
        ids
    }

    /// `num_color_glyphs`: `numBaseGlyphRecords` for version 0, the length of
    /// [`color_glyph_ids`](Self::color_glyph_ids) for version 1.
    pub fn num_color_glyphs(&self) -> u16 {
        if self.version != 1 {
            return self.num_base_glyph_records;
        }
        self.color_glyph_ids().len() as u16
    }

    /// The parsed `DeltaSetIndexMap` at `varIndexMapOffset`, or `None` when
    /// the offset is 0 / the table is version 0.
    pub fn var_index_map(&self) -> Option<Result<DeltaSetIndexMap, Error>> {
        let offset = self.var_index_map_offset?;
        Some(DeltaSetIndexMap::parse(&self.raw_data, offset))
    }

    /// The `BaseGlyphList` records, or an empty slice for version 0.
    pub fn base_glyph_paint_records(&self) -> &[ColrBaseGlyphPaintRecord] {
        &self.base_glyph_paint_records
    }

    /// Look up a `BaseGlyphPaintRecord` by glyph ID (the first matching
    /// record, like Ruby's `Array#find`).
    pub fn base_glyph_paint_record(&self, glyph_id: u16) -> Option<&ColrBaseGlyphPaintRecord> {
        self.base_glyph_paint_records
            .iter()
            .find(|record| record.glyph_id == glyph_id)
    }

    /// The `LayerList` paint offsets (relative to the `LayerList` start).
    pub fn layer_paint_offsets(&self) -> &[u32] {
        &self.layer_paint_offsets
    }

    /// The parsed `ClipList`, when present.
    pub fn clip_list(&self) -> Option<&ClipList> {
        self.clip_list.as_ref()
    }

    /// The clip box applying to `glyph_id`, if any. `ClipList` records are
    /// sorted by `startGlyphID`; a record with a zero `clip_box_offset` has no
    /// clip box.
    pub fn clip_box_for_glyph(&self, glyph_id: u16) -> Option<&ClipBox> {
        let clips = &self.clip_list.as_ref()?.clips;
        let index = clips.partition_point(|c| c.start_glyph_id <= glyph_id);
        if index == 0 {
            return None;
        }
        let record = &clips[index - 1];
        if glyph_id <= record.end_glyph_id {
            record.clip_box.as_ref()
        } else {
            None
        }
    }

    /// Resolve the version 1 paint graph for `glyph_id`: `None` when the glyph
    /// has no `BaseGlyphPaintRecord` (including every version 0 table);
    /// `Some(Err(_))` when the referenced paint graph is malformed.
    pub fn paint_for_glyph(&self, glyph_id: u16) -> Option<Result<Paint, Error>> {
        let record = self.base_glyph_paint_record(glyph_id)?;
        Some(self.paint_for_record(record))
    }

    /// Resolve the paint graph of `LayerList` entry `index`: `None` when the
    /// index is not in the layer list; `Some(Err(_))` when it is malformed.
    pub fn paint_for_layer(&self, index: usize) -> Option<Result<Paint, Error>> {
        let rel = *self.layer_paint_offsets.get(index)?;
        let base = self.layer_list_offset?;
        let index = u32::try_from(index).ok()?;
        let resolved = layer_paint_absolute(base, rel, index);
        Some(resolved.and_then(|abs| self.parse_paint_graph(abs)))
    }

    /// Resolve the paint graph of a `BaseGlyphList` record (as listed in
    /// [`base_glyph_paint_records`](Self::base_glyph_paint_records)): the
    /// record's own `paint_offset` is used, independent of record ordering.
    pub fn paint_for_record(&self, record: &ColrBaseGlyphPaintRecord) -> Result<Paint, Error> {
        let base = self
            .base_glyph_list_offset
            .ok_or_else(|| failed("BaseGlyphList is missing"))?;
        let abs = base_glyph_paint_absolute(base, record)?;
        self.parse_paint_graph(abs)
    }

    fn parse_paint_graph(&self, abs: usize) -> Result<Paint, Error> {
        let mut ctx = PaintContext {
            data: &self.raw_data,
            base_glyph_list_offset: self.base_glyph_list_offset,
            layer_list_offset: self.layer_list_offset,
            base_glyph_paint_records: &self.base_glyph_paint_records,
            layer_paint_offsets: &self.layer_paint_offsets,
            visiting: Vec::new(),
            nodes: 0,
        };
        ctx.parse(abs, 0)
    }
}

impl Colr {
    /// Validate the COLR structure and its references against `num_glyphs`
    /// (`maxp.numGlyphs`) and `palette_entries` (`CPAL.numPaletteEntries`,
    /// `None` when the font has no readable CPAL).
    ///
    /// Reports glyph IDs at or past `num_glyphs`, palette indices at or past
    /// `palette_entries` (`0xFFFF` is the text foreground colour and valid),
    /// base glyph layer ranges past the layer records, base glyph / base
    /// glyph paint / clip records not in increasing glyph ID order, paint
    /// graphs and LayerList entries that fail to resolve, `varIndexBase`
    /// sequences that overflow `u32`, and malformed or overlapping clip
    /// ranges. Exact duplicates are reported once.
    pub fn validate_references(
        &self,
        num_glyphs: u32,
        palette_entries: Option<usize>,
    ) -> Vec<ColrIssue> {
        let mut v = Validator {
            colr: self,
            num_glyphs,
            palette_entries,
            issues: Vec::new(),
            seen: HashSet::new(),
        };
        v.run();
        v.issues
    }
}

struct Validator<'a> {
    colr: &'a Colr,
    num_glyphs: u32,
    palette_entries: Option<usize>,
    issues: Vec<ColrIssue>,
    seen: HashSet<(ColrIssueKind, String)>,
}

impl Validator<'_> {
    fn push(&mut self, kind: ColrIssueKind, message: String) {
        // A HashSet keeps duplicate suppression O(1): a malformed COLR can
        // report hundreds of thousands of issues, which made the old linear
        // scan quadratic and turned the fuzz input into a multi-second hang.
        if self.seen.insert((kind, message.clone())) {
            self.issues.push(ColrIssue { kind, message });
        }
    }

    fn glyph(&mut self, glyph_id: u16, what: &str) {
        if u32::from(glyph_id) >= self.num_glyphs {
            let n = self.num_glyphs;
            self.push(
                ColrIssueKind::GlyphId,
                format!("COLR: {what}: glyph {glyph_id} >= numGlyphs {n}"),
            );
        }
    }

    fn palette(&mut self, palette_index: u16, what: &str) {
        if palette_index == FOREGROUND_COLOR {
            return;
        }
        let Some(n) = self.palette_entries else {
            return;
        };
        if usize::from(palette_index) >= n {
            self.push(
                ColrIssueKind::PaletteIndex,
                format!("COLR: {what}: palette index {palette_index} >= numPaletteEntries {n}"),
            );
        }
    }

    fn var_index(&mut self, base: u32, count: u32, what: &str) {
        if base == NO_VARIATION_INDEX || count == 0 {
            return;
        }
        if base.checked_add(count - 1).is_none() {
            self.push(
                ColrIssueKind::VarIndex,
                format!("COLR: {what}: varIndexBase {base} + {count} overflows u32"),
            );
        }
    }

    fn run(&mut self) {
        let mut prev_gid: Option<u16> = None;
        for (i, record) in self.colr.base_glyph_records.iter().enumerate() {
            let what = format!("baseGlyphRecords[{i}]");
            self.glyph(record.glyph_id, &what);
            if prev_gid.is_some_and(|prev| record.glyph_id <= prev) {
                self.push(
                    ColrIssueKind::Order,
                    format!(
                        "COLR: {what}: glyph {} is not in increasing glyph ID order",
                        record.glyph_id
                    ),
                );
            }
            prev_gid = Some(record.glyph_id);
            let end = usize::from(record.first_layer_index) + usize::from(record.num_layers);
            if end > self.colr.layer_records.len() {
                self.push(
                    ColrIssueKind::Paint,
                    format!(
                        "COLR: {what}: layer range {}..{end} exceeds {} layer records",
                        record.first_layer_index,
                        self.colr.layer_records.len()
                    ),
                );
            }
        }
        for (i, layer) in self.colr.layer_records.iter().enumerate() {
            let what = format!("layerRecords[{i}]");
            self.glyph(layer.glyph_id, &what);
            self.palette(layer.palette_index, &what);
        }
        if self.colr.version != 1 {
            return;
        }
        let mut prev_gid: Option<u16> = None;
        for (i, record) in self.colr.base_glyph_paint_records.iter().enumerate() {
            let what = format!("baseGlyphPaintRecords[{i}]");
            self.glyph(record.glyph_id, &what);
            if prev_gid.is_some_and(|prev| record.glyph_id <= prev) {
                self.push(
                    ColrIssueKind::Order,
                    format!(
                        "COLR: {what}: glyph {} is not in increasing glyph ID order",
                        record.glyph_id
                    ),
                );
            }
            prev_gid = Some(record.glyph_id);
            match self.colr.paint_for_record(record) {
                Ok(paint) => self.walk_paint(&paint, record.glyph_id, 0),
                Err(e) => self.push(
                    ColrIssueKind::Paint,
                    format!("COLR: glyph {} paint: {}", record.glyph_id, e.message),
                ),
            }
        }
        for i in 0..self.colr.layer_paint_offsets.len() {
            if let Some(Err(e)) = self.colr.paint_for_layer(i) {
                self.push(
                    ColrIssueKind::Paint,
                    format!("COLR: LayerList[{i}] paint: {}", e.message),
                );
            }
        }
        if let Some(clip_list) = &self.colr.clip_list {
            let mut prev: Option<(u16, u16)> = None;
            for (i, record) in clip_list.clips.iter().enumerate() {
                if record.start_glyph_id > record.end_glyph_id {
                    self.push(
                        ColrIssueKind::Clip,
                        format!(
                            "COLR: ClipList[{i}]: range {}..{} is reversed",
                            record.start_glyph_id, record.end_glyph_id
                        ),
                    );
                }
                if let Some((ps, pe)) = prev {
                    if record.start_glyph_id < ps {
                        self.push(
                            ColrIssueKind::Order,
                            format!(
                                "COLR: ClipList[{i}]: startGlyphID {} is not in increasing order",
                                record.start_glyph_id
                            ),
                        );
                    } else if record.start_glyph_id <= pe {
                        self.push(
                            ColrIssueKind::Clip,
                            format!(
                                "COLR: ClipList[{i}]: range {}..{} overlaps the previous range {ps}..{pe}",
                                record.start_glyph_id, record.end_glyph_id
                            ),
                        );
                    }
                }
                if let Some(ClipBox::Format2 { var_index_base, .. }) = &record.clip_box {
                    self.var_index(*var_index_base, 4, &format!("ClipList[{i}] ClipBox"));
                }
                prev = Some((record.start_glyph_id, record.end_glyph_id));
            }
        }
    }

    fn walk_color_line(&mut self, line: &ColorLine, what: &str) {
        for (i, stop) in line.color_stops.iter().enumerate() {
            self.palette(stop.palette_index, &format!("{what} stop {i}"));
        }
    }

    fn walk_var_color_line(&mut self, line: &VarColorLine, what: &str) {
        for (i, stop) in line.color_stops.iter().enumerate() {
            let s = format!("{what} stop {i}");
            self.palette(stop.palette_index, &s);
            self.var_index(stop.var_index_base, 2, &s);
        }
    }

    fn walk_paint(&mut self, paint: &Paint, base_gid: u16, depth: usize) {
        if depth > MAX_PAINT_DEPTH {
            return;
        }
        let what = format!("glyph {base_gid} paint format {}", paint.format);
        if let Some((base, count)) = paint.kind.var_index() {
            self.var_index(base, count, &what);
        }
        match &paint.kind {
            PaintKind::ColrLayers { layers, .. } => {
                for child in layers {
                    self.walk_paint(child, base_gid, depth + 1);
                }
            }
            PaintKind::Solid { palette_index, .. } | PaintKind::VarSolid { palette_index, .. } => {
                self.palette(*palette_index, &what);
            }
            PaintKind::LinearGradient { color_line, .. }
            | PaintKind::RadialGradient { color_line, .. }
            | PaintKind::SweepGradient { color_line, .. } => {
                self.walk_color_line(color_line, &what)
            }
            PaintKind::VarLinearGradient { color_line, .. }
            | PaintKind::VarRadialGradient { color_line, .. }
            | PaintKind::VarSweepGradient { color_line, .. } => {
                self.walk_var_color_line(color_line, &what)
            }
            PaintKind::Glyph { glyph_id, paint } => {
                self.glyph(*glyph_id, &what);
                self.walk_paint(paint, base_gid, depth + 1);
            }
            // The referenced base glyph is validated through its own
            // BaseGlyphPaintRecord; the parser already resolved it.
            PaintKind::ColrGlyph { glyph_id, .. } => self.glyph(*glyph_id, &what),
            PaintKind::Transform { paint, .. }
            | PaintKind::VarTransform { paint, .. }
            | PaintKind::Translate { paint, .. }
            | PaintKind::VarTranslate { paint, .. }
            | PaintKind::Scale { paint, .. }
            | PaintKind::VarScale { paint, .. }
            | PaintKind::ScaleAroundCenter { paint, .. }
            | PaintKind::VarScaleAroundCenter { paint, .. }
            | PaintKind::ScaleUniform { paint, .. }
            | PaintKind::VarScaleUniform { paint, .. }
            | PaintKind::ScaleUniformAroundCenter { paint, .. }
            | PaintKind::VarScaleUniformAroundCenter { paint, .. }
            | PaintKind::Rotate { paint, .. }
            | PaintKind::VarRotate { paint, .. }
            | PaintKind::RotateAroundCenter { paint, .. }
            | PaintKind::VarRotateAroundCenter { paint, .. }
            | PaintKind::Skew { paint, .. }
            | PaintKind::VarSkew { paint, .. }
            | PaintKind::SkewAroundCenter { paint, .. }
            | PaintKind::VarSkewAroundCenter { paint, .. } => {
                self.walk_paint(paint, base_gid, depth + 1);
            }
            PaintKind::Composite {
                source, backdrop, ..
            } => {
                self.walk_paint(source, base_gid, depth + 1);
                self.walk_paint(backdrop, base_gid, depth + 1);
            }
        }
    }
}

fn validate_v1_offset(data: &[u8], offset: u32, what: &str) -> Result<(), Error> {
    if offset == 0 {
        return Ok(());
    }
    let off = offset_to_usize(offset, what)?;
    if off >= data.len() {
        return Err(failed(format!("{what} {offset} is out of bounds")));
    }
    Ok(())
}

fn list_start(data: &[u8], offset: u32, what: &str) -> Result<usize, Error> {
    let start = offset_to_usize(offset, what)?;
    if start >= data.len() {
        return Err(failed(format!("{what} offset {offset} is out of bounds")));
    }
    Ok(start)
}

fn parse_base_glyph_list(data: &[u8], offset: u32) -> Result<Vec<ColrBaseGlyphPaintRecord>, Error> {
    let what = "BaseGlyphList";
    let start = list_start(data, offset, what)?;
    let count = u32_at(data, start, what)?;
    let count = usize::try_from(count).map_err(|_| truncated(what))?;
    let payload = start.saturating_add(4);
    if count > data.len().saturating_sub(payload) / 6 {
        return Err(truncated(what));
    }
    let mut records = Vec::with_capacity(count);
    for i in 0..count {
        let p = payload.saturating_add(i.saturating_mul(6));
        records.push(ColrBaseGlyphPaintRecord {
            glyph_id: u16_at(data, p, what)?,
            paint_offset: u32_at(data, p.saturating_add(2), what)?,
        });
    }
    Ok(records)
}

fn parse_layer_list(data: &[u8], offset: u32) -> Result<Vec<u32>, Error> {
    let what = "LayerList";
    let start = list_start(data, offset, what)?;
    let count = u32_at(data, start, what)?;
    let count = usize::try_from(count).map_err(|_| truncated(what))?;
    let payload = start.saturating_add(4);
    if count > data.len().saturating_sub(payload) / 4 {
        return Err(truncated(what));
    }
    let mut offsets = Vec::with_capacity(count);
    for i in 0..count {
        let p = payload.saturating_add(i.saturating_mul(4));
        offsets.push(u32_at(data, p, what)?);
    }
    Ok(offsets)
}

fn parse_clip_list(data: &[u8], offset: u32) -> Result<ClipList, Error> {
    let what = "ClipList";
    let start = list_start(data, offset, what)?;
    let format = u8_at(data, start, what)?;
    if format != 1 {
        return Err(failed(format!(
            "Unsupported ClipList format: {format} (only format 1 supported)"
        )));
    }
    let count = u32_at(data, start.saturating_add(1), what)?;
    let count = usize::try_from(count).map_err(|_| truncated(what))?;
    let payload = start.saturating_add(5);
    if count > data.len().saturating_sub(payload) / 7 {
        return Err(truncated(what));
    }
    let mut clips = Vec::with_capacity(count);
    for i in 0..count {
        let p = payload.saturating_add(i.saturating_mul(7));
        let start_glyph_id = u16_at(data, p, what)?;
        let end_glyph_id = u16_at(data, p.saturating_add(2), what)?;
        let clip_box_offset = u24_at(data, p.saturating_add(4), what)?;
        let clip_box = if clip_box_offset == 0 {
            None
        } else {
            let rel = offset_to_usize(clip_box_offset, "ClipBox")?;
            let abs = start
                .checked_add(rel)
                .ok_or_else(|| failed("ClipBox offset is out of bounds"))?;
            Some(parse_clip_box(data, abs)?)
        };
        clips.push(ClipRecord {
            start_glyph_id,
            end_glyph_id,
            clip_box_offset,
            clip_box,
        });
    }
    Ok(ClipList { format, clips })
}

fn parse_clip_box(data: &[u8], offset: usize) -> Result<ClipBox, Error> {
    let what = "ClipBox";
    if offset >= data.len() {
        return Err(failed(format!("{what} offset {offset} is out of bounds")));
    }
    let format = u8_at(data, offset, what)?;
    match format {
        1 => Ok(ClipBox::Format1 {
            x_min: i16_at(data, offset.saturating_add(1), what)?,
            y_min: i16_at(data, offset.saturating_add(3), what)?,
            x_max: i16_at(data, offset.saturating_add(5), what)?,
            y_max: i16_at(data, offset.saturating_add(7), what)?,
        }),
        2 => Ok(ClipBox::Format2 {
            x_min: i16_at(data, offset.saturating_add(1), what)?,
            y_min: i16_at(data, offset.saturating_add(3), what)?,
            x_max: i16_at(data, offset.saturating_add(5), what)?,
            y_max: i16_at(data, offset.saturating_add(7), what)?,
            var_index_base: u32_at(data, offset.saturating_add(9), what)?,
        }),
        other => Err(failed(format!(
            "Unsupported ClipBox format: {other} (only formats 1 and 2 supported)"
        ))),
    }
}

fn parse_color_line(data: &[u8], offset: usize) -> Result<ColorLine, Error> {
    let what = "ColorLine";
    if offset >= data.len() {
        return Err(failed(format!("{what} offset {offset} is out of bounds")));
    }
    let header = read_bytes(data, offset, 3, what)?;
    let extend = Extend::from_raw(header[0]);
    let num_stops = usize::from(u16::from_be_bytes([header[1], header[2]]));
    let payload = offset.saturating_add(3);
    if num_stops > data.len().saturating_sub(payload) / 6 {
        return Err(truncated(what));
    }
    let mut color_stops = Vec::with_capacity(num_stops);
    for i in 0..num_stops {
        let p = payload.saturating_add(i.saturating_mul(6));
        color_stops.push(ColorStop {
            stop_offset_raw: i16_at(data, p, what)?,
            palette_index: u16_at(data, p.saturating_add(2), what)?,
            alpha_raw: i16_at(data, p.saturating_add(4), what)?,
        });
    }
    Ok(ColorLine {
        extend,
        color_stops,
    })
}

fn parse_var_color_line(data: &[u8], offset: usize) -> Result<VarColorLine, Error> {
    let what = "VarColorLine";
    if offset >= data.len() {
        return Err(failed(format!("{what} offset {offset} is out of bounds")));
    }
    let header = read_bytes(data, offset, 3, what)?;
    let extend = Extend::from_raw(header[0]);
    let num_stops = usize::from(u16::from_be_bytes([header[1], header[2]]));
    let payload = offset.saturating_add(3);
    if num_stops > data.len().saturating_sub(payload) / 10 {
        return Err(truncated(what));
    }
    let mut color_stops = Vec::with_capacity(num_stops);
    for i in 0..num_stops {
        let p = payload.saturating_add(i.saturating_mul(10));
        color_stops.push(VarColorStop {
            stop_offset_raw: i16_at(data, p, what)?,
            palette_index: u16_at(data, p.saturating_add(2), what)?,
            alpha_raw: i16_at(data, p.saturating_add(4), what)?,
            var_index_base: u32_at(data, p.saturating_add(6), what)?,
        });
    }
    Ok(VarColorLine {
        extend,
        color_stops,
    })
}

fn parse_affine2x3(data: &[u8], offset: usize) -> Result<Affine2x3, Error> {
    let what = "Affine2x3";
    if offset >= data.len() {
        return Err(failed(format!("{what} offset {offset} is out of bounds")));
    }
    Ok(Affine2x3 {
        xx_raw: i32_at(data, offset, what)?,
        yx_raw: i32_at(data, offset.saturating_add(4), what)?,
        xy_raw: i32_at(data, offset.saturating_add(8), what)?,
        yy_raw: i32_at(data, offset.saturating_add(12), what)?,
        dx_raw: i32_at(data, offset.saturating_add(16), what)?,
        dy_raw: i32_at(data, offset.saturating_add(20), what)?,
    })
}

fn parse_var_affine2x3(data: &[u8], offset: usize) -> Result<VarAffine2x3, Error> {
    let what = "VarAffine2x3";
    if offset >= data.len() {
        return Err(failed(format!("{what} offset {offset} is out of bounds")));
    }
    Ok(VarAffine2x3 {
        xx_raw: i32_at(data, offset, what)?,
        yx_raw: i32_at(data, offset.saturating_add(4), what)?,
        xy_raw: i32_at(data, offset.saturating_add(8), what)?,
        yy_raw: i32_at(data, offset.saturating_add(12), what)?,
        dx_raw: i32_at(data, offset.saturating_add(16), what)?,
        dy_raw: i32_at(data, offset.saturating_add(20), what)?,
        var_index_base: u32_at(data, offset.saturating_add(24), what)?,
    })
}

struct PaintContext<'a> {
    data: &'a [u8],
    base_glyph_list_offset: Option<u32>,
    layer_list_offset: Option<u32>,
    base_glyph_paint_records: &'a [ColrBaseGlyphPaintRecord],
    layer_paint_offsets: &'a [u32],
    visiting: Vec<usize>,
    nodes: usize,
}

impl PaintContext<'_> {
    fn charge(&mut self, n: usize) -> Result<(), Error> {
        self.nodes = self.nodes.saturating_add(n);
        if self.nodes > MAX_PAINT_NODES {
            return Err(failed(format!(
                "Paint graph exceeds node budget of {MAX_PAINT_NODES}"
            )));
        }
        Ok(())
    }

    fn parse(&mut self, abs: usize, depth: usize) -> Result<Paint, Error> {
        if abs >= self.data.len() {
            return Err(failed(format!("Paint offset {abs} is out of bounds")));
        }
        if self.visiting.contains(&abs) {
            return Err(failed(format!("Cyclic paint reference at offset {abs}")));
        }
        if depth >= MAX_PAINT_DEPTH {
            return Err(failed(format!(
                "Paint nesting depth exceeds limit of {MAX_PAINT_DEPTH}"
            )));
        }
        self.charge(1)?;
        self.visiting.push(abs);
        let result = self.parse_unchecked(abs, depth);
        self.visiting.pop();
        result
    }

    fn child_paint(
        &mut self,
        parent: usize,
        rel: u32,
        what: &str,
        depth: usize,
    ) -> Result<Box<Paint>, Error> {
        let abs = relative_offset(parent, rel, what)?;
        Ok(Box::new(self.parse(abs, depth.saturating_add(1))?))
    }

    fn color_line(&mut self, paint_start: usize, rel: u32) -> Result<ColorLine, Error> {
        let abs = relative_offset(paint_start, rel, "ColorLine")?;
        let header = read_bytes(self.data, abs, 3, "ColorLine")?;
        let num_stops = usize::from(u16::from_be_bytes([header[1], header[2]]));
        self.charge(num_stops)?;
        parse_color_line(self.data, abs)
    }

    fn var_color_line(&mut self, paint_start: usize, rel: u32) -> Result<VarColorLine, Error> {
        let abs = relative_offset(paint_start, rel, "ColorLine")?;
        let header = read_bytes(self.data, abs, 3, "ColorLine")?;
        let num_stops = usize::from(u16::from_be_bytes([header[1], header[2]]));
        self.charge(num_stops)?;
        parse_var_color_line(self.data, abs)
    }

    fn parse_unchecked(&mut self, abs: usize, depth: usize) -> Result<Paint, Error> {
        let format = u8_at(self.data, abs, "Paint")?;
        let kind = match format {
            1 => self.parse_colr_layers(abs, depth)?,
            2 | 3 => self.parse_solid(abs, format)?,
            4..=9 => self.parse_gradient(abs, format)?,
            10 => self.parse_glyph_paint(abs, depth)?,
            11 => self.parse_colr_glyph_paint(abs, depth)?,
            12 | 13 => self.parse_affine_transform(abs, depth, format == 13)?,
            14..=31 => self.parse_simple_transform(abs, depth, format)?,
            32 => self.parse_composite(abs, depth)?,
            other => {
                return Err(failed(format!(
                    "Unsupported Paint format: {other} (only formats 1..=32 supported)"
                )));
            }
        };
        Ok(Paint {
            format,
            offset: abs,
            kind,
        })
    }

    fn parse_colr_layers(&mut self, abs: usize, depth: usize) -> Result<PaintKind, Error> {
        let num_layers = u8_at(self.data, abs.saturating_add(1), "PaintColrLayers")?;
        let first_layer_index = u32_at(self.data, abs.saturating_add(2), "PaintColrLayers")?;
        let layer_list = self
            .layer_list_offset
            .ok_or_else(|| failed("PaintColrLayers references a missing LayerList"))?;
        let mut layers = Vec::with_capacity(usize::from(num_layers));
        for i in 0..u32::from(num_layers) {
            let index = first_layer_index
                .checked_add(i)
                .ok_or_else(|| failed("PaintColrLayers layer index is out of bounds"))?;
            let rel = *self
                .layer_paint_offsets
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .ok_or_else(|| {
                    failed(format!(
                        "PaintColrLayers layer index {index} is out of bounds"
                    ))
                })?;
            let child_abs = layer_paint_absolute(layer_list, rel, index)?;
            layers.push(self.parse(child_abs, depth.saturating_add(1))?);
        }
        Ok(PaintKind::ColrLayers {
            num_layers,
            first_layer_index,
            layers,
        })
    }

    fn parse_solid(&self, abs: usize, format: u8) -> Result<PaintKind, Error> {
        if format == 2 {
            Ok(PaintKind::Solid {
                palette_index: u16_at(self.data, abs.saturating_add(1), "PaintSolid")?,
                alpha_raw: i16_at(self.data, abs.saturating_add(3), "PaintSolid")?,
            })
        } else {
            Ok(PaintKind::VarSolid {
                palette_index: u16_at(self.data, abs.saturating_add(1), "PaintVarSolid")?,
                alpha_raw: i16_at(self.data, abs.saturating_add(3), "PaintVarSolid")?,
                var_index_base: u32_at(self.data, abs.saturating_add(5), "PaintVarSolid")?,
            })
        }
    }

    fn parse_gradient(&mut self, abs: usize, format: u8) -> Result<PaintKind, Error> {
        match format {
            4 => {
                let what = "PaintLinearGradient";
                let color_line_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let x0 = i16_at(self.data, abs.saturating_add(4), what)?;
                let y0 = i16_at(self.data, abs.saturating_add(6), what)?;
                let x1 = i16_at(self.data, abs.saturating_add(8), what)?;
                let y1 = i16_at(self.data, abs.saturating_add(10), what)?;
                let x2 = i16_at(self.data, abs.saturating_add(12), what)?;
                let y2 = i16_at(self.data, abs.saturating_add(14), what)?;
                let color_line = self.color_line(abs, color_line_offset)?;
                Ok(PaintKind::LinearGradient {
                    color_line,
                    x0,
                    y0,
                    x1,
                    y1,
                    x2,
                    y2,
                })
            }
            5 => {
                let what = "PaintVarLinearGradient";
                let color_line_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let x0 = i16_at(self.data, abs.saturating_add(4), what)?;
                let y0 = i16_at(self.data, abs.saturating_add(6), what)?;
                let x1 = i16_at(self.data, abs.saturating_add(8), what)?;
                let y1 = i16_at(self.data, abs.saturating_add(10), what)?;
                let x2 = i16_at(self.data, abs.saturating_add(12), what)?;
                let y2 = i16_at(self.data, abs.saturating_add(14), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(16), what)?;
                let color_line = self.var_color_line(abs, color_line_offset)?;
                Ok(PaintKind::VarLinearGradient {
                    color_line,
                    x0,
                    y0,
                    x1,
                    y1,
                    x2,
                    y2,
                    var_index_base,
                })
            }
            6 => {
                let what = "PaintRadialGradient";
                let color_line_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let x0 = i16_at(self.data, abs.saturating_add(4), what)?;
                let y0 = i16_at(self.data, abs.saturating_add(6), what)?;
                let radius0 = u16_at(self.data, abs.saturating_add(8), what)?;
                let x1 = i16_at(self.data, abs.saturating_add(10), what)?;
                let y1 = i16_at(self.data, abs.saturating_add(12), what)?;
                let radius1 = u16_at(self.data, abs.saturating_add(14), what)?;
                let color_line = self.color_line(abs, color_line_offset)?;
                Ok(PaintKind::RadialGradient {
                    color_line,
                    x0,
                    y0,
                    radius0,
                    x1,
                    y1,
                    radius1,
                })
            }
            7 => {
                let what = "PaintVarRadialGradient";
                let color_line_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let x0 = i16_at(self.data, abs.saturating_add(4), what)?;
                let y0 = i16_at(self.data, abs.saturating_add(6), what)?;
                let radius0 = u16_at(self.data, abs.saturating_add(8), what)?;
                let x1 = i16_at(self.data, abs.saturating_add(10), what)?;
                let y1 = i16_at(self.data, abs.saturating_add(12), what)?;
                let radius1 = u16_at(self.data, abs.saturating_add(14), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(16), what)?;
                let color_line = self.var_color_line(abs, color_line_offset)?;
                Ok(PaintKind::VarRadialGradient {
                    color_line,
                    x0,
                    y0,
                    radius0,
                    x1,
                    y1,
                    radius1,
                    var_index_base,
                })
            }
            8 => {
                let what = "PaintSweepGradient";
                let color_line_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(4), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(6), what)?;
                let start_angle_raw = i16_at(self.data, abs.saturating_add(8), what)?;
                let end_angle_raw = i16_at(self.data, abs.saturating_add(10), what)?;
                let color_line = self.color_line(abs, color_line_offset)?;
                Ok(PaintKind::SweepGradient {
                    color_line,
                    center_x,
                    center_y,
                    start_angle_raw,
                    end_angle_raw,
                })
            }
            9 => {
                let what = "PaintVarSweepGradient";
                let color_line_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(4), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(6), what)?;
                let start_angle_raw = i16_at(self.data, abs.saturating_add(8), what)?;
                let end_angle_raw = i16_at(self.data, abs.saturating_add(10), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(12), what)?;
                let color_line = self.var_color_line(abs, color_line_offset)?;
                Ok(PaintKind::VarSweepGradient {
                    color_line,
                    center_x,
                    center_y,
                    start_angle_raw,
                    end_angle_raw,
                    var_index_base,
                })
            }
            other => Err(failed(format!(
                "Unsupported Paint format: {other} (only formats 1..=32 supported)"
            ))),
        }
    }

    fn parse_glyph_paint(&mut self, abs: usize, depth: usize) -> Result<PaintKind, Error> {
        let paint_offset = u24_at(self.data, abs.saturating_add(1), "PaintGlyph")?;
        let glyph_id = u16_at(self.data, abs.saturating_add(4), "PaintGlyph")?;
        let paint = self.child_paint(abs, paint_offset, "PaintGlyph paint", depth)?;
        Ok(PaintKind::Glyph { glyph_id, paint })
    }

    fn parse_colr_glyph_paint(&mut self, abs: usize, depth: usize) -> Result<PaintKind, Error> {
        let glyph_id = u16_at(self.data, abs.saturating_add(1), "PaintColrGlyph")?;
        let record = self
            .base_glyph_paint_records
            .binary_search_by(|r| r.glyph_id.cmp(&glyph_id))
            .ok()
            .map(|i| &self.base_glyph_paint_records[i])
            .ok_or_else(|| {
                failed(format!(
                    "PaintColrGlyph references glyph {glyph_id} with no base glyph paint record"
                ))
            })?;
        let base = self
            .base_glyph_list_offset
            .ok_or_else(|| failed("PaintColrGlyph references a missing BaseGlyphList"))?;
        let child_abs = base_glyph_paint_absolute(base, record)?;
        let paint = Box::new(self.parse(child_abs, depth.saturating_add(1))?);
        Ok(PaintKind::ColrGlyph { glyph_id, paint })
    }

    fn parse_affine_transform(
        &mut self,
        abs: usize,
        depth: usize,
        varied: bool,
    ) -> Result<PaintKind, Error> {
        let (what, transform_what) = if varied {
            ("PaintVarTransform", "PaintVarTransform transform")
        } else {
            ("PaintTransform", "PaintTransform transform")
        };
        let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
        let transform_offset = u24_at(self.data, abs.saturating_add(4), what)?;
        let transform_abs = relative_offset(abs, transform_offset, transform_what)?;
        let paint_what = format!("{what} paint");
        if varied {
            let transform = parse_var_affine2x3(self.data, transform_abs)?;
            let paint = self.child_paint(abs, paint_offset, &paint_what, depth)?;
            Ok(PaintKind::VarTransform { paint, transform })
        } else {
            let transform = parse_affine2x3(self.data, transform_abs)?;
            let paint = self.child_paint(abs, paint_offset, &paint_what, depth)?;
            Ok(PaintKind::Transform { paint, transform })
        }
    }

    fn parse_simple_transform(
        &mut self,
        abs: usize,
        depth: usize,
        format: u8,
    ) -> Result<PaintKind, Error> {
        match format {
            14 => {
                let what = "PaintTranslate";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let dx = i16_at(self.data, abs.saturating_add(4), what)?;
                let dy = i16_at(self.data, abs.saturating_add(6), what)?;
                let paint = self.child_paint(abs, paint_offset, "PaintTranslate paint", depth)?;
                Ok(PaintKind::Translate { paint, dx, dy })
            }
            15 => {
                let what = "PaintVarTranslate";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let dx = i16_at(self.data, abs.saturating_add(4), what)?;
                let dy = i16_at(self.data, abs.saturating_add(6), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(8), what)?;
                let paint =
                    self.child_paint(abs, paint_offset, "PaintVarTranslate paint", depth)?;
                Ok(PaintKind::VarTranslate {
                    paint,
                    dx,
                    dy,
                    var_index_base,
                })
            }
            16 => {
                let what = "PaintScale";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let scale_x_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let scale_y_raw = i16_at(self.data, abs.saturating_add(6), what)?;
                let paint = self.child_paint(abs, paint_offset, "PaintScale paint", depth)?;
                Ok(PaintKind::Scale {
                    paint,
                    scale_x_raw,
                    scale_y_raw,
                })
            }
            17 => {
                let what = "PaintVarScale";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let scale_x_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let scale_y_raw = i16_at(self.data, abs.saturating_add(6), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(8), what)?;
                let paint = self.child_paint(abs, paint_offset, "PaintVarScale paint", depth)?;
                Ok(PaintKind::VarScale {
                    paint,
                    scale_x_raw,
                    scale_y_raw,
                    var_index_base,
                })
            }
            18 => {
                let what = "PaintScaleAroundCenter";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let scale_x_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let scale_y_raw = i16_at(self.data, abs.saturating_add(6), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(8), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(10), what)?;
                let paint =
                    self.child_paint(abs, paint_offset, "PaintScaleAroundCenter paint", depth)?;
                Ok(PaintKind::ScaleAroundCenter {
                    paint,
                    scale_x_raw,
                    scale_y_raw,
                    center_x,
                    center_y,
                })
            }
            19 => {
                let what = "PaintVarScaleAroundCenter";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let scale_x_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let scale_y_raw = i16_at(self.data, abs.saturating_add(6), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(8), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(10), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(12), what)?;
                let paint =
                    self.child_paint(abs, paint_offset, "PaintVarScaleAroundCenter paint", depth)?;
                Ok(PaintKind::VarScaleAroundCenter {
                    paint,
                    scale_x_raw,
                    scale_y_raw,
                    center_x,
                    center_y,
                    var_index_base,
                })
            }
            20 => {
                let what = "PaintScaleUniform";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let scale_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let paint =
                    self.child_paint(abs, paint_offset, "PaintScaleUniform paint", depth)?;
                Ok(PaintKind::ScaleUniform { paint, scale_raw })
            }
            21 => {
                let what = "PaintVarScaleUniform";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let scale_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(6), what)?;
                let paint =
                    self.child_paint(abs, paint_offset, "PaintVarScaleUniform paint", depth)?;
                Ok(PaintKind::VarScaleUniform {
                    paint,
                    scale_raw,
                    var_index_base,
                })
            }
            22 => {
                let what = "PaintScaleUniformAroundCenter";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let scale_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(6), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(8), what)?;
                let paint = self.child_paint(
                    abs,
                    paint_offset,
                    "PaintScaleUniformAroundCenter paint",
                    depth,
                )?;
                Ok(PaintKind::ScaleUniformAroundCenter {
                    paint,
                    scale_raw,
                    center_x,
                    center_y,
                })
            }
            23 => {
                let what = "PaintVarScaleUniformAroundCenter";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let scale_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(6), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(8), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(10), what)?;
                let paint = self.child_paint(
                    abs,
                    paint_offset,
                    "PaintVarScaleUniformAroundCenter paint",
                    depth,
                )?;
                Ok(PaintKind::VarScaleUniformAroundCenter {
                    paint,
                    scale_raw,
                    center_x,
                    center_y,
                    var_index_base,
                })
            }
            24 => {
                let what = "PaintRotate";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let angle_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let paint = self.child_paint(abs, paint_offset, "PaintRotate paint", depth)?;
                Ok(PaintKind::Rotate { paint, angle_raw })
            }
            25 => {
                let what = "PaintVarRotate";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let angle_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(6), what)?;
                let paint = self.child_paint(abs, paint_offset, "PaintVarRotate paint", depth)?;
                Ok(PaintKind::VarRotate {
                    paint,
                    angle_raw,
                    var_index_base,
                })
            }
            26 => {
                let what = "PaintRotateAroundCenter";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let angle_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(6), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(8), what)?;
                let paint =
                    self.child_paint(abs, paint_offset, "PaintRotateAroundCenter paint", depth)?;
                Ok(PaintKind::RotateAroundCenter {
                    paint,
                    angle_raw,
                    center_x,
                    center_y,
                })
            }
            27 => {
                let what = "PaintVarRotateAroundCenter";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let angle_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(6), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(8), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(10), what)?;
                let paint =
                    self.child_paint(abs, paint_offset, "PaintVarRotateAroundCenter paint", depth)?;
                Ok(PaintKind::VarRotateAroundCenter {
                    paint,
                    angle_raw,
                    center_x,
                    center_y,
                    var_index_base,
                })
            }
            28 => {
                let what = "PaintSkew";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let x_skew_angle_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let y_skew_angle_raw = i16_at(self.data, abs.saturating_add(6), what)?;
                let paint = self.child_paint(abs, paint_offset, "PaintSkew paint", depth)?;
                Ok(PaintKind::Skew {
                    paint,
                    x_skew_angle_raw,
                    y_skew_angle_raw,
                })
            }
            29 => {
                let what = "PaintVarSkew";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let x_skew_angle_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let y_skew_angle_raw = i16_at(self.data, abs.saturating_add(6), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(8), what)?;
                let paint = self.child_paint(abs, paint_offset, "PaintVarSkew paint", depth)?;
                Ok(PaintKind::VarSkew {
                    paint,
                    x_skew_angle_raw,
                    y_skew_angle_raw,
                    var_index_base,
                })
            }
            30 => {
                let what = "PaintSkewAroundCenter";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let x_skew_angle_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let y_skew_angle_raw = i16_at(self.data, abs.saturating_add(6), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(8), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(10), what)?;
                let paint =
                    self.child_paint(abs, paint_offset, "PaintSkewAroundCenter paint", depth)?;
                Ok(PaintKind::SkewAroundCenter {
                    paint,
                    x_skew_angle_raw,
                    y_skew_angle_raw,
                    center_x,
                    center_y,
                })
            }
            31 => {
                let what = "PaintVarSkewAroundCenter";
                let paint_offset = u24_at(self.data, abs.saturating_add(1), what)?;
                let x_skew_angle_raw = i16_at(self.data, abs.saturating_add(4), what)?;
                let y_skew_angle_raw = i16_at(self.data, abs.saturating_add(6), what)?;
                let center_x = i16_at(self.data, abs.saturating_add(8), what)?;
                let center_y = i16_at(self.data, abs.saturating_add(10), what)?;
                let var_index_base = u32_at(self.data, abs.saturating_add(12), what)?;
                let paint =
                    self.child_paint(abs, paint_offset, "PaintVarSkewAroundCenter paint", depth)?;
                Ok(PaintKind::VarSkewAroundCenter {
                    paint,
                    x_skew_angle_raw,
                    y_skew_angle_raw,
                    center_x,
                    center_y,
                    var_index_base,
                })
            }
            other => Err(failed(format!(
                "Unsupported Paint format: {other} (only formats 1..=32 supported)"
            ))),
        }
    }

    fn parse_composite(&mut self, abs: usize, depth: usize) -> Result<PaintKind, Error> {
        let what = "PaintComposite";
        let source_offset = u24_at(self.data, abs.saturating_add(1), what)?;
        let composite_mode =
            CompositeMode::from_raw(u8_at(self.data, abs.saturating_add(4), what)?);
        let backdrop_offset = u24_at(self.data, abs.saturating_add(5), what)?;
        let source = self.child_paint(abs, source_offset, "PaintComposite source paint", depth)?;
        let backdrop =
            self.child_paint(abs, backdrop_offset, "PaintComposite backdrop paint", depth)?;
        Ok(PaintKind::Composite {
            source,
            composite_mode,
            backdrop,
        })
    }
}

impl Font<'_> {
    /// `font.table("COLR")`: the typed COLR table, `None` when absent or its
    /// data is not readable.
    pub fn colr(&self) -> Result<Option<Colr>, Error> {
        self.parsed("COLR", Colr::parse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(version: u16, nbase: u16, boff: u32, loff: u32, nlayer: u16) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(version.to_be_bytes());
        v.extend(nbase.to_be_bytes());
        v.extend(boff.to_be_bytes());
        v.extend(loff.to_be_bytes());
        v.extend(nlayer.to_be_bytes());
        v
    }

    fn v1_header(bgl: u32, ll: u32, cl: u32, vim: u32, ivs: u32) -> Vec<u8> {
        let mut v = header(1, 0, 0, 0, 0);
        for offset in [bgl, ll, cl, vim, ivs] {
            v.extend(offset.to_be_bytes());
        }
        v
    }

    #[test]
    fn parses_records_and_layers() {
        let mut d = header(0, 2, 14, 26, 2);
        d.extend([0, 1, 0, 0, 0, 2]); // glyph 1: layers [0, 2)
        d.extend([0, 2, 0, 0, 0, 1]); // glyph 2: layer [0, 1)
        d.extend([0, 5, 0, 3]); // layer: glyph 5 palette 3
        d.extend([0, 6, 0xff, 0xff]); // layer: foreground color
        let colr = Colr::parse(&d).unwrap();
        assert_eq!(colr.num_base_glyph_records, 2);
        assert_eq!(colr.num_layer_records, 2);
        assert_eq!(colr.base_glyph_records[0].glyph_id, 1);
        assert_eq!(colr.base_glyph_records[1].num_layers, 1);
        assert_eq!(colr.layers_for_glyph(1).len(), 2);
        assert_eq!(colr.layers_for_glyph(2), vec![colr.layer_records[0]]);
        assert!(colr.layers_for_glyph(2)[0].uses_palette_color());
        assert!(colr.layer_records[1].uses_foreground_color());
        assert!(!colr.has_color_glyph(3));
        assert_eq!(colr.color_glyph_ids(), vec![1, 2]);
        // v1 fields stay empty for v0 tables.
        assert!(!colr.is_v1());
        assert_eq!(colr.base_glyph_list_offset, None);
        assert!(colr.base_glyph_paint_records().is_empty());
        assert!(colr.layer_paint_offsets().is_empty());
        assert!(colr.clip_list().is_none());
        assert!(colr.paint_for_glyph(1).is_none());
        assert!(colr.paint_for_layer(0).is_none());
        assert_eq!(colr.raw_data(), &d[..]);
    }

    #[test]
    fn short_header_is_ruby_no_method_error_wrapped() {
        let e = Colr::parse(&[]).unwrap_err();
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: undefined method 'unpack1' for nil"
        );
        let e = Colr::parse(&header(0, 1, 14, 0, 0)[..13]).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: undefined method 'negative?' for nil"
        );
    }

    #[test]
    fn unsupported_versions_are_rejected() {
        let e = Colr::parse(&header(2, 0, 0, 0, 0)).unwrap_err();
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: Unsupported COLR version: 2 (only versions 0 and 1 supported)"
        );
    }

    #[test]
    fn record_reads_mirror_bindata_short_data() {
        // Offset at the end: every record is an all-zero struct.
        let colr = Colr::parse(&header(0, 2, 14, 0, 0)).unwrap();
        assert_eq!(colr.base_glyph_records.len(), 2);
        assert!(
            colr.base_glyph_records
                .iter()
                .all(|r| *r == Default::default())
        );

        // Two bytes into a record: the second uint16 hits EOF.
        let mut d = header(0, 1, 14, 0, 0);
        d.extend([0, 1]);
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(e.message, "Failed to parse COLR table: End of file reached");

        // A partial uint16 field is truncated.
        let mut d = header(0, 1, 14, 0, 0);
        d.push(0);
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(e.message, "Failed to parse COLR table: data truncated");
    }

    // ── v1 fixture builder ─────────────────────────────────────────────────

    struct V1(Vec<u8>);

    impl V1 {
        fn start() -> Self {
            let mut data = vec![0u8; 34];
            data[0..2].copy_from_slice(&1u16.to_be_bytes());
            Self(data)
        }

        fn pos(&self) -> usize {
            self.0.len()
        }

        fn push(&mut self, bytes: &[u8]) -> usize {
            let at = self.0.len();
            self.0.extend_from_slice(bytes);
            at
        }

        fn u8(&mut self, v: u8) -> usize {
            self.push(&[v])
        }

        fn u16(&mut self, v: u16) -> usize {
            self.push(&v.to_be_bytes())
        }

        fn i16(&mut self, v: i16) -> usize {
            self.push(&v.to_be_bytes())
        }

        fn u24(&mut self, v: u32) -> usize {
            let b = v.to_be_bytes();
            self.push(&[b[1], b[2], b[3]])
        }

        fn u32(&mut self, v: u32) -> usize {
            self.push(&v.to_be_bytes())
        }

        fn set_u24(&mut self, at: usize, v: u32) {
            let b = v.to_be_bytes();
            self.0[at..at + 3].copy_from_slice(&[b[1], b[2], b[3]]);
        }

        fn set_u32(&mut self, at: usize, v: u32) {
            self.0[at..at + 4].copy_from_slice(&v.to_be_bytes());
        }

        fn set_header(&mut self, base: u32, layer: u32, clip: u32, var_map: u32, ivs: u32) {
            for (i, v) in [base, layer, clip, var_map, ivs].into_iter().enumerate() {
                self.set_u32(14 + i * 4, v);
            }
        }

        fn begin_base_list(&mut self, glyphs: &[u16]) -> (u32, Vec<usize>) {
            let off = self.pos();
            self.u32(glyphs.len() as u32);
            let mut fields = Vec::new();
            for &glyph in glyphs {
                self.u16(glyph);
                fields.push(self.u32(0));
            }
            (off as u32, fields)
        }

        fn begin_layer_list(&mut self, count: usize) -> (u32, Vec<usize>) {
            let off = self.pos();
            self.u32(count as u32);
            let fields = (0..count).map(|_| self.u32(0)).collect();
            (off as u32, fields)
        }

        fn begin_clip_list(&mut self, ranges: &[(u16, u16)]) -> (u32, Vec<usize>) {
            let off = self.pos();
            self.u8(1);
            self.u32(ranges.len() as u32);
            let mut fields = Vec::new();
            for &(start, end) in ranges {
                self.u16(start);
                self.u16(end);
                fields.push(self.u24(0));
            }
            (off as u32, fields)
        }
    }

    fn rel(at: usize, target: usize) -> u32 {
        u32::try_from(target - at).expect("fixture offsets fit in u32")
    }

    fn solid(v: &mut V1, palette: u16, alpha: i16) -> u32 {
        let at = v.pos();
        v.u8(2);
        v.u16(palette);
        v.i16(alpha);
        at as u32
    }

    fn var_solid(v: &mut V1, palette: u16, alpha: i16, var_index_base: u32) -> u32 {
        let at = v.pos();
        v.u8(3);
        v.u16(palette);
        v.i16(alpha);
        v.u32(var_index_base);
        at as u32
    }

    fn color_line(v: &mut V1, extend: u8, stops: &[(i16, u16, i16)]) -> u32 {
        let at = v.pos();
        v.u8(extend);
        v.u16(stops.len() as u16);
        for &(offset, palette, alpha) in stops {
            v.i16(offset);
            v.u16(palette);
            v.i16(alpha);
        }
        at as u32
    }

    fn var_color_line(v: &mut V1, extend: u8, stops: &[(i16, u16, i16, u32)]) -> u32 {
        let at = v.pos();
        v.u8(extend);
        v.u16(stops.len() as u16);
        for &(offset, palette, alpha, var_index_base) in stops {
            v.i16(offset);
            v.u16(palette);
            v.i16(alpha);
            v.u32(var_index_base);
        }
        at as u32
    }

    fn linear_gradient(v: &mut V1, varied: bool, coords: [i16; 6], var_index_base: u32) -> u32 {
        let at = v.pos();
        v.u8(if varied { 5 } else { 4 });
        let cl_field = v.u24(0);
        for c in coords {
            v.i16(c);
        }
        if varied {
            v.u32(var_index_base);
            let cl = var_color_line(v, 1, &[(0, 1, 0x4000, 10), (0x2000, 2, 0x2000, 20)]);
            v.set_u24(cl_field, rel(at, cl as usize));
        } else {
            let cl = color_line(v, 0, &[(0, 1, 0x4000), (0x4000, 2, 0x4000)]);
            v.set_u24(cl_field, rel(at, cl as usize));
        }
        at as u32
    }

    fn radial_gradient(
        v: &mut V1,
        varied: bool,
        coords: [i16; 4],
        radii: [u16; 2],
        var_index_base: u32,
    ) -> u32 {
        let at = v.pos();
        v.u8(if varied { 7 } else { 6 });
        let cl_field = v.u24(0);
        v.i16(coords[0]);
        v.i16(coords[1]);
        v.u16(radii[0]);
        v.i16(coords[2]);
        v.i16(coords[3]);
        v.u16(radii[1]);
        if varied {
            v.u32(var_index_base);
            let cl = var_color_line(v, 2, &[(0, 1, 0x4000, 11), (0x2000, 2, 0x2000, 21)]);
            v.set_u24(cl_field, rel(at, cl as usize));
        } else {
            let cl = color_line(v, 2, &[(0, 1, 0x4000), (0x4000, 2, 0x4000)]);
            v.set_u24(cl_field, rel(at, cl as usize));
        }
        at as u32
    }

    fn sweep_gradient(
        v: &mut V1,
        varied: bool,
        center: [i16; 2],
        angles: [i16; 2],
        var_index_base: u32,
    ) -> u32 {
        let at = v.pos();
        v.u8(if varied { 9 } else { 8 });
        let cl_field = v.u24(0);
        v.i16(center[0]);
        v.i16(center[1]);
        v.i16(angles[0]);
        v.i16(angles[1]);
        if varied {
            v.u32(var_index_base);
            let cl = var_color_line(v, 0, &[(0, 1, 0x4000, 12), (0x2000, 2, 0x2000, 22)]);
            v.set_u24(cl_field, rel(at, cl as usize));
        } else {
            let cl = color_line(v, 0, &[(0, 1, 0x4000), (0x4000, 2, 0x4000)]);
            v.set_u24(cl_field, rel(at, cl as usize));
        }
        at as u32
    }

    fn glyph_paint(v: &mut V1, glyph_id: u16, child: impl FnOnce(&mut V1) -> u32) -> u32 {
        let at = v.pos();
        v.u8(10);
        let field = v.u24(0);
        v.u16(glyph_id);
        let child_abs = child(v);
        v.set_u24(field, rel(at, child_abs as usize));
        at as u32
    }

    fn colr_glyph_paint(v: &mut V1, glyph_id: u16) -> u32 {
        let at = v.pos();
        v.u8(11);
        v.u16(glyph_id);
        at as u32
    }

    fn affine_bytes(
        xx: i32,
        yx: i32,
        xy: i32,
        yy: i32,
        dx: i32,
        dy: i32,
        var: Option<u32>,
    ) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(28);
        for value in [xx, yx, xy, yy, dx, dy] {
            bytes.extend(value.to_be_bytes());
        }
        if let Some(var_index_base) = var {
            bytes.extend(var_index_base.to_be_bytes());
        }
        bytes
    }

    fn affine_transform(
        v: &mut V1,
        varied: bool,
        transform: &[u8],
        child: impl FnOnce(&mut V1) -> u32,
    ) -> u32 {
        let at = v.pos();
        v.u8(if varied { 13 } else { 12 });
        let paint_field = v.u24(0);
        let transform_field = v.u24(0);
        let child_abs = child(v);
        let transform_abs = v.push(transform);
        v.set_u24(paint_field, rel(at, child_abs as usize));
        v.set_u24(transform_field, rel(at, transform_abs));
        at as u32
    }

    fn transform_paint(
        v: &mut V1,
        format: u8,
        body: &[u8],
        child: impl FnOnce(&mut V1) -> u32,
    ) -> u32 {
        let at = v.pos();
        v.u8(format);
        let paint_field = v.u24(0);
        v.push(body);
        let child_abs = child(v);
        v.set_u24(paint_field, rel(at, child_abs as usize));
        at as u32
    }

    fn transform_body(format: u8) -> Vec<u8> {
        let ints = |xs: &[i16]| -> Vec<u8> {
            xs.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>()
        };
        let with_var = |mut body: Vec<u8>, var: u32| -> Vec<u8> {
            body.extend(var.to_be_bytes());
            body
        };
        let body = match format {
            14 => ints(&[1, 2]),
            15 => ints(&[1, 2]),
            16 => ints(&[0x2000, 0x4000]),
            17 => ints(&[0x2000, 0x4000]),
            18 => ints(&[0x2000, 0x4000, 10, 20]),
            19 => ints(&[0x2000, 0x4000, 10, 20]),
            20 => ints(&[0x2000]),
            21 => ints(&[0x2000]),
            22 => ints(&[0x2000, 10, 20]),
            23 => ints(&[0x2000, 10, 20]),
            24 => ints(&[0x2000]),
            25 => ints(&[0x2000]),
            26 => ints(&[0x2000, 10, 20]),
            27 => ints(&[0x2000, 10, 20]),
            28 => ints(&[0x1000, 0x2000]),
            29 => ints(&[0x1000, 0x2000]),
            30 => ints(&[0x1000, 0x2000, 10, 20]),
            31 => ints(&[0x1000, 0x2000, 10, 20]),
            other => panic!("no body for format {other}"),
        };
        if format % 2 == 1 {
            with_var(body, u32::from(format))
        } else {
            body
        }
    }

    fn composite_paint(
        v: &mut V1,
        mode: u8,
        source: impl FnOnce(&mut V1) -> u32,
        backdrop: impl FnOnce(&mut V1) -> u32,
    ) -> u32 {
        let at = v.pos();
        v.u8(32);
        let source_field = v.u24(0);
        v.u8(mode);
        let backdrop_field = v.u24(0);
        let source_abs = source(v);
        v.set_u24(source_field, rel(at, source_abs as usize));
        let backdrop_abs = backdrop(v);
        v.set_u24(backdrop_field, rel(at, backdrop_abs as usize));
        at as u32
    }

    /// Build a v1 table whose 32 base glyph paint records point at one paint of
    /// every format 1-32. Returns the table bytes and the header offsets used.
    fn all_formats_table() -> (Vec<u8>, u32, u32, u32) {
        let mut v = V1::start();
        let glyphs: Vec<u16> = (1..=32).collect();
        let (base_off, base_fields) = v.begin_base_list(&glyphs);
        let (layer_off, layer_fields) = v.begin_layer_list(2);
        let var_map_off = v.push(&[0x00, 0x00, 0x01, 0x02]);
        let ivs_off = v.push(&[0xDE, 0xAD]);
        let mut paints: Vec<u32> = Vec::new();

        // Format 1: two layers backed by the format 2 and 3 paints built next.
        let layers_at = v.pos();
        v.u8(1);
        v.u8(2);
        v.u32(0);
        paints.push(layers_at as u32);

        // Format 2 and 3.
        paints.push(solid(&mut v, 1, 0x4000));
        paints.push(var_solid(&mut v, 2, 0x2000, 7));

        // Formats 4-9: gradients.
        paints.push(linear_gradient(&mut v, false, [1, 2, 3, 4, 5, 6], 0));
        paints.push(linear_gradient(&mut v, true, [7, 8, 9, 10, 11, 12], 33));
        paints.push(radial_gradient(&mut v, false, [1, 2, 4, 5], [3, 6], 0));
        paints.push(radial_gradient(&mut v, true, [7, 8, 10, 11], [9, 12], 44));
        paints.push(sweep_gradient(&mut v, false, [10, 20], [0x2000, 0x4000], 0));
        paints.push(sweep_gradient(&mut v, true, [30, 40], [0x1000, 0x6000], 55));

        // Format 10: glyph paint.
        paints.push(glyph_paint(&mut v, 200, |v| solid(v, 3, 0x4000)));
        // Format 11: references glyph 2's base paint (the format 2 Solid).
        paints.push(colr_glyph_paint(&mut v, 2));

        // Format 12/13: affine transforms (child Solid).
        let affine = affine_bytes(0x10000, 0, 0, 0x10000, 0x8000, 0x4000, None);
        paints.push(affine_transform(&mut v, false, &affine, |v| {
            solid(v, 3, 0x4000)
        }));
        let var_affine = affine_bytes(0x10000, 0, 0, 0x10000, 0x8000, 0x4000, Some(66));
        paints.push(affine_transform(&mut v, true, &var_affine, |v| {
            solid(v, 3, 0x4000)
        }));

        // Formats 14-31: transform paints (child Solid).
        for format in 14..=31u8 {
            let body = transform_body(format);
            paints.push(transform_paint(&mut v, format, &body, |v| {
                solid(v, 3, 0x4000)
            }));
        }

        // Format 32: composite of two solids.
        paints.push(composite_paint(
            &mut v,
            23,
            |v| solid(v, 9, 0x4000),
            |v| solid(v, 10, 0x4000),
        ));

        // BaseGlyphList record i points to paints[i], relative to BaseGlyphList.
        for (field, paint) in base_fields.iter().zip(paints.iter()) {
            v.set_u32(*field, *paint - base_off);
        }
        // LayerList entries point at the format 2 and 3 paints.
        v.set_u32(layer_fields[0], paints[1] - layer_off);
        v.set_u32(layer_fields[1], paints[2] - layer_off);
        v.set_header(base_off, layer_off, 0, var_map_off as u32, ivs_off as u32);
        (
            v.0,
            base_off,
            layer_off,
            u32::try_from(var_map_off).unwrap(),
        )
    }

    fn single_child(paint: &Paint) -> Option<&Paint> {
        match &paint.kind {
            PaintKind::Glyph { paint, .. }
            | PaintKind::ColrGlyph { paint, .. }
            | PaintKind::Transform { paint, .. }
            | PaintKind::VarTransform { paint, .. }
            | PaintKind::Translate { paint, .. }
            | PaintKind::VarTranslate { paint, .. }
            | PaintKind::Scale { paint, .. }
            | PaintKind::VarScale { paint, .. }
            | PaintKind::ScaleAroundCenter { paint, .. }
            | PaintKind::VarScaleAroundCenter { paint, .. }
            | PaintKind::ScaleUniform { paint, .. }
            | PaintKind::VarScaleUniform { paint, .. }
            | PaintKind::ScaleUniformAroundCenter { paint, .. }
            | PaintKind::VarScaleUniformAroundCenter { paint, .. }
            | PaintKind::Rotate { paint, .. }
            | PaintKind::VarRotate { paint, .. }
            | PaintKind::RotateAroundCenter { paint, .. }
            | PaintKind::VarRotateAroundCenter { paint, .. }
            | PaintKind::Skew { paint, .. }
            | PaintKind::VarSkew { paint, .. }
            | PaintKind::SkewAroundCenter { paint, .. }
            | PaintKind::VarSkewAroundCenter { paint, .. } => Some(paint),
            _ => None,
        }
    }

    #[test]
    fn parses_empty_v1_header() {
        let data = v1_header(0, 0, 0, 0, 0);
        let colr = Colr::parse(&data).unwrap();
        assert_eq!(colr.version, 1);
        assert!(colr.is_v1());
        assert_eq!(colr.base_glyph_list_offset, None);
        assert_eq!(colr.layer_list_offset, None);
        assert_eq!(colr.clip_list_offset, None);
        assert_eq!(colr.var_index_map_offset, None);
        assert_eq!(colr.item_variation_store_offset, None);
        assert!(colr.base_glyph_paint_records().is_empty());
        assert!(colr.layer_paint_offsets().is_empty());
        assert!(colr.clip_list().is_none());
        assert!(colr.paint_for_glyph(0).is_none());
        assert!(colr.paint_for_layer(0).is_none());
        assert_eq!(colr.raw_data(), &data[..]);
    }

    #[test]
    fn parses_v1_lists_offsets_and_base_glyph_lookup() {
        let (data, base_off, layer_off, var_map_off) = all_formats_table();
        let colr = Colr::parse(&data).unwrap();
        assert_eq!(colr.version, 1);
        assert_eq!(colr.base_glyph_list_offset, Some(base_off));
        assert_eq!(colr.layer_list_offset, Some(layer_off));
        assert_eq!(colr.clip_list_offset, None);
        assert_eq!(colr.var_index_map_offset, Some(var_map_off));
        assert_eq!(colr.item_variation_store_offset, Some(var_map_off + 4));
        assert_eq!(colr.base_glyph_paint_records().len(), 32);
        assert_eq!(colr.base_glyph_paint_records()[0].glyph_id, 1);
        assert_eq!(colr.base_glyph_paint_records()[31].glyph_id, 32);
        assert_eq!(colr.base_glyph_paint_record(2).unwrap().glyph_id, 2);
        assert_eq!(colr.base_glyph_paint_record(33), None);
        assert_eq!(colr.layer_paint_offsets().len(), 2);
        assert_eq!(colr.raw_data(), &data[..]);
    }

    #[test]
    fn parses_all_paint_formats() {
        let (data, _, _, _) = all_formats_table();
        let colr = Colr::parse(&data).unwrap();
        for gid in 1..=32u16 {
            let paint = colr
                .paint_for_glyph(gid)
                .unwrap_or_else(|| panic!("glyph {gid} should have a paint"))
                .unwrap_or_else(|e| panic!("glyph {gid}: {e}"));
            assert_eq!(paint.format, gid as u8, "glyph {gid}");
        }
        assert!(colr.paint_for_glyph(33).is_none());

        // Format 1: PaintColrLayers resolves LayerList entries to paints 2/3.
        let layers = colr.paint_for_glyph(1).unwrap().unwrap();
        match &layers.kind {
            PaintKind::ColrLayers {
                num_layers,
                first_layer_index,
                layers,
            } => {
                assert_eq!(*num_layers, 2);
                assert_eq!(*first_layer_index, 0);
                assert_eq!(layers.len(), 2);
                assert_eq!(layers[0].format, 2);
                assert_eq!(layers[1].format, 3);
                assert_eq!(
                    layers[0].kind,
                    PaintKind::Solid {
                        palette_index: 1,
                        alpha_raw: 0x4000,
                    }
                );
                assert_eq!(
                    layers[1].kind,
                    PaintKind::VarSolid {
                        palette_index: 2,
                        alpha_raw: 0x2000,
                        var_index_base: 7,
                    }
                );
            }
            other => panic!("unexpected paint kind {other:?}"),
        }
        // paint_for_layer resolves the same entries.
        let layer0 = colr.paint_for_layer(0).unwrap().unwrap();
        assert_eq!(layer0.format, 2);
        assert_eq!(
            layer0.kind,
            PaintKind::Solid {
                palette_index: 1,
                alpha_raw: 0x4000,
            }
        );
        let layer1 = colr.paint_for_layer(1).unwrap().unwrap();
        assert_eq!(layer1.format, 3);
        assert!(colr.paint_for_layer(2).is_none());

        // Formats 2/3: solid and variable solid.
        assert_eq!(
            colr.paint_for_glyph(2).unwrap().unwrap().kind,
            PaintKind::Solid {
                palette_index: 1,
                alpha_raw: 0x4000,
            }
        );
        assert_eq!(
            colr.paint_for_glyph(3).unwrap().unwrap().kind,
            PaintKind::VarSolid {
                palette_index: 2,
                alpha_raw: 0x2000,
                var_index_base: 7,
            }
        );

        // Formats 4/5: linear gradient + variable linear gradient.
        match colr.paint_for_glyph(4).unwrap().unwrap().kind {
            PaintKind::LinearGradient {
                color_line,
                x0,
                y0,
                x1,
                y1,
                x2,
                y2,
            } => {
                assert_eq!((x0, y0, x1, y1, x2, y2), (1, 2, 3, 4, 5, 6));
                assert_eq!(color_line.extend, Extend::Pad);
                assert_eq!(
                    color_line.color_stops,
                    vec![
                        ColorStop {
                            stop_offset_raw: 0,
                            palette_index: 1,
                            alpha_raw: 0x4000,
                        },
                        ColorStop {
                            stop_offset_raw: 0x4000,
                            palette_index: 2,
                            alpha_raw: 0x4000,
                        },
                    ]
                );
                assert_eq!(
                    f2dot14_to_f64(color_line.color_stops[1].stop_offset_raw),
                    1.0
                );
                assert_eq!(f2dot14_to_f64(color_line.color_stops[0].alpha_raw), 1.0);
            }
            other => panic!("unexpected paint kind {other:?}"),
        }
        match colr.paint_for_glyph(5).unwrap().unwrap().kind {
            PaintKind::VarLinearGradient {
                color_line,
                x0,
                y0,
                x1,
                y1,
                x2,
                y2,
                var_index_base,
            } => {
                assert_eq!((x0, y0, x1, y1, x2, y2), (7, 8, 9, 10, 11, 12));
                assert_eq!(var_index_base, 33);
                assert_eq!(color_line.extend, Extend::Repeat);
                assert_eq!(
                    color_line.color_stops,
                    vec![
                        VarColorStop {
                            stop_offset_raw: 0,
                            palette_index: 1,
                            alpha_raw: 0x4000,
                            var_index_base: 10,
                        },
                        VarColorStop {
                            stop_offset_raw: 0x2000,
                            palette_index: 2,
                            alpha_raw: 0x2000,
                            var_index_base: 20,
                        },
                    ]
                );
            }
            other => panic!("unexpected paint kind {other:?}"),
        }

        // Formats 6/7: radial gradient + variable radial gradient.
        match colr.paint_for_glyph(6).unwrap().unwrap().kind {
            PaintKind::RadialGradient {
                color_line,
                x0,
                y0,
                radius0,
                x1,
                y1,
                radius1,
            } => {
                assert_eq!((x0, y0, x1, y1), (1, 2, 4, 5));
                assert_eq!((radius0, radius1), (3, 6));
                assert_eq!(color_line.extend, Extend::Reflect);
                assert_eq!(color_line.color_stops.len(), 2);
            }
            other => panic!("unexpected paint kind {other:?}"),
        }
        match colr.paint_for_glyph(7).unwrap().unwrap().kind {
            PaintKind::VarRadialGradient {
                color_line,
                x0,
                y0,
                radius0,
                x1,
                y1,
                radius1,
                var_index_base,
            } => {
                assert_eq!((x0, y0, x1, y1), (7, 8, 10, 11));
                assert_eq!((radius0, radius1), (9, 12));
                assert_eq!(var_index_base, 44);
                assert_eq!(color_line.extend, Extend::Reflect);
                assert_eq!(color_line.color_stops[1].var_index_base, 21);
            }
            other => panic!("unexpected paint kind {other:?}"),
        }

        // Formats 8/9: sweep gradient + variable sweep gradient.
        match colr.paint_for_glyph(8).unwrap().unwrap().kind {
            PaintKind::SweepGradient {
                color_line,
                center_x,
                center_y,
                start_angle_raw,
                end_angle_raw,
            } => {
                assert_eq!((center_x, center_y), (10, 20));
                assert_eq!((start_angle_raw, end_angle_raw), (0x2000, 0x4000));
                assert_eq!(color_line.extend, Extend::Pad);
            }
            other => panic!("unexpected paint kind {other:?}"),
        }
        match colr.paint_for_glyph(9).unwrap().unwrap().kind {
            PaintKind::VarSweepGradient {
                color_line,
                center_x,
                center_y,
                start_angle_raw,
                end_angle_raw,
                var_index_base,
            } => {
                assert_eq!((center_x, center_y), (30, 40));
                assert_eq!((start_angle_raw, end_angle_raw), (0x1000, 0x6000));
                assert_eq!(var_index_base, 55);
                assert_eq!(color_line.color_stops[0].var_index_base, 12);
            }
            other => panic!("unexpected paint kind {other:?}"),
        }

        // Format 10: PaintGlyph resolves its child paint.
        match colr.paint_for_glyph(10).unwrap().unwrap().kind {
            PaintKind::Glyph { glyph_id, paint } => {
                assert_eq!(glyph_id, 200);
                assert_eq!(
                    paint.kind,
                    PaintKind::Solid {
                        palette_index: 3,
                        alpha_raw: 0x4000,
                    }
                );
            }
            other => panic!("unexpected paint kind {other:?}"),
        }

        // Format 11: PaintColrGlyph resolves glyph 2's base paint.
        match colr.paint_for_glyph(11).unwrap().unwrap().kind {
            PaintKind::ColrGlyph { glyph_id, paint } => {
                assert_eq!(glyph_id, 2);
                assert_eq!(paint.format, 2);
                assert_eq!(
                    paint.kind,
                    PaintKind::Solid {
                        palette_index: 1,
                        alpha_raw: 0x4000,
                    }
                );
            }
            other => panic!("unexpected paint kind {other:?}"),
        }

        // Formats 12/13: affine transforms + variable affine transform.
        match colr.paint_for_glyph(12).unwrap().unwrap().kind {
            PaintKind::Transform { paint, transform } => {
                assert_eq!(
                    transform,
                    Affine2x3 {
                        xx_raw: 0x10000,
                        yx_raw: 0,
                        xy_raw: 0,
                        yy_raw: 0x10000,
                        dx_raw: 0x8000,
                        dy_raw: 0x4000,
                    }
                );
                assert_eq!(fixed_to_f64(transform.dx_raw), 0.5);
                assert_eq!(fixed_to_f64(transform.dy_raw), 0.25);
                assert_eq!(paint.format, 2);
            }
            other => panic!("unexpected paint kind {other:?}"),
        }
        match colr.paint_for_glyph(13).unwrap().unwrap().kind {
            PaintKind::VarTransform { paint, transform } => {
                assert_eq!(
                    transform,
                    VarAffine2x3 {
                        xx_raw: 0x10000,
                        yx_raw: 0,
                        xy_raw: 0,
                        yy_raw: 0x10000,
                        dx_raw: 0x8000,
                        dy_raw: 0x4000,
                        var_index_base: 66,
                    }
                );
                assert_eq!(paint.format, 2);
            }
            other => panic!("unexpected paint kind {other:?}"),
        }

        // Formats 14-31: every transform variant carries its decoded fields and
        // a resolved Solid child.
        let solid_child = PaintKind::Solid {
            palette_index: 3,
            alpha_raw: 0x4000,
        };
        for gid in 14..=31u16 {
            let paint = colr.paint_for_glyph(gid).unwrap().unwrap();
            let child = single_child(&paint).expect("transform has a child");
            assert_eq!(child.format, 2);
            assert_eq!(child.kind, solid_child);
            match (paint.format, &paint.kind) {
                (14, PaintKind::Translate { dx, dy, .. }) => assert_eq!((*dx, *dy), (1, 2)),
                (
                    15,
                    PaintKind::VarTranslate {
                        dx,
                        dy,
                        var_index_base,
                        ..
                    },
                ) => {
                    assert_eq!((*dx, *dy, *var_index_base), (1, 2, 15));
                }
                (
                    16,
                    PaintKind::Scale {
                        scale_x_raw,
                        scale_y_raw,
                        ..
                    },
                ) => {
                    assert_eq!((*scale_x_raw, *scale_y_raw), (0x2000, 0x4000));
                }
                (
                    17,
                    PaintKind::VarScale {
                        scale_x_raw,
                        scale_y_raw,
                        var_index_base,
                        ..
                    },
                ) => {
                    assert_eq!(
                        (*scale_x_raw, *scale_y_raw, *var_index_base),
                        (0x2000, 0x4000, 17)
                    );
                }
                (
                    18,
                    PaintKind::ScaleAroundCenter {
                        scale_x_raw,
                        scale_y_raw,
                        center_x,
                        center_y,
                        ..
                    },
                ) => {
                    assert_eq!(
                        (*scale_x_raw, *scale_y_raw, *center_x, *center_y),
                        (0x2000, 0x4000, 10, 20)
                    );
                }
                (
                    19,
                    PaintKind::VarScaleAroundCenter {
                        scale_x_raw,
                        scale_y_raw,
                        center_x,
                        center_y,
                        var_index_base,
                        ..
                    },
                ) => {
                    assert_eq!(
                        (
                            *scale_x_raw,
                            *scale_y_raw,
                            *center_x,
                            *center_y,
                            *var_index_base
                        ),
                        (0x2000, 0x4000, 10, 20, 19)
                    );
                }
                (20, PaintKind::ScaleUniform { scale_raw, .. }) => assert_eq!(*scale_raw, 0x2000),
                (
                    21,
                    PaintKind::VarScaleUniform {
                        scale_raw,
                        var_index_base,
                        ..
                    },
                ) => {
                    assert_eq!((*scale_raw, *var_index_base), (0x2000, 21));
                }
                (
                    22,
                    PaintKind::ScaleUniformAroundCenter {
                        scale_raw,
                        center_x,
                        center_y,
                        ..
                    },
                ) => {
                    assert_eq!((*scale_raw, *center_x, *center_y), (0x2000, 10, 20));
                }
                (
                    23,
                    PaintKind::VarScaleUniformAroundCenter {
                        scale_raw,
                        center_x,
                        center_y,
                        var_index_base,
                        ..
                    },
                ) => {
                    assert_eq!(
                        (*scale_raw, *center_x, *center_y, *var_index_base),
                        (0x2000, 10, 20, 23)
                    );
                }
                (24, PaintKind::Rotate { angle_raw, .. }) => assert_eq!(*angle_raw, 0x2000),
                (
                    25,
                    PaintKind::VarRotate {
                        angle_raw,
                        var_index_base,
                        ..
                    },
                ) => {
                    assert_eq!((*angle_raw, *var_index_base), (0x2000, 25));
                }
                (
                    26,
                    PaintKind::RotateAroundCenter {
                        angle_raw,
                        center_x,
                        center_y,
                        ..
                    },
                ) => {
                    assert_eq!((*angle_raw, *center_x, *center_y), (0x2000, 10, 20));
                }
                (
                    27,
                    PaintKind::VarRotateAroundCenter {
                        angle_raw,
                        center_x,
                        center_y,
                        var_index_base,
                        ..
                    },
                ) => {
                    assert_eq!(
                        (*angle_raw, *center_x, *center_y, *var_index_base),
                        (0x2000, 10, 20, 27)
                    );
                }
                (
                    28,
                    PaintKind::Skew {
                        x_skew_angle_raw,
                        y_skew_angle_raw,
                        ..
                    },
                ) => {
                    assert_eq!((*x_skew_angle_raw, *y_skew_angle_raw), (0x1000, 0x2000));
                }
                (
                    29,
                    PaintKind::VarSkew {
                        x_skew_angle_raw,
                        y_skew_angle_raw,
                        var_index_base,
                        ..
                    },
                ) => {
                    assert_eq!(
                        (*x_skew_angle_raw, *y_skew_angle_raw, *var_index_base),
                        (0x1000, 0x2000, 29)
                    );
                }
                (
                    30,
                    PaintKind::SkewAroundCenter {
                        x_skew_angle_raw,
                        y_skew_angle_raw,
                        center_x,
                        center_y,
                        ..
                    },
                ) => {
                    assert_eq!(
                        (*x_skew_angle_raw, *y_skew_angle_raw, *center_x, *center_y),
                        (0x1000, 0x2000, 10, 20)
                    );
                }
                (
                    31,
                    PaintKind::VarSkewAroundCenter {
                        x_skew_angle_raw,
                        y_skew_angle_raw,
                        center_x,
                        center_y,
                        var_index_base,
                        ..
                    },
                ) => {
                    assert_eq!(
                        (
                            *x_skew_angle_raw,
                            *y_skew_angle_raw,
                            *center_x,
                            *center_y,
                            *var_index_base
                        ),
                        (0x1000, 0x2000, 10, 20, 31)
                    );
                }
                (format, kind) => panic!("unexpected paint {format}: {kind:?}"),
            }
        }

        // Format 32: composite resolves source and backdrop.
        match colr.paint_for_glyph(32).unwrap().unwrap().kind {
            PaintKind::Composite {
                source,
                composite_mode,
                backdrop,
            } => {
                assert_eq!(composite_mode, CompositeMode::Multiply);
                assert_eq!(composite_mode.raw(), 23);
                assert_eq!(
                    source.kind,
                    PaintKind::Solid {
                        palette_index: 9,
                        alpha_raw: 0x4000,
                    }
                );
                assert_eq!(
                    backdrop.kind,
                    PaintKind::Solid {
                        palette_index: 10,
                        alpha_raw: 0x4000,
                    }
                );
            }
            other => panic!("unexpected paint kind {other:?}"),
        }
    }

    #[test]
    fn parses_nested_paint_graphs() {
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1, 2]);
        // Glyph 1: Composite(source = Glyph(Transform(VarLinearGradient)),
        //                     backdrop = ColrGlyph(2)),
        // Glyph 2: PaintGlyph(2, Solid).
        let root = composite_paint(
            &mut v,
            3,
            |v| {
                glyph_paint(v, 42, |v| {
                    affine_transform(
                        v,
                        true,
                        &affine_bytes(0x10000, 0, 0, 0x10000, 0x4000, 0x8000, Some(5)),
                        |v| linear_gradient(v, true, [1, 2, 3, 4, 5, 6], 77),
                    )
                })
            },
            |v| colr_glyph_paint(v, 2),
        );
        let glyph2 = glyph_paint(&mut v, 7, |v| solid(v, 4, 0x2000));
        v.set_u32(fields[0], root - base_off);
        v.set_u32(fields[1], glyph2 - base_off);
        v.set_header(base_off, 0, 0, 0, 0);
        let colr = Colr::parse(&v.0).unwrap();

        let paint = colr.paint_for_glyph(1).unwrap().unwrap();
        let PaintKind::Composite {
            source,
            composite_mode,
            backdrop,
        } = &paint.kind
        else {
            panic!("expected composite, got {:?}", paint.kind);
        };
        assert_eq!(*composite_mode, CompositeMode::SrcOver);
        assert_eq!(paint.format, 32);
        assert_eq!(source.format, 10);
        assert_eq!(backdrop.format, 11);
        let PaintKind::Glyph {
            glyph_id,
            paint: inner,
        } = &source.kind
        else {
            panic!("expected glyph, got {:?}", source.kind);
        };
        assert_eq!(*glyph_id, 42);
        assert_eq!(inner.format, 13);
        let PaintKind::VarTransform {
            paint: inner,
            transform,
        } = &inner.kind
        else {
            panic!("expected var transform, got {:?}", inner.kind);
        };
        assert_eq!(transform.var_index_base, 5);
        assert_eq!(inner.format, 5);
        let PaintKind::VarLinearGradient {
            color_line,
            var_index_base,
            ..
        } = &inner.kind
        else {
            panic!("expected var linear gradient, got {:?}", inner.kind);
        };
        assert_eq!(*var_index_base, 77);
        assert_eq!(color_line.extend, Extend::Repeat);
        assert_eq!(color_line.color_stops.len(), 2);
        // backdrop ColrGlyph(2) resolved glyph 2's paint.
        let PaintKind::ColrGlyph {
            glyph_id,
            paint: glyph2_paint,
        } = &backdrop.kind
        else {
            panic!("expected colr glyph, got {:?}", backdrop.kind);
        };
        assert_eq!(*glyph_id, 2);
        assert_eq!(glyph2_paint.format, 10);
        let PaintKind::Glyph {
            glyph_id,
            paint: inner,
        } = &glyph2_paint.kind
        else {
            panic!("expected glyph, got {:?}", glyph2_paint.kind);
        };
        assert_eq!(*glyph_id, 7);
        assert_eq!(
            inner.kind,
            PaintKind::Solid {
                palette_index: 4,
                alpha_raw: 0x2000,
            }
        );
    }

    #[test]
    fn parses_clip_list_and_clip_boxes() {
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[5]);
        let (clip_off, clip_fields) = v.begin_clip_list(&[(1, 3), (4, 8), (9, 10)]);

        let box1 = v.pos();
        v.u8(1);
        v.i16(-10);
        v.i16(-20);
        v.i16(100);
        v.i16(200);
        let box2 = v.pos();
        v.u8(2);
        v.i16(0);
        v.i16(0);
        v.i16(50);
        v.i16(60);
        v.u32(77);
        v.set_u24(clip_fields[0], u32::try_from(box1).unwrap() - clip_off);
        v.set_u24(clip_fields[1], u32::try_from(box2).unwrap() - clip_off);

        let paint = solid(&mut v, 2, 0x4000);
        v.set_u32(fields[0], paint - base_off);
        v.set_header(base_off, 0, clip_off, 0, 0);
        let colr = Colr::parse(&v.0).unwrap();

        assert_eq!(colr.clip_list_offset, Some(clip_off));
        let clips = colr.clip_list().unwrap();
        assert_eq!(clips.format, 1);
        assert_eq!(clips.clips.len(), 3);
        assert_eq!(clips.clips[2].clip_box_offset, 0);
        assert_eq!(clips.clips[2].clip_box, None);
        assert_eq!(clips.clips[0].start_glyph_id, 1);
        assert_eq!(clips.clips[0].end_glyph_id, 3);
        assert_eq!(clips.clips[1].start_glyph_id, 4);
        assert_eq!(clips.clips[1].end_glyph_id, 8);

        let expected1 = ClipBox::Format1 {
            x_min: -10,
            y_min: -20,
            x_max: 100,
            y_max: 200,
        };
        let expected2 = ClipBox::Format2 {
            x_min: 0,
            y_min: 0,
            x_max: 50,
            y_max: 60,
            var_index_base: 77,
        };
        assert_eq!(clips.clips[0].clip_box, Some(expected1));
        assert_eq!(clips.clips[1].clip_box, Some(expected2));
        assert_eq!(colr.clip_box_for_glyph(1), Some(&expected1));
        assert_eq!(colr.clip_box_for_glyph(3), Some(&expected1));
        assert_eq!(colr.clip_box_for_glyph(4), Some(&expected2));
        assert_eq!(colr.clip_box_for_glyph(8), Some(&expected2));
        assert_eq!(colr.clip_box_for_glyph(0), None);
        assert_eq!(colr.clip_box_for_glyph(9), None);
        assert_eq!(colr.clip_box_for_glyph(11), None);
        assert_eq!(expected1.format(), 1);
        assert_eq!(expected1.bounds(), (-10, -20, 100, 200));
        assert_eq!(expected1.var_index_base(), None);
        assert_eq!(expected2.format(), 2);
        assert_eq!(expected2.bounds(), (0, 0, 50, 60));
        assert_eq!(expected2.var_index_base(), Some(77));
        // The base paint still resolves.
        assert_eq!(
            colr.paint_for_glyph(5).unwrap().unwrap().kind,
            PaintKind::Solid {
                palette_index: 2,
                alpha_raw: 0x4000,
            }
        );
    }

    fn paint_error(data: &[u8], glyph_id: u16) -> Error {
        Colr::parse(data)
            .unwrap()
            .paint_for_glyph(glyph_id)
            .expect("glyph has a paint record")
            .unwrap_err()
    }

    fn one_paint_v1(build: impl FnOnce(&mut V1) -> u32) -> Vec<u8> {
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1]);
        let paint = build(&mut v);
        v.set_u32(fields[0], paint - base_off);
        v.set_header(base_off, 0, 0, 0, 0);
        v.0
    }

    #[test]
    fn rejects_malformed_v1_tables() {
        // Truncated v1 header.
        let full = v1_header(0, 0, 0, 0, 0);
        let e = Colr::parse(&full[..33]).unwrap_err();
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: no implicit conversion from nil to integer"
        );
        let e = Colr::parse(&full[..18]).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: undefined method 'unpack1' for nil"
        );

        // v1 header offsets past the table end.
        let e = Colr::parse(&v1_header(1000, 0, 0, 0, 0)).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: BaseGlyphList offset 1000 is out of bounds"
        );
        let e = Colr::parse(&v1_header(0, 1000, 0, 0, 0)).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: LayerList offset 1000 is out of bounds"
        );
        let e = Colr::parse(&v1_header(0, 0, 1000, 0, 0)).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: ClipList offset 1000 is out of bounds"
        );
        let e = Colr::parse(&v1_header(0, 0, 0, 1000, 0)).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: varIndexMapOffset 1000 is out of bounds"
        );
        let e = Colr::parse(&v1_header(0, 0, 0, 0, 1000)).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: itemVariationStoreOffset 1000 is out of bounds"
        );

        // Truncated BaseGlyphList and LayerList arrays.
        let mut d = v1_header(34, 0, 0, 0, 0);
        d.extend(2u32.to_be_bytes());
        d.extend([0, 1, 0, 0, 0, 4]);
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: BaseGlyphList is truncated"
        );
        let mut d = v1_header(0, 34, 0, 0, 0);
        d.extend(2u32.to_be_bytes());
        d.extend(4u32.to_be_bytes());
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: LayerList is truncated"
        );

        // Bad ClipList format and truncated ClipList.
        let mut d = v1_header(0, 0, 34, 0, 0);
        d.extend([2, 0, 0, 0, 0]);
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: Unsupported ClipList format: 2 (only format 1 supported)"
        );
        let mut d = v1_header(0, 0, 34, 0, 0);
        d.extend([1, 0, 0, 0, 2]);
        d.extend([0, 1, 0, 2, 0, 0, 5]);
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: ClipList is truncated"
        );

        // Bad ClipBox format and out-of-bounds ClipBox offset.
        let mut d = v1_header(0, 0, 34, 0, 0);
        d.extend([1, 0, 0, 0, 1]);
        d.extend([0, 1, 0, 2, 0, 0, 12]); // ClipBox at 34 + 12 = 46
        d.extend([3, 0, 0, 0, 0, 0, 0, 0, 0]);
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: Unsupported ClipBox format: 3 (only formats 1 and 2 supported)"
        );
        let mut d = v1_header(0, 0, 34, 0, 0);
        d.extend([1, 0, 0, 0, 1]);
        d.extend([0, 1, 0, 2, 0, 0, 200]); // ClipBox at 34 + 200
        let e = Colr::parse(&d).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse COLR table: ClipBox offset 234 is out of bounds"
        );
    }

    #[test]
    fn rejects_malformed_paints() {
        // Unsupported paint format.
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(99);
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: Unsupported Paint format: 99 (only formats 1..=32 supported)"
        );

        // Paint offset past the table end.
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1]);
        v.set_u32(fields[0], 500);
        v.set_header(base_off, 0, 0, 0, 0);
        let e = paint_error(&v.0, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: Paint offset 534 is out of bounds"
        );

        // Zero base glyph paint offset.
        let mut v = V1::start();
        let (base_off, _fields) = v.begin_base_list(&[1]);
        v.set_header(base_off, 0, 0, 0, 0);
        let e = paint_error(&v.0, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: BaseGlyph paint offset for glyph 1 is zero"
        );

        // Truncated PaintSolid.
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(2);
            v.u8(0);
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: PaintSolid is truncated"
        );

        // Zero child paint offset.
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(10);
            v.u24(0);
            v.u16(5);
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: PaintGlyph paint offset is zero"
        );

        // PaintColrGlyph referencing a glyph with no base record.
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(11);
            v.u16(99);
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: PaintColrGlyph references glyph 99 with no base glyph paint record"
        );

        // PaintColrLayers with a missing LayerList.
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(1);
            v.u8(1);
            v.u32(0);
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: PaintColrLayers references a missing LayerList"
        );

        // PaintColrLayers layer index out of bounds.
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1]);
        let (layer_off, layer_fields) = v.begin_layer_list(1);
        let layers_paint = v.pos();
        v.u8(1);
        v.u8(2);
        v.u32(0);
        let layer_paint = solid(&mut v, 1, 0x4000);
        v.set_u32(layer_fields[0], layer_paint - layer_off);
        v.set_u32(fields[0], layers_paint as u32 - base_off);
        v.set_header(base_off, layer_off, 0, 0, 0);
        let e = paint_error(&v.0, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: PaintColrLayers layer index 1 is out of bounds"
        );

        // Zero LayerList paint offset.
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1]);
        let (layer_off, _layer_fields) = v.begin_layer_list(1);
        let layers_paint = v.pos();
        v.u8(1);
        v.u8(1);
        v.u32(0);
        v.set_u32(fields[0], layers_paint as u32 - base_off);
        v.set_header(base_off, layer_off, 0, 0, 0);
        let e = paint_error(&v.0, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: LayerList paint offset at index 0 is zero"
        );

        // Truncated ColorLine / zero ColorLine offset.
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(4);
            let field = v.u24(0);
            for c in 0..6i16 {
                v.i16(c);
            }
            let cl = v.pos();
            v.u8(0);
            v.u16(2); // claims two stops, no stop bytes
            v.set_u24(field, (cl - at) as u32);
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: ColorLine is truncated"
        );
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(4);
            v.u24(0);
            for c in 0..6i16 {
                v.i16(c);
            }
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: ColorLine offset is zero"
        );

        // Truncated transform and transform offset out of bounds.
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(12);
            let paint_field = v.u24(0);
            let tr_field = v.u24(0);
            let child = solid(v, 1, 0x4000);
            v.set_u24(paint_field, (child as usize - at) as u32);
            v.set_u24(tr_field, 3); // points inside the PaintTransform header
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: Affine2x3 is truncated"
        );
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(12);
            v.u24(4);
            v.u24(0);
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: PaintTransform transform offset is zero"
        );

        // Truncated composite header.
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(32);
            v.u24(8);
            v.u8(3);
            // backdrop offset missing
            at as u32
        });
        let e = paint_error(&d, 1);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: PaintComposite is truncated"
        );
    }

    #[test]
    fn rejects_cyclic_paint_graphs() {
        // Self-reference through PaintColrGlyph.
        let d = one_paint_v1(|v| {
            let at = v.pos();
            v.u8(11);
            v.u16(1);
            at as u32
        });
        let colr = Colr::parse(&d).unwrap();
        let paint_offset = colr.base_glyph_paint_record(1).unwrap().paint_offset;
        let base = colr.base_glyph_list_offset.unwrap();
        let abs = usize::try_from(base + paint_offset).unwrap();
        let e = colr.paint_for_glyph(1).unwrap().unwrap_err();
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(
            e.message,
            format!("Failed to parse COLR table: Cyclic paint reference at offset {abs}")
        );

        // Cycle through PaintColrLayers -> LayerList -> PaintColrGlyph.
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1]);
        let (layer_off, layer_fields) = v.begin_layer_list(1);
        let layers_paint = v.pos();
        v.u8(1);
        v.u8(1);
        v.u32(0);
        let colr_glyph = v.pos();
        v.u8(11);
        v.u16(1);
        v.set_u32(layer_fields[0], colr_glyph as u32 - layer_off);
        v.set_u32(fields[0], layers_paint as u32 - base_off);
        v.set_header(base_off, layer_off, 0, 0, 0);
        let colr = Colr::parse(&v.0).unwrap();
        let e = colr.paint_for_glyph(1).unwrap().unwrap_err();
        assert_eq!(
            e.message,
            format!("Failed to parse COLR table: Cyclic paint reference at offset {layers_paint}")
        );
    }

    #[test]
    fn rejects_excessive_paint_depth() {
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1]);
        let root = v.pos();
        for i in 0..70u16 {
            v.u8(10); // PaintGlyph
            v.u24(6); // child immediately after this 6-byte header
            v.u16(i);
        }
        let _solid = solid(&mut v, 1, 0x4000);
        v.set_u32(fields[0], root as u32 - base_off);
        v.set_header(base_off, 0, 0, 0, 0);
        let e = paint_error(&v.0, 1);
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: Paint nesting depth exceeds limit of 64"
        );
    }

    #[test]
    fn rejects_paint_graph_over_node_budget() {
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1]);
        let root = v.pos();
        // 16 composites whose source and backdrop both point at the next
        // composite: a DAG with 2^17 - 1 paint nodes.
        for _ in 0..16 {
            v.u8(32);
            v.u24(8);
            v.u8(3);
            v.u24(8);
        }
        let _solid = solid(&mut v, 1, 0x4000);
        v.set_u32(fields[0], root as u32 - base_off);
        v.set_header(base_off, 0, 0, 0, 0);
        let e = paint_error(&v.0, 1);
        assert_eq!(e.class, ErrorClass::CorruptedTable);
        assert_eq!(
            e.message,
            "Failed to parse COLR table: Paint graph exceeds node budget of 65536"
        );
    }

    #[test]
    fn v1_color_glyph_accessors_include_base_glyph_paint_records() {
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[4]);
        let paint = solid(&mut v, 1, 0x4000);
        v.set_u32(fields[0], paint - base_off);
        v.set_header(base_off, 0, 0, 0, 0);
        let colr = Colr::parse(&v.0).unwrap();
        assert!(colr.has_color_glyph(4));
        assert!(!colr.has_color_glyph(5));
        assert_eq!(colr.color_glyph_ids(), vec![4]);
        assert_eq!(colr.num_color_glyphs(), 1);
    }

    #[test]
    fn delta_set_index_map_parses_both_formats_and_clamps_to_the_last_entry() {
        // Format 0, entryFormat 0x01 (2 inner bits, 1-byte entries): (1,2) and (0,3).
        let mut v = V1::start();
        let at = v.pos();
        v.u8(0);
        v.u8(0x01);
        v.u16(2);
        v.u8((1 << 2) | 2);
        v.u8(3);
        v.set_header(0, 0, 0, at as u32, 0);
        let colr = Colr::parse(&v.0).unwrap();
        let map = colr.var_index_map().unwrap().unwrap();
        assert_eq!(map.format, 0);
        assert_eq!(map.entry_format, 1);
        assert_eq!(map.map_count, 2);
        assert_eq!(map.map(0), Some((1, 2)));
        assert_eq!(map.map(1), Some((0, 3)));
        assert_eq!(map.map(9), Some((0, 3))); // past mapCount -> last entry

        // Format 1, entryFormat 0x21 (2 inner bits, 3-byte entries): one entry (7, 1).
        let mut v = V1::start();
        let at = v.pos();
        v.u8(1);
        v.u8(0x21);
        v.u32(1);
        v.u24((7 << 2) | 1);
        v.set_header(0, 0, 0, at as u32, 0);
        let colr = Colr::parse(&v.0).unwrap();
        let map = colr.var_index_map().unwrap().unwrap();
        assert_eq!(map.format, 1);
        assert_eq!(map.map_count, 1);
        assert_eq!(map.map(0), Some((7, 1)));
        assert_eq!(map.map(100), Some((7, 1)));

        // An empty map has no entries.
        let mut v = V1::start();
        let at = v.pos();
        v.u8(0);
        v.u8(0);
        v.u16(0);
        v.set_header(0, 0, 0, at as u32, 0);
        let colr = Colr::parse(&v.0).unwrap();
        let map = colr.var_index_map().unwrap().unwrap();
        assert_eq!(map.map(0), None);
    }

    #[test]
    fn validate_references_reports_glyph_palette_and_order_issues() {
        let mut v = V1::start();
        // Descending base glyph IDs: 5 -> PaintGlyph(GID 9) over palette 7; 3 -> solid.
        let (base_off, fields) = v.begin_base_list(&[5, 3]);
        let gp = glyph_paint(&mut v, 9, |v| solid(v, 7, 0x4000));
        v.set_u32(fields[0], gp - base_off);
        let p3 = solid(&mut v, 1, 0x4000);
        v.set_u32(fields[1], p3 - base_off);
        v.set_header(base_off, 0, 0, 0, 0);
        let colr = Colr::parse(&v.0).unwrap();

        let issues = colr.validate_references(8, Some(4));
        let kinds: Vec<ColrIssueKind> = issues.iter().map(|i| i.kind).collect();
        assert!(kinds.contains(&ColrIssueKind::Order), "{issues:?}");
        assert!(kinds.contains(&ColrIssueKind::GlyphId), "{issues:?}");
        assert!(kinds.contains(&ColrIssueKind::PaletteIndex), "{issues:?}");
        assert!(
            issues
                .iter()
                .any(|i| i.message.contains("glyph 9 >= numGlyphs 8")),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.message.contains("palette index 7 >= numPaletteEntries 4")),
            "{issues:?}"
        );
        assert_eq!(ColrIssueKind::GlyphId.location(), "colr.glyph_id");
        assert_eq!(ColrIssueKind::PaletteIndex.location(), "colr.palette_index");
        assert_eq!(ColrIssueKind::VarIndex.location(), "colr.var_index");
        assert_eq!(ColrIssueKind::Paint.location(), "colr.paint");
        assert_eq!(ColrIssueKind::Clip.location(), "colr.clip");
        assert_eq!(ColrIssueKind::Order.location(), "colr.order");

        // With enough glyphs and palette entries only the ordering issue remains.
        let remaining = colr.validate_references(10, Some(8));
        assert_eq!(remaining.len(), 1, "{remaining:?}");
        assert_eq!(remaining[0].kind, ColrIssueKind::Order);
        // Without a CPAL table palette counts are not checked.
        assert!(
            colr.validate_references(10, None)
                .iter()
                .all(|i| i.kind != ColrIssueKind::PaletteIndex)
        );
    }

    #[test]
    fn validate_references_allows_the_foreground_colour_index() {
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1]);
        let p = var_solid(&mut v, 0xFFFF, 0x4000, 1);
        v.set_u32(fields[0], p - base_off);
        v.set_header(base_off, 0, 0, 0, 0);
        let colr = Colr::parse(&v.0).unwrap();
        assert!(colr.validate_references(2, Some(1)).is_empty());
    }

    #[test]
    fn validate_references_reports_var_index_overflow_and_clip_problems() {
        let mut v = V1::start();
        let (base_off, fields) = v.begin_base_list(&[1]);
        // PaintVarTransform with VarAffine2x3 varIndexBase 0xFFFFFFFE: six
        // fields overflow u32 at field 2.
        let p = affine_transform(
            &mut v,
            true,
            &affine_bytes(0, 0, 0, 0, 0, 0, Some(0xFFFF_FFFE)),
            |v| solid(v, 1, 0x4000),
        );
        v.set_u32(fields[0], p - base_off);
        let (clip_off, _clip_fields) = v.begin_clip_list(&[(1, 3), (2, 5), (9, 8)]);
        v.set_header(base_off, 0, clip_off, 0, 0);
        let colr = Colr::parse(&v.0).unwrap();
        let issues = colr.validate_references(10, Some(4));
        let kinds: Vec<ColrIssueKind> = issues.iter().map(|i| i.kind).collect();
        assert!(kinds.contains(&ColrIssueKind::VarIndex), "{issues:?}");
        assert!(kinds.contains(&ColrIssueKind::Clip), "{issues:?}");
        assert!(
            issues.iter().any(|i| i
                .message
                .contains("varIndexBase 4294967294 + 6 overflows u32")),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.message.contains("overlaps the previous range 1..3")),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.message.contains("9..8 is reversed")),
            "{issues:?}"
        );
    }
}
