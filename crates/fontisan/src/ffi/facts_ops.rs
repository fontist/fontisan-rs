//! Additive face-fact, instance-name, light-scan and text-shaping C ABI ops
//! (ABI 3; new op codes only, existing layouts and calls unchanged).
//!
//! * `OP_FACE_FACTS` (17) — the canonical face facts JSON of
//!   [`Font::face_facts_json`]: index, file format, names, traits, kind, group,
//!   line metrics, vertical em/ICF boxes, feature inventory, variation axes
//!   (raw 16.16), named instance count and coverage.
//! * `OP_INSTANCE_PSNAME` (18) — the Adobe TN #5902 PostScript name for an
//!   instance's axis coordinates (UTF-8; empty for a static font).
//! * `OP_SCAN_META` (19) — light table-directory scan of a font file (packed
//!   JSON rows, one per face).
//! * `OP_SHAPE_TEXT` (20) — text-level shaping (horizontal or vertical) over
//!   the glyph-run engine, JSON glyphs out.
//!
//! Errors reuse the existing surfaces: load failures are `READ_FAILED` with
//! the Ruby error JSON, malformed parameters `INVALID_ARGUMENT`, shaping
//! limit/table failures `CONVERT_FAILED`.

use super::read_ops::{failed, pack};
use super::{FfiError, FontisanStatus};
use crate::json::Json;
use crate::sfnt::{Font, Options, RangedFeature, ShapeContext, Tag};

fn load_font(data: &[u8], index: usize) -> Result<Font<'_>, FfiError> {
    Font::load(data, index, Options::default())
        .map_err(crate::t1::read_surface_if_type1)
        .map_err(|e| failed(&e))
}

/// User-space axis coordinates: `(axis tag, value in user units)`.
pub(crate) type Coords = Vec<([u8; 4], f32)>;

fn bad(message: impl Into<String>) -> FfiError {
    FfiError::new(FontisanStatus::InvalidArgument, message)
}

fn be32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// `OP_FACE_FACTS`: input = 16-byte prefix (u32 BE face index, 12 reserved)
/// followed by the font bytes (single sfnt, collection face, WOFF/WOFF2).
/// Payload: the canonical face facts JSON object of [`Font::face_facts_json`].
pub fn face_facts(input: &[u8]) -> Result<Vec<u8>, FfiError> {
    if input.len() < 16 {
        return Err(bad("input is shorter than the 16-byte parameter prefix"));
    }
    let index = be32_at(input, 0).unwrap_or(0) as usize;
    let font = load_font(&input[16..], index)?;
    Ok(font.face_facts_json().render().into_bytes())
}

/// Parse `u32 BE axis count N, N x (4-byte tag, i32 BE 16.16 user value)` and
/// return the coordinates with the remaining bytes.
pub(crate) fn parse_coords(input: &[u8]) -> Result<(Coords, &[u8]), FfiError> {
    let count = be32_at(input, 0).ok_or_else(|| bad("missing coordinate count"))? as usize;
    let bytes = count
        .checked_mul(8)
        .and_then(|b| b.checked_add(4))
        .ok_or_else(|| bad("coordinate count overflows"))?;
    let rest = input
        .get(4..bytes)
        .ok_or_else(|| bad("coordinate list is shorter than the count"))?;
    let coords: Coords = rest
        .chunks_exact(8)
        .map(|c| {
            let tag = [c[0], c[1], c[2], c[3]];
            let raw = i32::from_be_bytes([c[4], c[5], c[6], c[7]]);
            (tag, raw as f32 / 65536.0)
        })
        .collect();
    Ok((coords, &input[bytes..]))
}

/// `OP_INSTANCE_PSNAME`: input = `u32 BE face index, u32 BE coord count N,
/// N x (4-byte axis tag, i32 BE 16.16 user value)`, then the font bytes.
/// Payload: the UTF-8 PostScript name; empty payload when `None` (a static
/// font or the default point with no name).
pub fn instance_psname(input: &[u8]) -> Result<Vec<u8>, FfiError> {
    if input.len() < 8 {
        return Err(bad("input is shorter than the 8-byte parameter prefix"));
    }
    let index = be32_at(input, 0).unwrap_or(0) as usize;
    let (coords, font_bytes) = parse_coords(&input[4..])?;
    let font = load_font(font_bytes, index)?;
    Ok(font
        .instance_postscript_name(&coords)
        .unwrap_or_default()
        .into_bytes())
}

/// `OP_SCAN_META`: input = UTF-8 path of one font file. Payload: packed JSON
/// rows (`MetaFace::to_json`), one per face with an outline table.
pub fn scan_meta(input: &[u8]) -> Result<Vec<u8>, FfiError> {
    let path = std::str::from_utf8(input).map_err(|_| bad("path is not UTF-8"))?;
    let file = std::fs::File::open(path)
        .map_err(|e| super::read_ops::walk_failed(std::path::Path::new(path), &e))?;
    let faces = crate::scan::scan_meta_file(file);
    Ok(pack(&faces.iter().map(|f| f.to_json()).collect::<Vec<_>>()))
}

/// Parse the shared `OP_SHAPE_TEXT` payload after the optional face index:
/// `flags: u32, feature_count: u32, language_len: u32, map_mode: u32`,
/// `feature_count` x 16-byte features (`tag[4]`, `start u32`, `end u32`,
/// `enabled u32`), `language_len` UTF-8 language bytes, then the text.
pub(crate) struct ShapeParams<'a> {
    pub vertical: bool,
    pub unjoined: bool,
    pub features: Vec<RangedFeature>,
    pub language: Option<&'a str>,
    pub map_mode: u32,
    pub text: &'a str,
}

pub(crate) fn parse_shape_params(input: &[u8]) -> Result<ShapeParams<'_>, FfiError> {
    let flags = be32_at(input, 0).ok_or_else(|| bad("shape header is truncated"))?;
    let feature_count = be32_at(input, 4).ok_or_else(|| bad("shape header is truncated"))? as usize;
    let language_len = be32_at(input, 8).ok_or_else(|| bad("shape header is truncated"))? as usize;
    let map_mode = be32_at(input, 12).ok_or_else(|| bad("shape header is truncated"))?;
    if map_mode > 2 {
        return Err(bad(format!("unknown map mode {map_mode}")));
    }
    if flags & !3 != 0 {
        return Err(bad(format!("unknown shape flags {flags:#x}")));
    }
    let features_at = 16usize;
    let features_len = feature_count
        .checked_mul(16)
        .ok_or_else(|| bad("feature count overflows"))?;
    let lang_at = features_at
        .checked_add(features_len)
        .ok_or_else(|| bad("feature count overflows"))?;
    let text_at = lang_at
        .checked_add(language_len)
        .ok_or_else(|| bad("language length overflows"))?;
    let feature_bytes = input
        .get(features_at..lang_at)
        .ok_or_else(|| bad("feature list is shorter than the count"))?;
    let mut features = Vec::with_capacity(feature_count);
    for rec in feature_bytes.chunks_exact(16) {
        let tag: Tag = [rec[0], rec[1], rec[2], rec[3]];
        let start = u32::from_be_bytes([rec[4], rec[5], rec[6], rec[7]]);
        let end = u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]]);
        let enabled = u32::from_be_bytes([rec[12], rec[13], rec[14], rec[15]]);
        if enabled > 1 {
            return Err(bad("feature enabled flag must be 0 or 1"));
        }
        features.push(RangedFeature::new(tag, enabled == 1, start, end));
    }
    let language_bytes = input
        .get(lang_at..text_at)
        .ok_or_else(|| bad("language is shorter than its length"))?;
    let language = if language_len == 0 {
        None
    } else {
        Some(std::str::from_utf8(language_bytes).map_err(|_| bad("language is not UTF-8"))?)
    };
    let text_bytes = input
        .get(text_at..)
        .ok_or_else(|| bad("text is shorter than its offset"))?;
    let text = std::str::from_utf8(text_bytes).map_err(|_| bad("text is not UTF-8"))?;
    Ok(ShapeParams {
        vertical: flags & 1 != 0,
        unjoined: flags & 2 != 0,
        features,
        language,
        map_mode,
        text,
    })
}

pub(crate) fn shape_glyphs_json(
    font: &Font<'_>,
    params: &ShapeParams<'_>,
) -> Result<Vec<u8>, FfiError> {
    let context = ShapeContext {
        language: params.language,
        unjoined: params.unjoined,
        ..ShapeContext::default()
    };
    let shape_error = |e: crate::sfnt::ShapeError| {
        FfiError::new(FontisanStatus::ConvertFailed, e.to_string())
            .with_kind(crate::ErrorKind::Other)
    };
    let upper = |c: char| c.to_uppercase().next().unwrap_or(c);
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let identity = |c: char| c;
    let glyphs = match params.map_mode {
        1 => if params.vertical {
            font.shape_text_vertical(params.text, &params.features, upper, context)
        } else {
            font.shape_text(params.text, &params.features, upper, context)
        }
        .map_err(shape_error)?,
        2 => if params.vertical {
            font.shape_text_vertical(params.text, &params.features, lower, context)
        } else {
            font.shape_text(params.text, &params.features, lower, context)
        }
        .map_err(shape_error)?,
        _ => if params.vertical {
            font.shape_text_vertical(params.text, &params.features, identity, context)
        } else {
            font.shape_text(params.text, &params.features, identity, context)
        }
        .map_err(shape_error)?,
    };
    let rows: Vec<Json> = glyphs
        .iter()
        .map(|g| {
            Json::Obj(vec![
                ("gid", Json::from(g.gid)),
                ("cluster", Json::from(g.cluster)),
                ("x_advance", Json::from(g.x_advance)),
                ("y_advance", Json::from(g.y_advance)),
                ("x_offset", Json::from(g.x_offset)),
                ("y_offset", Json::from(g.y_offset)),
                ("rtl", Json::Bool(g.rtl)),
                ("safe_tatweel_before", Json::Bool(g.safe_tatweel_before)),
            ])
        })
        .collect();
    Ok(Json::Obj(vec![("glyphs", Json::Arr(rows))])
        .render()
        .into_bytes())
}

/// `OP_SHAPE_TEXT`: input = `u32 BE font length F, u32 BE face index`, `F`
/// font bytes (ttf/otf/ttc/otc/woff/woff2), then the shared shape parameters:
/// `flags: u32` (bit 0 vertical, bit 1 unjoined), `feature_count: u32`,
/// `language_len: u32`, `map_mode: u32` (0 identity, 1 uppercase, 2
/// lowercase), `feature_count` x 16-byte features (`tag[4]`, `start u32`,
/// `end u32`, `enabled u32` 0/1), `language_len` UTF-8 BCP 47 language bytes,
/// then the UTF-8 text. Payload: JSON
/// `{"glyphs":[{"gid","cluster","x_advance","y_advance","x_offset","y_offset",
/// "rtl","safe_tatweel_before"},...]}`.
pub fn shape_text(input: &[u8]) -> Result<Vec<u8>, FfiError> {
    let font_len = be32_at(input, 0).ok_or_else(|| bad("shape input is truncated"))? as usize;
    let index = be32_at(input, 4).ok_or_else(|| bad("shape input is truncated"))? as usize;
    let font_end = 8usize
        .checked_add(font_len)
        .ok_or_else(|| bad("font length overflows"))?;
    let font_bytes = input
        .get(8..font_end)
        .ok_or_else(|| bad("font bytes are shorter than the length"))?;
    let params = parse_shape_params(
        input
            .get(font_end..)
            .ok_or_else(|| bad("shape parameters are truncated"))?,
    )?;
    let font = load_font(font_bytes, index)?;
    shape_glyphs_json(&font, &params)
}
