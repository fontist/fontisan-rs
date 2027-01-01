//! Outlines (card 1d): the glyf/loca, CFF and CFF2 glyph byte ranges and the
//! per-glyph hashes the Ruby facade's `outline_hashes` / `outlines` report.
//!
//! A glyph's "outline" here is its raw byte range, not a drawn path: the glyf
//! slice located through loca, or the CharStrings INDEX entry. The selection
//! order, the edge cases and the error classes follow `Fontisan::Reference`
//! (`outline_data`), matching the glyf, CFF and CFF2 walks the facade uses.
mod cff;
mod cff2;

pub(crate) use cff2::cff2_hint_data;
mod charstring;
mod glyf;
mod points;

use super::error::{Error, ErrorClass};
use super::font::{Font, LoadingMode};
pub use cff::CffState;
pub(crate) use cff2::{
    RegionAxis as Cff2RegionAxis, VarStore as Cff2VarStore, parse_all as parse_cff2,
};
pub use points::{Contour, GlyphOutline, Point};
use sha2::{Digest, Sha256};

use crate::convert::ConvertError;
use crate::json::Json;

/// Parsed per-glyph outline hashes (the facade's `outline_hashes` row before
/// JSON rendering): the outline kind, or `None` when the font has no outline
/// data the loading mode exposes, and the SHA-256 of every glyph's bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineHashes {
    pub kind: Option<OutlineKind>,
    pub hashes: Vec<[u8; 32]>,
}

impl OutlineHashes {
    /// The canonical `{"kind": ..., "hashes": [...]}` JSON payload.
    pub fn to_json(&self) -> Json {
        let hashes = self.hashes.iter().map(|h| Json::Str(hex(h))).collect();
        Json::Obj(vec![
            (
                "kind",
                self.kind
                    .map_or(Json::Null, |k| Json::Str(k.as_str().to_string())),
            ),
            ("hashes", Json::Arr(hashes)),
        ])
    }
}

/// The facade's `outline_hashes` for face `index` of `input` (fontisan#192
/// gap 2): `{"kind": "glyf"|"cff"|"cff2"|null, "hashes": [hex, ...]}`, or the
/// facade's load error (the read ops' Ruby class + message surface).
pub fn outline_hashes(input: &[u8], index: usize) -> Result<Json, ConvertError> {
    let surface = |e: Error| ConvertError::new(e.class.ruby_name(), e.message.clone());
    let font = Font::load(input, index, super::Options::default())
        .map_err(crate::t1::read_surface_if_type1)
        .map_err(surface)?;
    outline_hashes_for(&font).map(|row| row.to_json())
}

/// [`outline_hashes`] over an already loaded font, so a handle reuses its
/// cached parse instead of reloading the source bytes.
pub fn outline_hashes_for(font: &Font<'_>) -> Result<OutlineHashes, ConvertError> {
    let surface = |e: Error| ConvertError::new(e.class.ruby_name(), e.message.clone());
    // Ruby's `outline_data` walks glyf, CFF or CFF2, in that order; walk
    // the same set so lazy loading and malformed CFF2 match the facade.
    let walks = (font.raw_table_data("glyf").is_some() && font.raw_table_data("loca").is_some())
        || font.raw_table_data("CFF ").is_some()
        || font.raw_table_data("CFF2").is_some();
    let Some(outlines) = walks
        .then(|| font.outlines())
        .transpose()
        .map_err(surface)?
        .flatten()
    else {
        return Ok(OutlineHashes {
            kind: None,
            hashes: Vec::new(),
        });
    };
    Ok(OutlineHashes {
        kind: Some(outlines.kind),
        hashes: outlines.hashes(),
    })
}

/// Which outline table family a font's glyphs come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlineKind {
    Glyf,
    Cff,
    Cff2,
}

impl OutlineKind {
    /// The facade's `kind` string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Glyf => "glyf",
            Self::Cff => "cff",
            Self::Cff2 => "cff2",
        }
    }
}

/// Every glyph's raw outline bytes, in glyph order, borrowed from the font.
#[derive(Clone, Debug)]
pub struct Outlines<'a> {
    pub kind: OutlineKind,
    pub glyphs: Vec<&'a [u8]>,
    /// Type 2 interpretation state for `OutlineKind::Cff`; `None` otherwise.
    pub cff: Option<cff::CffState<'a>>,
}

impl Outlines<'_> {
    pub fn count(&self) -> usize {
        self.glyphs.len()
    }

    /// Decodes one glyph's outline points in font units: glyf contours of
    /// on/off-curve points with composites resolved, or CFF/CFF2 Type 2
    /// charstrings interpreted into cubic contours. A glyph id out of range
    /// and a malformed glyph are `CorruptedTableError`s.
    pub fn decode_points(&self, glyph_id: usize) -> Result<Option<GlyphOutline>, Error> {
        match self.kind {
            OutlineKind::Glyf => points::decode_glyph(&self.glyphs, glyph_id, 0),
            OutlineKind::Cff | OutlineKind::Cff2 => {
                let state = self
                    .cff
                    .as_ref()
                    .ok_or_else(|| Error::new(ErrorClass::Unsupported, "cff state is absent"))?;
                let bytes = self.glyphs.get(glyph_id).ok_or_else(|| {
                    Error::new(ErrorClass::CorruptedTable, "glyph id is out of range")
                })?;
                charstring::decode_glyph(bytes, state, glyph_id)
            }
        }
    }

    /// Per-glyph TrueType hinting instructions (`SimpleGlyph#instructions` /
    /// `CompoundGlyph#instructions`): the simple glyph's instruction stream or
    /// the composite glyph's trailing instruction block. `Ok(vec![])` for an
    /// empty glyph or one with no instructions; errors are Ruby's glyf parse
    /// failures.
    pub fn glyf_instructions(&self, glyph_id: usize) -> Result<Vec<u8>, Error> {
        if self.kind != OutlineKind::Glyf {
            return Err(Error::new(
                ErrorClass::Unsupported,
                "glyf instructions exist only for glyf outlines",
            ));
        }
        let glyph = self.glyphs.get(glyph_id).ok_or_else(|| {
            Error::new(
                ErrorClass::CorruptedTable,
                format!("glyph id {glyph_id} is out of range"),
            )
        })?;
        if glyph.is_empty() {
            return Ok(Vec::new());
        }
        if glyph.len() < 10 {
            return Err(Error::new(
                ErrorClass::CorruptedTable,
                format!(
                    "Insufficient glyph data for glyph {glyph_id}: need at least 10 bytes, got {}",
                    glyph.len()
                ),
            ));
        }
        let num_contours = i16::from_be_bytes([glyph[0], glyph[1]]);
        if num_contours == -1 {
            Ok(self
                .glyf_composite(glyph_id)?
                .map(|c| c.instructions)
                .unwrap_or_default())
        } else if num_contours >= 0 {
            glyf::instructions(glyph, glyph_id)
        } else {
            Err(Error::new(
                ErrorClass::CorruptedTable,
                format!(
                    "Invalid numberOfContours for glyph {glyph_id}: {num_contours}. \
                     Must be >= 0 for simple glyphs or -1 for compound glyphs."
                ),
            ))
        }
    }

    /// The 10-byte `glyf` glyph header: contour count and bounding box.
    /// `Ok(None)` for an empty glyph (a loca range of zero bytes); `Err` for a
    /// glyph shorter than the header — Ruby's `Glyf#glyph_for` raises
    /// `CorruptedTableError` there. Non-glyf outlines refuse typed.
    pub fn glyf_header(&self, glyph_id: usize) -> Result<Option<GlyfHeader>, Error> {
        if self.kind != OutlineKind::Glyf {
            return Err(Error::new(
                ErrorClass::Unsupported,
                "glyf headers exist only for glyf outlines",
            ));
        }
        let glyph = self.glyphs.get(glyph_id).ok_or_else(|| {
            Error::new(
                ErrorClass::CorruptedTable,
                format!("glyph id {glyph_id} is out of range"),
            )
        })?;
        if glyph.is_empty() {
            return Ok(None);
        }
        if glyph.len() < 10 {
            return Err(Error::new(
                ErrorClass::CorruptedTable,
                format!(
                    "Insufficient glyph data for glyph {glyph_id}: need at least 10 bytes, got {}",
                    glyph.len()
                ),
            ));
        }
        let at = |o: usize| i16::from_be_bytes([glyph[o], glyph[o + 1]]);
        Ok(Some(GlyfHeader {
            num_contours: at(0),
            x_min: at(2),
            y_min: at(4),
            x_max: at(6),
            y_max: at(8),
        }))
    }

    /// The composite glyph at `glyph_id` (`Glyf#glyph_for` +
    /// `CompoundGlyph.parse`): `Ok(None)` for an empty glyph or a simple glyph
    /// (`numberOfContours >= 0`); the component list, transforms and optional
    /// instructions for a compound glyph. Errors are Ruby's
    /// `CorruptedTableError` messages.
    pub fn glyf_composite(&self, glyph_id: usize) -> Result<Option<GlyfComposite>, Error> {
        if self.kind != OutlineKind::Glyf {
            return Err(Error::new(
                ErrorClass::Unsupported,
                "glyf composites exist only for glyf outlines",
            ));
        }
        let glyph = self.glyphs.get(glyph_id).ok_or_else(|| {
            Error::new(
                ErrorClass::CorruptedTable,
                format!("glyph id {glyph_id} is out of range"),
            )
        })?;
        if glyph.is_empty() {
            return Ok(None);
        }
        if glyph.len() < 10 {
            return Err(Error::new(
                ErrorClass::CorruptedTable,
                format!(
                    "Insufficient glyph data for glyph {glyph_id}: need at least 10 bytes, got {}",
                    glyph.len()
                ),
            ));
        }
        let at = |o: usize| i16::from_be_bytes([glyph[o], glyph[o + 1]]);
        let num_contours = at(0);
        if num_contours >= 0 {
            return Ok(None);
        }
        if num_contours != -1 {
            return Err(Error::new(
                ErrorClass::CorruptedTable,
                format!(
                    "Invalid numberOfContours for glyph {glyph_id}: {num_contours}. \
                     Must be >= 0 for simple glyphs or -1 for compound glyphs."
                ),
            ));
        }
        let (x_min, y_min, x_max, y_max) = (at(2), at(4), at(6), at(8));
        let corrupted = |message: String| Error::new(ErrorClass::CorruptedTable, message);
        let mut pos = 10usize;
        let take = |pos: &mut usize, n: usize| -> Option<&[u8]> {
            let end = pos.checked_add(n)?;
            let s = glyph.get(*pos..end)?;
            *pos = end;
            Some(s)
        };
        let mut components = Vec::new();
        loop {
            let flags_data = take(&mut pos, 2).ok_or_else(|| {
                corrupted(format!(
                    "Insufficient component header data for compound glyph {glyph_id}"
                ))
            })?;
            let flags = u16::from_be_bytes([flags_data[0], flags_data[1]]);
            let (glyph_index, glyph_index_wide) = if flags & COMPONENT_GID_IS_24_BIT != 0 {
                let gid = take(&mut pos, 3).ok_or_else(|| {
                    corrupted(format!(
                        "Insufficient component header data for compound glyph {glyph_id}"
                    ))
                })?;
                let wide = (u32::from(gid[0]) << 16) | (u32::from(gid[1]) << 8) | u32::from(gid[2]);
                (wide as u16, wide)
            } else {
                let gid = take(&mut pos, 2).ok_or_else(|| {
                    corrupted(format!(
                        "Insufficient component header data for compound glyph {glyph_id}"
                    ))
                })?;
                let idx = u16::from_be_bytes([gid[0], gid[1]]);
                (idx, u32::from(idx))
            };
            let (arg1, arg2) = if flags & COMPONENT_ARG_1_AND_2_ARE_WORDS == 0 {
                let data = take(&mut pos, 2).ok_or_else(|| {
                    corrupted(format!(
                        "Insufficient argument data for compound glyph {glyph_id}"
                    ))
                })?;
                (i16::from(data[0] as i8), i16::from(data[1] as i8))
            } else {
                let data = take(&mut pos, 4).ok_or_else(|| {
                    corrupted(format!(
                        "Insufficient argument data for compound glyph {glyph_id}"
                    ))
                })?;
                (
                    i16::from_be_bytes([data[0], data[1]]),
                    i16::from_be_bytes([data[2], data[3]]),
                )
            };
            let f2dot14 =
                |b: &[u8]| -> f64 { f64::from(i16::from_be_bytes([b[0], b[1]])) / 16_384.0 };
            let (scale_x, scale_y, scale_01, scale_10) =
                if flags & COMPONENT_WE_HAVE_A_TWO_BY_TWO != 0 {
                    let data = take(&mut pos, 8).ok_or_else(|| {
                        corrupted(format!(
                            "Insufficient 2x2 matrix data for compound glyph {glyph_id}"
                        ))
                    })?;
                    let v = [
                        f2dot14(&data[0..2]),
                        f2dot14(&data[2..4]),
                        f2dot14(&data[4..6]),
                        f2dot14(&data[6..8]),
                    ];
                    (v[0], v[3], v[1], v[2])
                } else if flags & COMPONENT_WE_HAVE_AN_X_AND_Y_SCALE != 0 {
                    let data = take(&mut pos, 4).ok_or_else(|| {
                        corrupted(format!(
                            "Insufficient x,y scale data for compound glyph {glyph_id}"
                        ))
                    })?;
                    (f2dot14(&data[0..2]), f2dot14(&data[2..4]), 0.0, 0.0)
                } else if flags & COMPONENT_WE_HAVE_A_SCALE != 0 {
                    let data = take(&mut pos, 2).ok_or_else(|| {
                        corrupted(format!(
                            "Insufficient scale data for compound glyph {glyph_id}"
                        ))
                    })?;
                    let s = f2dot14(data);
                    (s, s, 0.0, 0.0)
                } else {
                    (1.0, 1.0, 0.0, 0.0)
                };
            components.push(GlyfComponent {
                flags,
                glyph_index,
                glyph_index_wide,
                arg1,
                arg2,
                scale_x,
                scale_y,
                scale_01,
                scale_10,
            });
            if flags & COMPONENT_MORE_COMPONENTS == 0 {
                break;
            }
        }
        let has_instructions = components
            .iter()
            .any(|c| c.flags & COMPONENT_WE_HAVE_INSTRUCTIONS != 0);
        let mut instruction_length = None;
        let mut instructions = Vec::new();
        if has_instructions {
            let length_data = take(&mut pos, 2).ok_or_else(|| {
                corrupted(format!(
                    "Insufficient instruction length data for compound glyph {glyph_id}"
                ))
            })?;
            let len = u16::from_be_bytes([length_data[0], length_data[1]]);
            instruction_length = Some(len);
            if len > 0 {
                instructions = take(&mut pos, usize::from(len))
                    .ok_or_else(|| {
                        corrupted(format!(
                            "Insufficient instruction data for compound glyph {glyph_id}"
                        ))
                    })?
                    .to_vec();
            }
        }
        if components.len() > 1
            && components
                .iter()
                .filter(|c| c.flags & COMPONENT_USE_MY_METRICS != 0)
                .count()
                > 1
        {
            return Err(corrupted(format!(
                "Compound glyph {glyph_id} has multiple components with USE_MY_METRICS flag"
            )));
        }
        for component in &components {
            if component.glyph_id() as usize == glyph_id {
                return Err(corrupted(format!(
                    "Circular reference: compound glyph {glyph_id} references itself"
                )));
            }
        }
        Ok(Some(GlyfComposite {
            x_min,
            y_min,
            x_max,
            y_max,
            components,
            instruction_length,
            instructions,
        }))
    }

    /// SHA-256 of each glyph's bytes (the empty glyph hashes the empty string).
    pub fn hashes(&self) -> Vec<[u8; 32]> {
        self.glyphs
            .iter()
            .map(|g| Sha256::digest(g).into())
            .collect()
    }

    /// SHA-256 over the concatenated 32-byte per-glyph hashes.
    pub fn digest(&self) -> [u8; 32] {
        self.digest_with(&mut GlyphDigests::default())
    }

    /// [`Self::digest`] through `cache`, so glyph data shared between faces of a
    /// collection (same location in the file) is hashed once.
    pub fn digest_with(&self, cache: &mut GlyphDigests) -> [u8; 32] {
        let mut h = Sha256::new();
        for g in &self.glyphs {
            h.update(cache.hash(g));
        }
        h.finalize().into()
    }
}

/// Slice `glyf` into per-glyph ranges using `loca`, exactly as Ruby's
/// `Tables::Glyf#glyph_for` does (short loca offsets scaled by 2, a range
/// running past the table cut short). The hint-loss policy uses this to walk
/// glyphs without a loaded [`Font`].
pub(crate) fn glyf_slices<'a>(
    glyf: &'a [u8],
    loca: &[u8],
    index_to_loc_format: i16,
    num_glyphs: u16,
) -> Result<Vec<&'a [u8]>, Error> {
    glyf::glyphs(glyf, loca, index_to_loc_format, num_glyphs)
}

/// The 10-byte `glyf` glyph header (`numberOfContours`, bounding box).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyfHeader {
    pub num_contours: i16,
    pub x_min: i16,
    pub y_min: i16,
    pub x_max: i16,
    pub y_max: i16,
}

/// Component flag: arguments are 16-bit (else 8-bit).
pub const COMPONENT_ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
/// Component flag: arguments are x,y offsets (else point indices).
pub const COMPONENT_ARGS_ARE_XY_VALUES: u16 = 0x0002;
/// Component flag: uniform F2DOT14 scale follows.
pub const COMPONENT_WE_HAVE_A_SCALE: u16 = 0x0008;
/// Component flag: more components follow.
pub const COMPONENT_MORE_COMPONENTS: u16 = 0x0020;
/// Component flag: separate x and y F2DOT14 scales follow.
pub const COMPONENT_WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
/// Component flag: a 2x2 F2DOT14 matrix follows.
pub const COMPONENT_WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;
/// Component flag: instructions follow the components.
pub const COMPONENT_WE_HAVE_INSTRUCTIONS: u16 = 0x0100;
/// Component flag: use this component's metrics.
pub const COMPONENT_USE_MY_METRICS: u16 = 0x0200;
/// Component flag: outlines overlap.
pub const COMPONENT_OVERLAP_COMPOUND: u16 = 0x0400;
/// Component flag: the component glyph id is 24-bit (ISO/IEC 14496-22:2026).
pub const COMPONENT_GID_IS_24_BIT: u16 = 0x2000;

/// One component of a composite `glyf` glyph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyfComponent {
    pub flags: u16,
    /// Low 16 bits of the component glyph id (the legacy field's width; the
    /// full id on a 5th-edition `GID_IS_24_BIT` component is
    /// [`Self::glyph_id`]).
    pub glyph_index: u16,
    /// The full component glyph id: 24-bit when `GID_IS_24_BIT` is set.
    pub glyph_index_wide: u32,
    pub arg1: i16,
    pub arg2: i16,
    pub scale_x: f64,
    pub scale_y: f64,
    pub scale_01: f64,
    pub scale_10: f64,
}

impl GlyfComponent {
    /// The full component glyph id (24-bit for a `GID_IS_24_BIT` component).
    pub fn glyph_id(&self) -> u32 {
        self.glyph_index_wide
    }

    pub fn args_are_xy(&self) -> bool {
        self.flags & COMPONENT_ARGS_ARE_XY_VALUES != 0
    }

    pub fn use_my_metrics(&self) -> bool {
        self.flags & COMPONENT_USE_MY_METRICS != 0
    }

    pub fn has_scale(&self) -> bool {
        self.flags & COMPONENT_WE_HAVE_A_SCALE != 0
    }

    pub fn has_xy_scale(&self) -> bool {
        self.flags & COMPONENT_WE_HAVE_AN_X_AND_Y_SCALE != 0
    }

    pub fn has_2x2(&self) -> bool {
        self.flags & COMPONENT_WE_HAVE_A_TWO_BY_TWO != 0
    }

    pub fn overlap(&self) -> bool {
        self.flags & COMPONENT_OVERLAP_COMPOUND != 0
    }

    /// `[a, b, c, d, e, f]` for `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
    pub fn transformation_matrix(&self) -> [f64; 6] {
        if self.has_2x2() {
            [
                self.scale_x,
                self.scale_01,
                self.scale_10,
                self.scale_y,
                f64::from(self.arg1),
                f64::from(self.arg2),
            ]
        } else if self.has_xy_scale() {
            [
                self.scale_x,
                0.0,
                0.0,
                self.scale_y,
                f64::from(self.arg1),
                f64::from(self.arg2),
            ]
        } else if self.has_scale() {
            [
                self.scale_x,
                0.0,
                0.0,
                self.scale_x,
                f64::from(self.arg1),
                f64::from(self.arg2),
            ]
        } else {
            [
                1.0,
                0.0,
                0.0,
                1.0,
                f64::from(self.arg1),
                f64::from(self.arg2),
            ]
        }
    }
}

/// A composite `glyf` glyph (`numberOfContours == -1`): bounding box,
/// components and optional instructions.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyfComposite {
    pub x_min: i16,
    pub y_min: i16,
    pub x_max: i16,
    pub y_max: i16,
    pub components: Vec<GlyfComponent>,
    pub instruction_length: Option<u16>,
    pub instructions: Vec<u8>,
}

/// Per-glyph SHA-256 memoised by the glyph's location in the input buffer.
#[derive(Default)]
pub struct GlyphDigests(std::collections::HashMap<(usize, usize), [u8; 32]>);

impl GlyphDigests {
    fn hash(&mut self, glyph: &[u8]) -> [u8; 32] {
        // Every glyph slice borrows from the one input buffer, so address+length
        // identifies its bytes. Empty glyphs all hash the empty string.
        if glyph.is_empty() {
            return Sha256::digest(glyph).into();
        }
        *self
            .0
            .entry((glyph.as_ptr() as usize, glyph.len()))
            .or_insert_with(|| Sha256::digest(glyph).into())
    }
}

/// The facade's `outlines` entry: `kind`, `count`, `digest`, and the error class
/// name when the outline read raised (`kind` is then nil and `count` 0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineSummary {
    pub kind: Option<OutlineKind>,
    pub count: usize,
    /// Lowercase hex, or `None` when there is no outline data.
    pub digest: Option<String>,
    pub error: Option<ErrorClass>,
}

fn hex(b: &[u8]) -> String {
    use std::fmt::Write;
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

impl Font<'_> {
    /// The font's glyph outlines, or `Ok(None)` when it has none the loading
    /// mode lets us read. glyf+loca win over CFF, which wins over CFF2 (the
    /// facade's order). A malformed table is an `Err` shaped like Ruby's.
    pub fn outlines(&self) -> Result<Option<Outlines<'_>>, Error> {
        // ISO/IEC 14496-22:2026: GLYF/LOCA are selected as a pair; a present
        // GLYF never falls back to the legacy loca offsets.
        if self.has_table("GLYF") && self.mode() != LoadingMode::Metadata {
            let Some(glyf) = self.raw_table_data("GLYF") else {
                return Err(Error::new(
                    ErrorClass::CorruptedTable,
                    "GLYF is present but unreadable",
                ));
            };
            let loca = self.raw_table_data("LOCA").ok_or_else(|| {
                Error::new(
                    ErrorClass::CorruptedTable,
                    "GLYF is present without LOCA; the extended outline tables are selected as a pair",
                )
            })?;
            let head = self
                .head()?
                .ok_or_else(|| Error::new(ErrorClass::NoMethod, "undefined method for nil"))?;
            let num_glyphs = match self.maxp_profile()? {
                Some(m) => m.num_glyphs,
                None => super::edition5::extended::loca_glyph_count(loca, head.index_to_loc_format)
                    .unwrap_or(0),
            };
            let glyphs = super::edition5::extended::glyf_ranges(
                glyf,
                loca,
                head.index_to_loc_format,
                num_glyphs,
            )?;
            return Ok(Some(Outlines {
                kind: OutlineKind::Glyf,
                glyphs,
                cff: None,
            }));
        }
        let glyf = self.raw_table_data("glyf");
        let loca = self.raw_table_data("loca");
        if let (Some(glyf), Some(loca)) = (glyf, loca) {
            let head = self
                .head()?
                .ok_or_else(|| Error::new(ErrorClass::NoMethod, "undefined method for nil"))?;
            let maxp = self
                .maxp()?
                .ok_or_else(|| Error::new(ErrorClass::NoMethod, "undefined method for nil"))?;
            let glyphs = glyf::glyphs(glyf, loca, head.index_to_loc_format, maxp.num_glyphs)?;
            return Ok(Some(Outlines {
                kind: OutlineKind::Glyf,
                glyphs,
                cff: None,
            }));
        }
        if let Some(data) = self.raw_table_data("CFF ") {
            let (glyphs, cff) = cff::parse_all(data).map_err(cff::wrapped)?;
            return Ok(Some(Outlines {
                kind: OutlineKind::Cff,
                glyphs,
                cff: Some(cff),
            }));
        }
        if let Some(data) = self.raw_table_data("CFF2") {
            let (glyphs, state) = cff2::parse_all(data)?;
            return Ok(Some(Outlines {
                kind: OutlineKind::Cff2,
                glyphs,
                cff: Some(state),
            }));
        }
        Ok(None)
    }

    /// `outline_summary`: never fails, a read error becomes `error`.
    pub fn outline_summary(&self) -> OutlineSummary {
        self.outline_summary_with(&mut GlyphDigests::default())
    }

    /// [`Self::outline_summary`] sharing glyph digests across faces of one read.
    pub fn outline_summary_with(&self, cache: &mut GlyphDigests) -> OutlineSummary {
        match self.outlines() {
            Ok(Some(o)) => OutlineSummary {
                kind: Some(o.kind),
                count: o.count(),
                digest: Some(hex(&o.digest_with(cache))),
                error: None,
            },
            Ok(None) => OutlineSummary {
                kind: None,
                count: 0,
                digest: None,
                error: None,
            },
            Err(e) => OutlineSummary {
                kind: None,
                count: 0,
                digest: None,
                error: Some(e.class),
            },
        }
    }
}

impl Font<'_> {
    /// The audit's `ot_cff` view of `font.table("CFF ")`: the CharStrings INDEX
    /// count, or `Ok(None)` when the table is absent/unreadable. A malformed
    /// table is the `Err` Ruby's `Tables::Cff.read` raises; a CharStrings INDEX
    /// that fails to parse counts as 0 (Ruby rescues it in `glyph_count_from_cff`).
    pub fn cff_charstring_count(&self) -> Result<Option<usize>, Error> {
        let Some(Some(data)) = self.available("CFF ")? else {
            return Ok(None);
        };
        match cff::glyphs(data) {
            Ok(g) => Ok(Some(g.len())),
            Err(e)
                if e.class == ErrorClass::CorruptedTable
                    && e.message.starts_with("Failed to parse CharStrings INDEX") =>
            {
                Ok(Some(0))
            }
            Err(e) => Err(e),
        }
    }

    /// The audit's `ot_cff` view of `font.table("CFF2")`: the CharStrings
    /// INDEX count, or `Ok(None)` when the table is absent/unreadable. A
    /// malformed table is the `Err` Ruby's `Tables::Cff2.read` raises.
    pub fn cff2_charstring_count(&self) -> Result<Option<usize>, Error> {
        let Some(Some(data)) = self.available("CFF2")? else {
            return Ok(None);
        };
        cff2::glyphs(data).map(|g| Some(g.len()))
    }

    /// `font.table("CFF2").private_dict(font_index)`: the first Font DICT's
    /// Private DICT operators, or `Ok(None)` when absent. A malformed table
    /// is the `Err` Ruby's `font.table("CFF2")` raises.
    pub fn cff2_private_dict(
        &self,
        font_index: usize,
    ) -> Result<Option<super::cff::CffDict>, Error> {
        let Some(Some(data)) = self.available("CFF2")? else {
            return Ok(None);
        };
        Ok(cff2::private_dict(data, font_index)?.map(super::cff::CffDict::from_cff2_ops))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_glyphs_hash_once_and_the_digest_is_unchanged() {
        let buf: Vec<u8> = (0..64u8).collect();
        let glyphs = |idx: &[(usize, usize)]| Outlines {
            kind: OutlineKind::Cff,
            glyphs: idx.iter().map(|&(a, b)| &buf[a..b]).collect(),
            cff: None,
        };
        // Two "faces" sharing glyph locations 0..10 and 10..30, one distinct each.
        let a = glyphs(&[(0, 10), (10, 30), (30, 40), (5, 5)]);
        let b = glyphs(&[(0, 10), (10, 30), (40, 64), (5, 5)]);
        let mut cache = GlyphDigests::default();
        let (da, db) = (a.digest_with(&mut cache), b.digest_with(&mut cache));
        assert_eq!(da, a.digest());
        assert_eq!(db, b.digest());
        assert_ne!(da, db);
        // 5 distinct non-empty locations; the empty glyph is never cached.
        assert_eq!(cache.0.len(), 4);
    }

    #[test]
    fn parses_a_compound_glyph_with_scale_and_instructions() {
        let mut g = Vec::new();
        g.extend((-1i16).to_be_bytes());
        for v in [10i16, 20, 30, 40] {
            g.extend(v.to_be_bytes());
        }
        // component 1: words + xy + scale + more components + instructions
        let f1 = 0x0001u16 | 0x0002 | 0x0008 | 0x0020 | 0x0100;
        g.extend(f1.to_be_bytes());
        g.extend(1u16.to_be_bytes());
        g.extend(100i16.to_be_bytes());
        g.extend((-50i16).to_be_bytes());
        g.extend(8192i16.to_be_bytes()); // F2DOT14 0.5
        // component 2: words + xy, no transform, last
        g.extend(0x0003u16.to_be_bytes());
        g.extend(2u16.to_be_bytes());
        g.extend(10i16.to_be_bytes());
        g.extend(20i16.to_be_bytes());
        // instructions: length 2, bytes AA BB
        g.extend(2u16.to_be_bytes());
        g.extend([0xAA, 0xBB]);
        let glyphs = vec![&g[..]];
        let o = Outlines {
            kind: OutlineKind::Glyf,
            glyphs,
            cff: None,
        };
        let c = o.glyf_composite(0).unwrap().unwrap();
        assert_eq!((c.x_min, c.y_min, c.x_max, c.y_max), (10, 20, 30, 40));
        assert_eq!(c.components.len(), 2);
        let first = c.components[0];
        assert_eq!((first.glyph_index, first.arg1, first.arg2), (1, 100, -50));
        assert!(first.args_are_xy() && first.has_scale() && !first.has_2x2());
        assert_eq!((first.scale_x, first.scale_y), (0.5, 0.5));
        let second = c.components[1];
        assert_eq!((second.glyph_index, second.arg1, second.arg2), (2, 10, 20));
        assert_eq!((second.scale_x, second.scale_y), (1.0, 1.0));
        assert_eq!(c.instruction_length, Some(2));
        assert_eq!(c.instructions, vec![0xAA, 0xBB]);
    }

    #[test]
    fn compound_errors_mirror_ruby_messages() {
        let mut g = Vec::new();
        g.extend((-2i16).to_be_bytes());
        g.extend([0u8; 8]);
        let glyphs = vec![&g[..]];
        let o = Outlines {
            kind: OutlineKind::Glyf,
            glyphs,
            cff: None,
        };
        let e = o.glyf_composite(0).unwrap_err();
        assert_eq!(
            e.message,
            "Invalid numberOfContours for glyph 0: -2. Must be >= 0 for simple glyphs or -1 for compound glyphs."
        );

        // A compound glyph whose only component points at itself.
        let mut g = Vec::new();
        g.extend((-1i16).to_be_bytes());
        g.extend([0u8; 8]);
        g.extend(0x0003u16.to_be_bytes());
        g.extend(0u16.to_be_bytes());
        g.extend([0, 1, 0, 2]);
        let glyphs = vec![&g[..]];
        let o = Outlines {
            kind: OutlineKind::Glyf,
            glyphs,
            cff: None,
        };
        let e = o.glyf_composite(0).unwrap_err();
        assert_eq!(
            e.message,
            "Circular reference: compound glyph 0 references itself"
        );

        // A simple glyph is not a composite.
        let mut g = [0u8; 10];
        g[0..2].copy_from_slice(&0i16.to_be_bytes());
        let simple = vec![&g[..]];
        let o = Outlines {
            kind: OutlineKind::Glyf,
            glyphs: simple,
            cff: None,
        };
        assert!(o.glyf_composite(0).unwrap().is_none());
    }
}
