//! Incremental Font Transfer (IFT): W3C Candidate Recommendation Draft of
//! 18 November 2025 (<https://www.w3.org/TR/ift/>).
//!
//! * [`patch_map`] — the `IFT ` and `IFTX` Patch Map Tables (format 2):
//!   interpretation, intersection, entry removal and encoding.
//! * [`sparse`] — Sparse Bit Set code points (§5.3.3).
//! * [`url_template`] — URL templates and base32hex/base64url entry IDs
//!   (§5.3.4).
//! * [`patch`] — Table Keyed (`iftk`, formats 1/2) and Glyph Keyed (`ifgk`,
//!   format 3) patches: parse, validate, apply, encode.
//! * [`encode`] — produce an initial incremental font plus Table Keyed patches
//!   for a segmentation of the font's code points.
//!
//! `docs/ift.md` documents the format, interoperability with browser defaults
//! and the C ABI / Ruby tier surface.

pub mod encoder;
pub mod inspect;
pub mod patch;
pub mod patch_map;
pub mod sparse;
pub mod url_template;

pub use encoder::{
    DEFAULT_IFT_BROTLI_QUALITY, DEFAULT_IFT_MAX_NODES, IftEncodeOptions, IftEncoding, IftPatchFile,
    encode,
};
pub use inspect::inspect_bytes;
pub use patch::{GlyphKeyedPatch, GlyphPatches, TableKeyedPatch, TablePatch};
pub use patch_map::{
    CompatibilityId, DesignSpaceSegment, IFT_TAG, IFTX_TAG, PatchFormat, PatchMap, PatchMapEntry,
    SubsetDefinition,
};
pub use sparse::BranchFactor;
pub use url_template::{EntryId, UrlTemplateBuilder};

use crate::sfnt::{Font, Options};

/// An IFT failure: a Ruby-style class name plus a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IftError {
    pub class: &'static str,
    pub message: String,
}

impl IftError {
    /// Malformed IFT data (`Fontisan::IftError`).
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            class: "Fontisan::IftError",
            message: message.into(),
        }
    }

    /// A bad API argument (`ArgumentError`).
    pub fn arg(message: impl Into<String>) -> Self {
        Self {
            class: "ArgumentError",
            message: message.into(),
        }
    }

    pub fn kind(&self) -> crate::ErrorKind {
        crate::ErrorKind::from_class(self.class)
    }
}

impl std::fmt::Display for IftError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.class, self.message)
    }
}

impl std::error::Error for IftError {}

/// The patch maps carried by one font (`IFT ` mandatory, `IFTX` optional).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IftTables {
    pub ift: Option<PatchMap>,
    pub iftx: Option<PatchMap>,
}

impl IftTables {
    /// True when the font carries at least one IFT patch map.
    pub fn is_incremental(&self) -> bool {
        self.ift.is_some() || self.iftx.is_some()
    }

    /// Parse the two tables' bytes (`None` for an absent table).
    pub fn parse(ift: Option<&[u8]>, iftx: Option<&[u8]>) -> Result<Self, IftError> {
        Ok(Self {
            ift: ift.map(|d| PatchMap::parse(IFT_TAG, d)).transpose()?,
            iftx: iftx.map(|d| PatchMap::parse(IFTX_TAG, d)).transpose()?,
        })
    }

    /// Parse a loaded face's `IFT ` and `IFTX` tables.
    pub fn from_font(font: &Font<'_>) -> Result<Self, IftError> {
        let read = |tag: &str| -> Result<Option<&[u8]>, IftError> {
            if !font.has_table(tag) {
                return Ok(None);
            }
            let data = font.table_data(tag).ok_or_else(|| {
                IftError::invalid(format!(
                    "table {tag:?} is not readable in this loading mode"
                ))
            })?;
            Ok(Some(data))
        };
        let ift = read("IFT ")?;
        let iftx = read("IFTX")?;
        Self::parse(ift, iftx)
    }

    /// Parse from font bytes (TTF, OTF, WOFF or WOFF2; face 0).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, IftError> {
        let font = load_font(bytes)?;
        Self::from_font(&font)
    }
}

fn load_font(bytes: &[u8]) -> Result<Font<'_>, IftError> {
    Font::from_bytes(bytes).map_err(|e| IftError {
        class: e.class.ruby_name(),
        message: e.message,
    })
}

/// One structural validation finding on an IFT font.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IftIssue {
    /// The table the finding belongs to (`"IFT "`, `"IFTX"` or `"IFT"` for
    /// cross-table rules).
    pub table: &'static str,
    /// A stable slug (`parse`, `compatibility_id`, ...).
    pub kind: &'static str,
    pub message: String,
}

impl IftIssue {
    fn new(table: &'static str, kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            table,
            kind,
            message: message.into(),
        }
    }

    /// `ift.<kind>` location used by the `strict_spec` profile.
    pub fn strict_location(&self) -> String {
        format!("ift.{}", self.kind)
    }
}

/// Validate the IFT/IFTX tables of a loaded face. A non-incremental font
/// produces no issues. Checks the table structure (§5.3, §6), distinct
/// compatibility IDs (§4 step 3), and the CFF/CFF2 CharStrings placement and
/// offset requirements (§5.2).
pub fn validate_font(font: &Font<'_>) -> Vec<IftIssue> {
    let mut issues = Vec::new();
    let raw_ift = font
        .has_table("IFT ")
        .then(|| font.table_data("IFT "))
        .flatten();
    let raw_iftx = font
        .has_table("IFTX")
        .then(|| font.table_data("IFTX"))
        .flatten();

    let ift = match raw_ift {
        None => None,
        Some(data) => match PatchMap::parse(IFT_TAG, data) {
            Ok(m) => Some(m),
            Err(e) => {
                issues.push(IftIssue::new("IFT ", "parse", e.message));
                None
            }
        },
    };
    let iftx = match raw_iftx {
        None => None,
        Some(data) => match PatchMap::parse(IFTX_TAG, data) {
            Ok(m) => Some(m),
            Err(e) => {
                issues.push(IftIssue::new("IFTX", "parse", e.message));
                None
            }
        },
    };

    if ift.is_none() && iftx.is_some() {
        issues.push(IftIssue::new(
            "IFT",
            "iftx_without_ift",
            "font has an 'IFTX' table but no 'IFT ' table; every incremental font requires 'IFT '",
        ));
    }
    if let (Some(a), Some(b)) = (&ift, &iftx) {
        if a.compatibility_id == b.compatibility_id {
            issues.push(IftIssue::new(
                "IFT",
                "compatibility_id",
                format!(
                    "the 'IFT ' and 'IFTX' tables share compatibility ID {}; they must differ",
                    a.compatibility_id
                ),
            ));
        }
    }

    if let Some(ift) = &ift {
        validate_charstrings(font, ift, &mut issues);
    }
    issues
}

fn validate_charstrings(font: &Font<'_>, ift: &PatchMap, issues: &mut Vec<IftIssue>) {
    let cff = font
        .has_table("CFF ")
        .then(|| font.table_data("CFF "))
        .flatten();
    let cff2 = font
        .has_table("CFF2")
        .then(|| font.table_data("CFF2"))
        .flatten();
    match (&cff, ift.cff_charstrings_offset) {
        (Some(data), Some(offset)) => {
            let parsed = crate::sfnt::Cff::parse(data);
            let actual = parsed.as_ref().ok().and_then(|c| {
                let top = c.top_dicts().first()?;
                match top.get(17) {
                    Some(crate::sfnt::CffValue::Scalar(crate::sfnt::CffNumber::Int(v))) => {
                        u32::try_from(*v).ok()
                    }
                    _ => None,
                }
            });
            if let Some(actual) = actual {
                if actual != offset {
                    issues.push(IftIssue::new(
                        "IFT ",
                        "cff_charstrings_offset",
                        format!(
                            "cffCharStringsOffset {offset} does not match the CFF CharStrings offset {actual}"
                        ),
                    ));
                }
            }
            match patch::parse_cff_index(data, offset as usize, false) {
                Ok((_, end)) => {
                    let rest = &data[end..];
                    if rest.len() >= 4 || rest.iter().any(|&b| b != 0) {
                        issues.push(IftIssue::new(
                            "IFT ",
                            "cff_charstrings_last",
                            "the CFF CharStrings INDEX must be the last element of the table (only 0 padding to a 4-byte boundary)",
                        ));
                    }
                }
                Err(e) => issues.push(IftIssue::new("IFT ", "cff_charstrings_index", e.message)),
            }
        }
        (Some(_), None) => issues.push(IftIssue::new(
            "IFT ",
            "cff_charstrings_offset_missing",
            "the font has a 'CFF ' table but the 'IFT ' table carries no cffCharStringsOffset",
        )),
        (None, Some(_)) => issues.push(IftIssue::new(
            "IFT ",
            "cff_charstrings_offset_unexpected",
            "the 'IFT ' table sets cffCharStringsOffset but the font has no 'CFF ' table",
        )),
        (None, None) => {}
    }
    match (&cff2, ift.cff2_charstrings_offset) {
        (Some(data), Some(offset)) => match patch::parse_cff_index(data, offset as usize, true) {
            Ok((_, end)) => {
                let rest = &data[end..];
                if rest.len() >= 4 || rest.iter().any(|&b| b != 0) {
                    issues.push(IftIssue::new(
                            "IFT ",
                            "cff2_charstrings_last",
                            "the CFF2 CharStrings INDEX must be the last element of the table (only 0 padding to a 4-byte boundary)",
                        ));
                }
            }
            Err(e) => issues.push(IftIssue::new("IFT ", "cff2_charstrings_index", e.message)),
        },
        (Some(_), None) => issues.push(IftIssue::new(
            "IFT ",
            "cff2_charstrings_offset_missing",
            "the font has a 'CFF2' table but the 'IFT ' table carries no cff2CharStringsOffset",
        )),
        (None, Some(_)) => issues.push(IftIssue::new(
            "IFT ",
            "cff2_charstrings_offset_unexpected",
            "the 'IFT ' table sets cff2CharStringsOffset but the font has no 'CFF2' table",
        )),
        (None, None) => {}
    }
}

/// Apply one patch file in the format named by its patch map entry.
pub fn apply_patch(
    base: &[u8],
    patch_bytes: &[u8],
    patch_url: &str,
    format: PatchFormat,
    compatibility_id: &CompatibilityId,
) -> Result<Vec<u8>, IftError> {
    match format {
        PatchFormat::TableKeyedFull | PatchFormat::TableKeyedPartial => {
            TableKeyedPatch::parse(patch_bytes)?.apply(base, compatibility_id)
        }
        PatchFormat::GlyphKeyed => {
            GlyphKeyedPatch::parse(patch_bytes)?.apply(base, patch_url, compatibility_id)
        }
    }
}

/// A face loaded with full/eager options (the mode the IFT code reads).
pub(crate) fn full_font(bytes: &[u8]) -> Result<Font<'_>, IftError> {
    Font::load(
        bytes,
        0,
        Options {
            mode: crate::sfnt::LoadingMode::Full,
            lazy: false,
        },
    )
    .map_err(|e| IftError {
        class: e.class.ruby_name(),
        message: e.message,
    })
}
