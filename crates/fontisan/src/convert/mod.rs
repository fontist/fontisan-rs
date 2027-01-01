//! Format conversion and collection-member extract (card 1h-writer).
//!
//! Scope: static fonts. woff/woff2 to a same-flavour ttf/otf (through the
//! Ruby `FontWriter` port), every static source to woff, and `UnpackCommand`
//! style member extract. Collections (1h-coll) are
//! typed [`ConvertError`]s with class `fontisan::Unsupported`.

mod collection;
mod extract;
mod outline_o2t;
mod outline_t2o;
mod svg;
mod t1_from_glyf;
mod t1_from_sfnt;
mod t1write;
mod type1_to_sfnt;
mod variation;
mod woff1;
mod writer;
mod zlib_deflate;

pub mod woff2;

use std::fmt;

use crate::audit::Severity;
use crate::sfnt::{self, Format};

pub(crate) use collection::first_face;
pub(crate) use collection::member_tables;
pub use extract::{Extracted, extract};
pub use writer::write_font;
pub(crate) use writer::write_font_alphabetical;

/// Ruby `Fontisan::Error` as it surfaces from `Fontisan.convert`.
pub const ERROR_CLASS: &str = "Fontisan::Error";
/// Ruby `Fontisan::HintLossError`, raised by the strict hint-loss policy.
pub const HINT_LOSS_ERROR_CLASS: &str = "Fontisan::HintLossError";
/// Not a Ruby class: this card cannot produce the output.
pub const UNSUPPORTED_CLASS: &str = "fontisan::Unsupported";

/// A conversion failure: Ruby class name plus message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertError {
    pub class: &'static str,
    pub message: String,
}

impl ConvertError {
    /// The machine-readable kind; switch on this, not on the message.
    pub fn kind(&self) -> crate::ErrorKind {
        crate::ErrorKind::from_class(self.class)
    }
    pub(crate) fn new(class: &'static str, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
        }
    }
    pub(crate) fn transform(message: impl AsRef<str>) -> Self {
        Self::new(
            ERROR_CLASS,
            format!(
                "Conversion failed: Transformation failed: {}",
                message.as_ref()
            ),
        )
    }
}

impl fmt::Display for ConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.class, self.message)
    }
}

impl std::error::Error for ConvertError {}

/// Ruby `OutlineConverter`'s `hint_loss` policy for cross-outline conversion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HintLoss {
    /// Print `Warning: ...` to stderr (Ruby's default `warn`).
    #[default]
    Warn,
    /// Raise `Fontisan::HintLossError` when source hints would be lost.
    Error,
    /// Convert silently.
    Ignore,
}

impl HintLoss {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "warn" => Some(Self::Warn),
            "error" => Some(Self::Error),
            "ignore" => Some(Self::Ignore),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Ignore => "ignore",
        }
    }
}

/// Conversion options (the Rust surface of Ruby's `OutlineConverter` options).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConvertOptions {
    pub hint_loss: HintLoss,
}

/// Target format. Codes are the C ABI codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Ttf = 0,
    Otf = 1,
    Woff = 2,
    Woff2 = 3,
    /// Collection targets (card 1h-coll): `format:ttc` and `format:otc`.
    Ttc = 4,
    Otc = 5,
    /// SVG font text (#192 gap 3): `format:svg` for single fonts.
    Svg = 6,
    /// Type 1 (PFB) (#192 gap 4, stage 2): `format:type1` for sfnt sources.
    Type1 = 7,
    /// Apple dfont (#192): `format:dfont` for collection sources; a single
    /// font raises Ruby's `Unsupported output format: dfont`.
    Dfont = 8,
}

impl Target {
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Ttf),
            1 => Some(Self::Otf),
            2 => Some(Self::Woff),
            3 => Some(Self::Woff2),
            4 => Some(Self::Ttc),
            5 => Some(Self::Otc),
            6 => Some(Self::Svg),
            7 => Some(Self::Type1),
            8 => Some(Self::Dfont),
            _ => None,
        }
    }
}

/// An sfnt's tables in directory order (a repeated tag keeps its first
/// position and its last data, like a Ruby hash).
pub type Tables = Vec<([u8; 4], Vec<u8>)>;

/// Strict directory read, as Ruby's convert, instance, audit and read paths behave:
/// a table running past the end of the file rejects the font.
pub(crate) fn tables_of(sfnt: &[u8]) -> Result<(u32, Tables), ConvertError> {
    tables_of_with(sfnt, false)
}

/// Lenient directory read, as Ruby's subsetter loads a font: each table is read with
/// `io.seek(off); io.read(len)`, so a length past the end of the file is clamped and a
/// non-empty read at or past the end is nil (an absent table). Only the subset path
/// tolerates this; every other Ruby reader raises.
pub(crate) fn tables_of_lenient(sfnt: &[u8]) -> Result<(u32, Tables), ConvertError> {
    tables_of_with(sfnt, true)
}

fn tables_of_with(sfnt: &[u8], lenient: bool) -> Result<(u32, Tables), ConvertError> {
    let bad = || ConvertError::transform("invalid sfnt table directory");
    let hdr = sfnt.get(..12).ok_or_else(bad)?;
    let version = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let n = usize::from(u16::from_be_bytes([hdr[4], hdr[5]]));
    let mut out: Tables = Vec::with_capacity(n);
    for i in 0..n {
        let e = sfnt.get(12 + i * 16..28 + i * 16).ok_or_else(bad)?;
        let tag = [e[0], e[1], e[2], e[3]];
        let off = u32::from_be_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let len = u32::from_be_bytes([e[12], e[13], e[14], e[15]]) as usize;
        let data = if lenient {
            if len > 0 && off >= sfnt.len() {
                None
            } else {
                Some(sfnt[off.min(sfnt.len())..off.saturating_add(len).min(sfnt.len())].to_vec())
            }
        } else {
            let end = off.checked_add(len).ok_or_else(bad)?;
            Some(sfnt.get(off..end).ok_or_else(bad)?.to_vec())
        };
        match (out.iter().position(|(t, _)| *t == tag), data) {
            (Some(i), Some(d)) => out[i].1 = d,
            (Some(i), None) => {
                out.remove(i);
            }
            (None, Some(d)) => out.push((tag, d)),
            (None, None) => {}
        }
    }
    Ok((version, out))
}

fn has(tables: &Tables, tag: &[u8; 4]) -> bool {
    tables.iter().any(|(t, _)| t == tag)
}

/// Ruby's error for `Reference.convert(single_font, to: :ttc/:otc/:dfont)`,
/// from `TransformationPipeline#convert_format` + `FormatConverter` +
/// `OutputWriter`: a target whose outline family matches the source's (or
/// `dfont`, which the pipeline passes straight to the writer) fails in
/// `OutputWriter#write` with `Unsupported output format`; a cross-outline
/// pair fails in `FormatConverter#validate_conversion_supported!` listing the
/// source format's supported targets in conversion_matrix order.
fn single_to_collection_error(tables: &Tables, target: Target) -> ConvertError {
    let target_name = match target {
        Target::Ttc => "ttc",
        Target::Otc => "otc",
        Target::Dfont => "dfont",
        _ => unreachable!("single_to_collection_error: not a collection target"),
    };
    // `needs_outline_conversion?` maps ttc -> :glyf, otc -> :cff, dfont ->
    // nil and picks the source outline with `tables.key?("glyf") ? :glyf :
    // :cff`.
    let source_glyf = has(tables, b"glyf") || has(tables, b"GLYF");
    let no_outline_conversion = match target {
        Target::Ttc => source_glyf,
        Target::Otc => !source_glyf,
        Target::Dfont => true,
        _ => unreachable!(),
    };
    if no_outline_conversion {
        return ConvertError::transform(format!("Unsupported output format: {target_name}"));
    }
    // FormatConverter#detect_format checks CFF/CFF2 before glyf.
    let source_format = if has(tables, b"CFF ") || has(tables, b"CFF2") {
        "otf"
    } else if source_glyf {
        "ttf"
    } else {
        return ConvertError::transform(
            "Cannot detect font format: missing both CFF and glyf tables",
        );
    };
    let available = if source_format == "otf" {
        "otf, ttf, type1, woff2, woff, svg"
    } else {
        "ttf, otf, type1, woff2, woff, svg"
    };
    ConvertError::transform(format!(
        "Conversion from {source_format} to {target_name} is not supported. \
         Available targets for {source_format}: {available}"
    ))
}

/// Ruby's `OutlineConverter#validate_source_tables`: `head`, `hhea`, `maxp`, in that order.
fn require_core_tables(tables: &Tables) -> Result<(), ConvertError> {
    for tag in [b"head", b"hhea", b"maxp"] {
        let extended: &[u8; 4] = match tag {
            b"hhea" => b"HHEA",
            b"maxp" => b"MAXP",
            _ => b"HEAD",
        };
        if !has(tables, tag) && !has(tables, extended) {
            return Err(ConvertError::transform(format!(
                "Font missing required {} table",
                String::from_utf8_lossy(tag)
            )));
        }
    }
    Ok(())
}

/// Ruby's `Pipeline::TransformationPipeline#validate_output`: `Fontisan.validate`
/// over the written output with the `production` profile. `Ok(Some(text))` is
/// the `Output validation failed: <error messages joined by ", ">` error,
/// `Ok(None)` a passing output, `Err(text)` a load/profile failure.
fn output_validation_failure(tables: &Tables, version: u32) -> Result<Option<String>, String> {
    let bytes = write_font(tables, version);
    let font = crate::sfnt::Font::load(&bytes, 0, crate::sfnt::Options::default())
        .map_err(|e| e.message)?;
    let issues = crate::validation::validate(&font, "production").map_err(|e| e.to_string())?;
    let messages: Vec<String> = issues
        .into_iter()
        .filter(|i| matches!(i.severity, Severity::Error | Severity::Fatal))
        .map(|i| i.message)
        .collect();
    Ok(
        (!messages.is_empty())
            .then(|| format!("Output validation failed: {}", messages.join(", "))),
    )
}

fn validate_output_font(tables: &Tables, version: u32) -> Result<(), ConvertError> {
    match output_validation_failure(tables, version) {
        Ok(Some(msg)) | Err(msg) => Err(ConvertError::transform(msg)),
        Ok(None) => Ok(()),
    }
}

/// The `.ttc` vs `.otc` decision Ruby makes from the input path's extension
/// (#192 gap 7): a `ttcf` input named `.otc` is an OTC source, anything else
/// is TTC. The bytes carry no path, so the caller passes the decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceType {
    Ttc,
    Otc,
}

impl SourceType {
    /// The wire encoding of the source hint: `0` is the legacy default (ttc,
    /// what a caller that never heard of the hint gets), `1` ttc, `2` otc.
    pub fn from_hint(code: u32) -> Self {
        if code == 2 { Self::Otc } else { Self::Ttc }
    }
}

/// `Fontisan.convert(input, to: target)` for static fonts. `timestamp` is
/// used by WOFF2 encode only (head.modified, Ruby's encoder rules). `source`
/// is the caller's `.ttc`/`.otc` extension decision for a `ttcf` input; it
/// decides copy vs repack (same source and target type copies the input).
pub fn convert(
    input: &[u8],
    target: Target,
    source: SourceType,
    timestamp: i64,
) -> Result<Vec<u8>, ConvertError> {
    convert_with_options(input, target, source, timestamp, &ConvertOptions::default())
}

/// [`convert`] with explicit options (the explicit hint-loss policy).
pub fn convert_with_options(
    input: &[u8],
    target: Target,
    source: SourceType,
    timestamp: i64,
    options: &ConvertOptions,
) -> Result<Vec<u8>, ConvertError> {
    let format = sfnt::detect_format(input);
    // 1h-coll: collection sources (ttcf, or a WOFF2 with the ttcf flavor).
    let woff2_collection = input.starts_with(b"wOF2") && input.get(4..8) == Some(b"ttcf");
    if matches!(format, Some(Format::Pfa | Format::Pfb)) {
        let target_name = match target {
            Target::Ttf => "ttf",
            Target::Otf => "otf",
            Target::Woff => "woff",
            Target::Woff2 => "woff2",
            Target::Ttc => "ttc",
            Target::Otc => "otc",
            Target::Svg => "svg",
            Target::Type1 => "type1",
            Target::Dfont => "dfont",
        };
        return match target {
            Target::Otf => type1_to_sfnt::convert_to_otf(input),
            Target::Ttf => type1_to_sfnt::convert_to_ttf(input),
            Target::Woff | Target::Woff2 | Target::Svg => Err(ConvertError::transform(format!(
                "Transformation failed: No strategy available for type1 → {target_name}"
            ))),
            Target::Ttc | Target::Otc | Target::Type1 | Target::Dfont => {
                Err(ConvertError::transform(format!(
                    "Transformation failed: Conversion from type1 to {target_name} is not supported. \
                     Available targets for type1: otf, ttf, woff, woff2, svg"
                )))
            }
        };
    }
    if format == Some(Format::Dfont) {
        // Ruby's ConvertCommand#collection_file? treats a dfont as a
        // collection: single-font targets raise ArgumentError from
        // collection_type_from_format, and the collection targets (ttc, otc,
        // dfont and woff2, which maps to woff2_collection) fail inside
        // unpack_dfont, where FontLoader.load_from_binary does not exist.
        return Err(match target {
            Target::Ttc | Target::Otc | Target::Woff2 | Target::Dfont => ConvertError::new(
                ERROR_CLASS,
                "Conversion failed: undefined method 'load_from_binary' for class Fontisan::FontLoader",
            ),
            _ => ConvertError::new(
                "ArgumentError",
                format!(
                    "Target format {} is not a collection format. Use ttc, otc, or dfont for collection conversion.",
                    match target {
                        Target::Ttf => "ttf",
                        Target::Otf => "otf",
                        Target::Woff => "woff",
                        Target::Woff2 => "woff2",
                        Target::Type1 => "type1",
                        Target::Ttc => "ttc",
                        Target::Otc => "otc",
                        Target::Svg => "svg",
                        Target::Dfont => "dfont",
                    }
                ),
            ),
        });
    }
    if matches!(format, Some(Format::Ttc | Format::Otc)) || woff2_collection {
        let source = if woff2_collection {
            collection::Source::Woff2Collection
        } else {
            match source {
                SourceType::Ttc => collection::Source::Ttc,
                SourceType::Otc => collection::Source::Otc,
            }
        };
        return collection::convert(input, source, target, timestamp);
    }
    // end 1h-coll
    let sfnt_bytes: Vec<u8>;
    let raw: &[u8] = match format {
        Some(Format::Ttf | Format::Otf) => input,
        // The tables come straight out of the decoder: no intermediate sfnt beside them.
        Some(Format::Woff) => &[],
        Some(Format::Woff2) => {
            // Ruby's own WOFF2 rebuild (padding, flag RLE, table order), shared with reads.
            sfnt_bytes = crate::sfnt::woff2_view::single(input)
                .map_err(|e| ConvertError::transform(format!("{e:?}")))?;
            &sfnt_bytes
        }
        _ => {
            return Err(ConvertError::new(
                ERROR_CLASS,
                "Conversion failed: unrecognised font format",
            ));
        }
    };
    let (sfnt_version, tables) = if format == Some(Format::Woff) {
        crate::woff::decode_woff_tables(input)
            .map_err(|e| ConvertError::transform(e.to_string()))?
    } else {
        tables_of(raw)?
    };
    // A single font to a collection format (#192): the Ruby pipeline never
    // converts outlines for these targets and then rejects the target in its
    // OutputWriter ("Unsupported output format: <target>"), unless the target
    // implies a different outline family, in which case FormatConverter
    // rejects the pair first. `dfont` is never an OutputWriter format.
    if matches!(target, Target::Ttc | Target::Otc | Target::Dfont) {
        return Err(single_to_collection_error(&tables, target));
    }
    // Ruby's `FormatDetector#variation_type`: `:static` unless fvar is
    // present; gvar wins over CFF2. A variable font preserves its variation
    // when the target can carry it (format conversion converts gvar <-> CFF2
    // blends); Svg and Type1 cannot, so they go through static instancing at
    // the default location first (`:instance` strategy).
    let is_variable = has(&tables, b"fvar");
    // Ruby `OutlineConverter#apply_hint_loss_policy`: cross-outline
    // conversions cannot represent the source hinting; enforce the policy
    // before any conversion work.
    if matches!(target, Target::Ttf | Target::Otf) {
        if let Some(source_format) = crate::hints::hint_loss::source_format(&tables) {
            let target_format = if target == Target::Ttf {
                crate::hints::hint_loss::OutlineSource::Ttf
            } else if source_format == crate::hints::hint_loss::OutlineSource::Cff2 {
                // OpenType target is the same CFF2 outline container: Rust's
                // `Target::Otf` covers both CFF1 and CFF2 sources, and the
                // same-outline path passes the CFF2 table through unchanged.
                crate::hints::hint_loss::OutlineSource::Cff2
            } else {
                crate::hints::hint_loss::OutlineSource::Otf
            };
            if source_format != target_format {
                crate::hints::hint_loss::apply_hint_loss_policy(
                    &tables,
                    source_format,
                    target_format.upper(),
                    options.hint_loss,
                )?;
            }
        }
    }
    let has_glyf = has(&tables, b"glyf") || has(&tables, b"GLYF");
    let has_gvar = has(&tables, b"gvar") || has(&tables, b"GVAR");
    let edition5_outline = has(&tables, b"GLYF") || has(&tables, b"VARC") || has(&tables, b"DMAP");
    let variation_gvar = is_variable && has_gvar;
    let variation_cff2 = is_variable && !has_gvar && has(&tables, b"CFF2");
    let variable = variation_gvar || variation_cff2;
    let needs_instance = variable && matches!(target, Target::Svg | Target::Type1);
    let tables = if needs_instance {
        crate::instance::instance_tables(&tables, &[])
            .map_err(|e| ConvertError::transform(e.message))?
    } else {
        tables
    };

    match target {
        // svg renders the static (default) instance; a CFF2 variable font
        // raised in the instance step above like Ruby's.
        Target::Svg => svg::generate(&write_font(&tables, sfnt_version)),
        Target::Type1 => {
            if has_glyf {
                t1_from_glyf::ttf_to_type1(&tables)
            } else {
                t1_from_sfnt::otf_to_type1(&tables)
            }
        }
        Target::Woff => {
            // A WOFF file must have at least one table (its decoder rejects an
            // empty directory); reject a source without tables instead of
            // emitting an undecodable file.
            if tables.is_empty() {
                return Err(ConvertError::transform("Font has no tables"));
            }
            Ok(woff1::encode(&tables))
        }
        Target::Ttf | Target::Otf => {
            let want_glyf = target == Target::Ttf;
            if want_glyf && !has_glyf && !has(&tables, b"CFF ") && !has(&tables, b"CFF2") {
                // Ruby's `FormatConverter#detect_format` on an outline-less source.
                return Err(ConvertError::transform(
                    "Cannot detect font format: missing both CFF and glyf tables",
                ));
            }
            if has_glyf && !want_glyf {
                // glyf -> CFF outline conversion: variable TrueType sources
                // become CFF2 with blend charstrings, static ones CFF1.
                if !(has(&tables, b"loca") || has(&tables, b"LOCA")) {
                    return Err(ConvertError::transform(
                        "TrueType font missing required glyf or loca table",
                    ));
                }
                require_core_tables(&tables)?;
                if is_variable {
                    if edition5_outline {
                        // The CFF2 variation writer only reads the legacy
                        // glyf/gvar pair; 5th-edition variable fonts must be
                        // instanced before an outline-flavour conversion.
                        return Err(ConvertError::transform(
                            "5th-edition variable fonts cannot be converted to CFF2; instance to a static font first",
                        ));
                    }
                    let converted = variation::ttf_to_cff2(&tables, true)
                        .map_err(|e| ConvertError::transform(e.message))?;
                    validate_output_font(&converted, 0x4F54_544F)?;
                    return Ok(write_font(&converted, 0x4F54_544F));
                }
                let converted = outline_t2o::convert_ttf_to_otf(&tables)?;
                validate_output_font(&converted, 0x4F54_544F)?;
                return Ok(write_font(&converted, 0x4F54_544F));
            }
            // 1h-o2t: CFF/CFF2 -> glyf conversion. Ruby's OutlineConverter
            // detects CFF2 before CFF1 and validates the CFF2 source first.
            if want_glyf && !has_glyf && has(&tables, b"CFF2") {
                if let Some(data) = tables
                    .iter()
                    .find(|(t, _)| t == b"CFF2")
                    .map(|(_, d)| d.as_slice())
                {
                    crate::sfnt::parse_cff2(data)
                        .map_err(|e| ConvertError::transform(e.message))?;
                }
                require_core_tables(&tables)?;
                let ttf = variation::cff2_to_ttf(&tables, true)
                    .map_err(|e| ConvertError::transform(e.message))?;
                validate_output_font(&ttf, 0x0001_0000)?;
                return Ok(write_font(&ttf, 0x0001_0000));
            }
            if want_glyf && !has_glyf && has(&tables, b"CFF ") {
                require_core_tables(&tables)?;
                let ttf = outline_o2t::convert(&tables)?;
                validate_output_font(&ttf, 0x0001_0000)?;
                return Ok(write_font(&ttf, 0x0001_0000));
            }
            // end 1h-o2t
            if has_glyf != want_glyf {
                // Only a CFF2-flavoured source reaches here (glyf wanted, none present,
                // no CFF/CFF2 table). Ruby's source check rejects it.
                return Err(ConvertError::transform(
                    "CFF2 font missing required CFF2 table",
                ));
            }
            // Ruby validates the written font unless the detected source format
            // is already the target (a plain sfnt of the matching flavour).
            let plain = matches!(format, Some(Format::Ttf | Format::Otf))
                && (sfnt_version == 0x4F54_544F) != want_glyf;
            let version = if want_glyf { 0x0001_0000 } else { 0x4F54_544F };
            if !plain {
                validate_output_font(&tables, version)?;
            }
            Ok(write_font(&tables, version))
        }
        Target::Ttc | Target::Otc | Target::Dfont => unreachable!("handled above"),
        Target::Woff2 => {
            // A variable source encodes its tables (variation preserved),
            // not the raw input.
            let instanced;
            let src = if is_variable {
                instanced = write_font(&tables, sfnt_version);
                &instanced[..]
            } else if format == Some(Format::Woff) {
                // `raw` is empty for a WOFF1 source (tables come from the decoder);
                // encode the decoded sfnt, not nothing.
                instanced = crate::woff::decode_woff(input)
                    .map_err(|e| ConvertError::transform(e.to_string()))?;
                &instanced[..]
            } else {
                raw
            };
            woff2::encode_woff2(src, Some(timestamp))
                .map_err(|e| ConvertError::transform(e.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core() -> Tables {
        ["head", "hhea", "maxp"]
            .iter()
            .map(|t| {
                (
                    <[u8; 4]>::try_from(format!("{t:<4}").as_bytes()).unwrap(),
                    vec![0; 54],
                )
            })
            .collect()
    }

    fn sfnt(mut tables: Tables, extra: &[&[u8; 4]]) -> Vec<u8> {
        tables.extend(extra.iter().map(|t| (**t, vec![0; 8])));
        write_font(&tables, 0x4F54_544F)
    }

    #[test]
    fn cff2_source_without_loadable_cff2_to_ttf_matches_ruby() {
        // Ruby's OutlineConverter validates the CFF2 source through
        // `font.table("CFF2")`, whose parser error surfaces through the
        // pipeline (fontist/fontisan#531/#546).
        let font = sfnt(core(), &[b"CFF2"]);
        let e = convert(&font, Target::Ttf, SourceType::Ttc, 0).expect_err("fails");
        assert_eq!(e.class, ERROR_CLASS);
        assert_eq!(
            e.message,
            "Conversion failed: Transformation failed: Invalid CFF2 version: 0.0"
        );
    }

    #[test]
    fn variable_font_without_gvar_or_cff2_keeps_fvar_through_convert() {
        // `:static` to Ruby: the tables pass through, so the same source check applies.
        let font = sfnt(core(), &[b"fvar", b"CFF "]);
        let out = convert(&font, Target::Woff, SourceType::Ttc, 0).expect("converts");
        assert!(out.starts_with(b"wOFF"));
    }

    #[test]
    fn a_zero_table_sfnt_to_woff_errors_instead_of_writing_an_undecodable_file() {
        let input = [0u8, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(convert(&input, Target::Woff, SourceType::Ttc, 0).is_err());
    }

    #[test]
    fn missing_cmap_in_a_cff_sourced_ttf_reports_only_the_presence_requirement() {
        let mut t = core();
        for tag in [b"post", b"name", b"OS/2"] {
            t.push((*tag, vec![0; 8]));
        }
        let e = validate_output_font(&t, 0x0001_0000).expect_err("fails");
        assert!(e.message.contains("Required table 'cmap' is missing"));
        assert!(!e.message.contains("cmap table has no"), "{}", e.message);
    }
}
