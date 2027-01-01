//! ISO/IEC 14496-22:2026 (OpenType 5th edition) support.
//!
//! Four feature families are added by the 5th edition, all implemented in this
//! module and wired into the engine's typed models, validation, conversion,
//! instancing and read paths:
//!
//! * [`varc`] — the `VARC` (Variable Components) table: variable composite
//!   glyph records, `MultiItemVariationStore`, condition trees and the shared
//!   axis-indices list.
//! * [`extended`] — fonts with more than 65,535 glyphs: the uppercase `MAXP`,
//!   `GLYF`, `LOCA`, `HHEA`, `VHEA`, `HMTX`, `VMTX`, `GVAR` and `DMAP` tables.
//! * `avar` version 2 ([`super::variations::Avar`]): multi-axis axis remapping.
//! * [`curves`] — cubic (`CUBIC` point flag 0x80) and conic (quadratic) `glyf`
//!   outlines and their flag restrictions.
//!
//! The legacy tables and their Ruby-parity error surfaces are untouched: the
//! accessors here (`maxp_profile`, `hhea_profile`, `hmtx_profile`,
//! `vhea_profile`, `vmtx_profile`, `glyph_count`, `dmap`, `varc`) are
//! additive, and [`Font::outlines`](super::Font::outlines) selects the
//! uppercase pair when present.

pub mod curves;
pub mod extended;
pub mod varc;

pub use curves::{CurveSegment, CurveViolation, FLAG_CUBIC};
pub use extended::{
    DmapFormat15, GvarExtended, GvarGlyphHeaderExtended, HheaExtended, HheaProfile, HmtxProfile,
    LongVerMetric, MaxpExtended, UvsLookup, UvsMapping24, UvsSelectorRecord, VheaExtended,
    VheaLegacy, VheaProfile, VmtxProfile,
};
pub use varc::{
    Affine, Cff2Index, Condition, MultiItemVariationStore, VarTransform, Varc, VarcComponent,
    VarcCoverage,
};

use super::cmap::Cmap;
use super::error::{Error, ErrorClass};
use super::font::Font;
use super::tables::{Maxp, Snapshot};

/// Which 5th-edition features a face carries. Detection is table-level and
/// independent of the loading mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edition5Features {
    /// The face has a `VARC` table.
    pub varc: bool,
    /// The face has an `avar` version 2 table.
    pub avar2: bool,
    /// The face uses at least one uppercase extended table.
    pub extended_tables: bool,
    /// The face declares an extended outline pair (`GLYF`/`LOCA`) or a
    /// glyph count above 65,535.
    pub wide_glyphs: bool,
    /// The face declares glyf outline format 1 (cubic/conic mixed outlines).
    pub cubic_glyf: bool,
    /// `head.glyphDataFormat` when readable; 1 is glyf format 1.
    pub glyph_data_format: i16,
}

impl Edition5Features {
    /// True when the face uses any 5th-edition feature.
    pub fn any(&self) -> bool {
        self.varc || self.avar2 || self.extended_tables || self.wide_glyphs || self.cubic_glyf
    }
}

impl Font<'_> {
    /// Detects the 5th-edition features present on this face.
    pub fn edition5_features(&self) -> Edition5Features {
        let has = |t: &str| self.has_table(t);
        let extended_tables = extended::PAIRS.iter().any(|(_, e)| self.has_table(e));
        let varc = has("VARC");
        let avar2 = self
            .table_data("avar")
            .is_some_and(|d| d.len() >= 4 && u16::from_be_bytes([d[0], d[1]]) >= 2);
        let glyph_data_format = self
            .head()
            .ok()
            .flatten()
            .map_or(0, |h| h.glyph_data_format);
        let wide_glyphs = has("GLYF")
            || has("MAXP")
            || has("DMAP")
            || self
                .maxp_profile()
                .ok()
                .flatten()
                .is_some_and(|m| m.num_glyphs > 0xFFFF);
        Edition5Features {
            varc,
            avar2,
            extended_tables,
            wide_glyphs,
            cubic_glyf: glyph_data_format == 1,
            glyph_data_format,
        }
    }

    /// True when `legacy` or its uppercase 5th-edition replacement is present.
    pub fn has_edition5_table(&self, legacy: &str) -> bool {
        self.has_table(legacy) || extended::extended_tag(legacy).is_some_and(|e| self.has_table(e))
    }

    /// True when the uppercase replacement for `legacy` is present.
    pub fn has_extended_table(&self, legacy: &str) -> bool {
        extended::extended_tag(legacy).is_some_and(|e| self.has_table(e))
    }

    /// The parsed uppercase `MAXP`, or `None` when absent.
    pub fn maxp_extended(&self) -> Result<Option<MaxpExtended>, Error> {
        self.parsed("MAXP", MaxpExtended::parse)
    }

    /// The face's glyph profile, preferring `MAXP` over `maxp`.
    pub fn maxp_profile(&self) -> Result<Option<MaxpProfile>, Error> {
        if self.has_table("MAXP") {
            let data = self.table_data("MAXP");
            let m = match data {
                Some(d) => MaxpExtended::parse(d)?,
                None => return Ok(None),
            };
            return Ok(Some(MaxpProfile {
                version_raw: m.version_raw,
                num_glyphs: m.num_glyphs,
                v1: m.v1,
                extended: true,
            }));
        }
        Ok(self.maxp()?.map(|m| MaxpProfile::from_legacy(&m)))
    }

    /// The face's glyph count from `MAXP`/`maxp`, or from the `LOCA`/`loca`
    /// length when neither profile table is present.
    pub fn glyph_count(&self) -> Result<Option<u32>, Error> {
        if let Some(m) = self.maxp_profile()? {
            return Ok(Some(m.num_glyphs));
        }
        // A face with outlines but no profile table: derive the count from
        // loca when head is readable.
        let (glyf_tag, loca_tag) = if self.has_table("GLYF") {
            ("GLYF", "LOCA")
        } else if self.has_table("glyf") {
            ("glyf", "loca")
        } else {
            return Ok(None);
        };
        if self.table_data(glyf_tag).is_none() {
            return Ok(None);
        }
        let Some(loca) = self.table_data(loca_tag) else {
            return Ok(None);
        };
        let Some(head) = self.head()? else {
            return Ok(None);
        };
        Ok(extended::loca_glyph_count(loca, head.index_to_loc_format))
    }

    /// The parsed uppercase `HHEA`, or `None` when absent.
    pub fn hhea_extended(&self) -> Result<Option<HheaExtended>, Error> {
        self.parsed("HHEA", HheaExtended::parse)
    }

    /// The horizontal header, preferring `HHEA` over `hhea`, with a 32-bit
    /// `numberOfHMetrics`.
    pub fn hhea_profile(&self) -> Result<Option<HheaProfile>, Error> {
        if self.has_table("HHEA") {
            let Some(d) = self.table_data("HHEA") else {
                return Ok(None);
            };
            return Ok(Some(HheaProfile::from_extended(&HheaExtended::parse(d)?)));
        }
        Ok(self.hhea()?.map(|h| HheaProfile::from_legacy(&h)))
    }

    /// The parsed uppercase `VHEA`, or `None` when absent.
    pub fn vhea_extended(&self) -> Result<Option<VheaExtended>, Error> {
        self.parsed("VHEA", VheaExtended::parse)
    }

    /// The vertical header, preferring `VHEA` over `vhea`.
    pub fn vhea_profile(&self) -> Result<Option<VheaProfile>, Error> {
        if self.has_table("VHEA") {
            let Some(d) = self.table_data("VHEA") else {
                return Ok(None);
            };
            return Ok(Some(VheaProfile::from_extended(&VheaExtended::parse(d)?)));
        }
        match self.table_data("vhea") {
            None => Ok(None),
            Some(d) => Ok(Some(VheaProfile::from_legacy(&VheaLegacy::parse(d)?))),
        }
    }

    /// The horizontal metrics, preferring `HMTX`/`HHEA` over `hmtx`/`hhea`.
    /// `None` when neither metric table is present or the mode gates it out.
    pub fn hmtx_profile(&self) -> Result<Option<HmtxProfile>, Error> {
        if self.has_table("HMTX") {
            let Some(data) = self.table_data("HMTX") else {
                return Ok(None);
            };
            let Some(hhea) = self.hhea_profile()? else {
                return Err(Error::new(
                    ErrorClass::CorruptedTable,
                    "HMTX requires HHEA (no HHEA or hhea header is present)".to_string(),
                ));
            };
            let glyphs = self
                .glyph_count()?
                .ok_or_else(|| Error::new(ErrorClass::CorruptedTable, "HMTX requires MAXP"))?;
            return Ok(Some(HmtxProfile::parse(
                data,
                hhea.number_of_h_metrics,
                glyphs,
                true,
            )?));
        }
        let Some(hhea) = self.hhea_profile()? else {
            return Ok(None);
        };
        if !self.has_table("hmtx") {
            return Ok(None);
        }
        let Some(data) = self.table_data("hmtx") else {
            return Ok(None);
        };
        let glyphs = self
            .glyph_count()?
            .ok_or_else(|| Error::new(ErrorClass::CorruptedTable, "hmtx requires maxp"))?;
        Ok(Some(HmtxProfile::parse(
            data,
            hhea.number_of_h_metrics,
            glyphs,
            false,
        )?))
    }

    /// The vertical metrics, preferring `VMTX`/`VHEA` over `vmtx`/`vhea`.
    pub fn vmtx_profile(&self) -> Result<Option<VmtxProfile>, Error> {
        let (tag, extended) = if self.has_table("VMTX") {
            ("VMTX", true)
        } else if self.has_table("vmtx") {
            ("vmtx", false)
        } else {
            return Ok(None);
        };
        let Some(data) = self.table_data(tag) else {
            return Ok(None);
        };
        let Some(vhea) = self.vhea_profile()? else {
            return Err(Error::new(
                ErrorClass::CorruptedTable,
                format!("{tag} requires VHEA/vhea"),
            ));
        };
        let glyphs = self.glyph_count()?.ok_or_else(|| {
            Error::new(
                ErrorClass::CorruptedTable,
                format!("{tag} requires MAXP/maxp"),
            )
        })?;
        Ok(Some(VmtxProfile::parse(
            data,
            vhea.number_of_long_ver_metrics,
            glyphs,
            extended,
        )?))
    }

    /// The parsed `GVAR` (extended) table, or `None` when absent.
    pub fn gvar_extended(&self) -> Result<Option<GvarExtended>, Error> {
        self.parsed("GVAR", GvarExtended::parse)
    }

    /// The parsed `VARC` table, or `None` when absent.
    pub fn varc(&self) -> Result<Option<Varc>, Error> {
        self.parsed("VARC", Varc::parse)
    }

    /// The parsed `DMAP` table (ordinary mapping + format-15 UVS subtables).
    pub fn dmap(&self) -> Result<Option<Dmap>, Error> {
        let Some(data) = self.table_data("DMAP") else {
            return Ok(None);
        };
        Dmap::parse(data).map(Some)
    }

    /// `DMAP`-before-`cmap` character lookup: the `DMAP` mapping when it is
    /// present and nonzero, else the `cmap` mapping. `None` when neither table
    /// maps the codepoint.
    pub fn map_codepoint(&self, codepoint: u32) -> Result<Option<u32>, Error> {
        if let Some(d) = self.dmap()? {
            if let Some(gid) = d.map(codepoint) {
                if gid != 0 {
                    return Ok(Some(gid));
                }
            }
        }
        Ok(self
            .cmap()?
            .and_then(|c| c.mappings().into_iter().find(|(cp, _)| *cp == codepoint))
            .map(|(_, gid)| gid))
    }

    /// The effective character map: `DMAP` mappings consulted before `cmap`
    /// (a nonzero DMAP glyph wins; a missing or zero DMAP mapping falls back
    /// to cmap), sorted by codepoint.
    pub fn effective_mappings(&self) -> Result<Vec<(u32, u32)>, Error> {
        let mut map = std::collections::BTreeMap::new();
        if let Some(c) = self.cmap()? {
            for (cp, gid) in c.mappings() {
                map.insert(cp, gid);
            }
        }
        if let Some(d) = self.dmap()? {
            for (cp, gid) in d.mappings() {
                if gid != 0 {
                    map.insert(cp, gid);
                }
            }
        }
        Ok(map.into_iter().collect())
    }

    /// Distinct subtable formats over `DMAP` and `cmap`.
    pub fn effective_cmap_formats(&self) -> Result<Vec<u16>, Error> {
        let mut f: Vec<u16> = Vec::new();
        if let Some(c) = self.cmap()? {
            f.extend(c.subtable_formats());
        }
        if let Some(d) = self.dmap()? {
            f.extend(d.subtable_formats());
        }
        f.sort_unstable();
        f.dedup();
        Ok(f)
    }
}

/// The glyph profile (`MAXP` or `maxp`), with a 32-bit glyph count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MaxpProfile {
    pub version_raw: i32,
    pub num_glyphs: u32,
    pub v1: Option<[u16; 13]>,
    /// True when parsed from the uppercase `MAXP` table.
    pub extended: bool,
}

impl MaxpProfile {
    pub fn from_legacy(m: &Maxp) -> Self {
        Self {
            version_raw: m.version_raw,
            num_glyphs: u32::from(m.num_glyphs),
            v1: m.v1,
            extended: false,
        }
    }

    /// Ruby `Maxp` field names and values, in declaration order (identical to
    /// `Maxp::snapshot` for the legacy table).
    pub fn snapshot(&self) -> Snapshot {
        let mut v = vec![
            (
                "version_raw",
                super::Value::Int(i64::from(self.version_raw)),
            ),
            ("num_glyphs", super::Value::Int(i64::from(self.num_glyphs))),
        ];
        const NAMES: [&str; 13] = [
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
        if let Some(f) = &self.v1 {
            v.extend(
                NAMES
                    .iter()
                    .zip(f)
                    .map(|(n, x)| (*n, super::Value::Int(i64::from(*x)))),
            );
        }
        v
    }
}

/// The parsed `DMAP` table: ordinary mapping (the `cmap` layout, decoded by
/// [`Cmap`]) plus the format-15 UVS subtables (24-bit glyph ids).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dmap {
    pub version: u16,
    pub num_tables: u16,
    /// Ordinary `(codepoint, glyph)` pairs decoded once at parse time.
    mappings: Vec<(u32, u32)>,
    formats: Vec<u16>,
    format15: Vec<DmapFormat15>,
}

impl Dmap {
    /// Parses a `DMAP` table from raw bytes.
    pub fn parse_bytes(data: &[u8]) -> Result<Self, Error> {
        Self::parse(data)
    }

    fn parse(data: &[u8]) -> Result<Self, Error> {
        let cmap = Cmap::parse(data)?;
        let mappings = cmap.mappings();
        let formats = cmap.subtable_formats();
        let format15 = extended::dmap_format15_subtables(data);
        Ok(Self {
            version: cmap.version,
            num_tables: cmap.num_tables,
            mappings,
            formats,
            format15,
        })
    }

    /// Ordinary `(codepoint, glyph)` pairs (nonzero glyphs, sorted).
    pub fn mappings(&self) -> Vec<(u32, u32)> {
        self.mappings.clone()
    }

    /// The glyph id for `codepoint`, if mapped.
    pub fn map(&self, codepoint: u32) -> Option<u32> {
        self.mappings
            .binary_search_by_key(&codepoint, |(cp, _)| *cp)
            .ok()
            .map(|i| self.mappings[i].1)
    }

    /// Distinct subtable formats in the DMAP directory.
    pub fn subtable_formats(&self) -> Vec<u16> {
        self.formats.clone()
    }

    /// Format-15 UVS subtables (24-bit glyph ids).
    pub fn uvs_subtables(&self) -> &[DmapFormat15] {
        &self.format15
    }

    /// Maps `(codepoint, selector)` through a format-15 UVS subtable.
    pub fn map_variant(&self, codepoint: u32, selector: u32) -> Option<UvsLookup> {
        self.format15
            .iter()
            .find_map(|f| f.map_variant(codepoint, selector))
    }
}

/// A validation finding from the edition-5 checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edition5Issue {
    pub location: String,
    pub message: String,
    /// `true` when the finding makes the font non-conformant (error severity);
    /// `false` is a warning.
    pub error: bool,
}

impl Edition5Issue {
    fn error(location: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            message: message.into(),
            error: true,
        }
    }
    fn warning(location: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            message: message.into(),
            error: false,
        }
    }
}

/// Validates the 5th-edition structures of this face: uppercase table
/// consistency (MAXP/GLYF/LOCA/HHEA/VHEA/HMTX/VMTX/GVAR/DMAP), avar version 2,
/// VARC records and stores, and cubic/conic glyf flag restrictions.
///
/// Returns an empty list for a valid legacy font (no edition-5 content) and
/// for a conformant edition-5 font. The check is opt-in (`audit`'s
/// `edition5` registry) so the Ruby-parity audit profiles stay unchanged.
pub fn validate(font: &Font<'_>) -> Vec<Edition5Issue> {
    let mut out = Vec::new();
    validate_extended(font, &mut out);
    validate_avar2(font, &mut out);
    validate_varc(font, &mut out);
    validate_glyf_curves(font, &mut out);
    out
}

fn validate_extended(font: &Font<'_>, out: &mut Vec<Edition5Issue>) {
    for (legacy, extended) in extended::PAIRS {
        if font.has_table(legacy) && font.has_table(extended) {
            out.push(Edition5Issue::warning(
                format!("tables.{extended}"),
                format!(
                    "Font carries both '{legacy}' and its 5th-edition replacement '{extended}'; the uppercase table takes precedence"
                ),
            ));
        }
    }
    // Profiles.
    if font.has_table("MAXP") {
        match font.maxp_extended() {
            Ok(Some(m)) => {
                if m.num_glyphs == 0 {
                    out.push(Edition5Issue::error(
                        "MAXP.numGlyphs",
                        "MAXP.numGlyphs is 0 but must be >= 1",
                    ));
                }
            }
            Ok(None) => {}
            Err(e) => out.push(Edition5Issue::error("MAXP", e.message)),
        }
    }
    if font.has_table("HHEA") {
        if let Err(e) = font.hhea_extended() {
            out.push(Edition5Issue::error("HHEA", e.message));
        }
    }
    if font.has_table("VHEA") {
        if let Err(e) = font.vhea_extended() {
            out.push(Edition5Issue::error("VHEA", e.message));
        }
    }
    if font.has_table("GVAR") {
        match font.gvar_extended() {
            Ok(Some(g)) => {
                if let Some(d) = font.table_data("GVAR") {
                    if let Some(n) = font.glyph_count().ok().flatten() {
                        if g.glyph_count != n {
                            out.push(Edition5Issue::error(
                                "GVAR.glyphCount",
                                format!(
                                    "GVAR.glyphCount ({}) does not match the font's glyph count ({n})",
                                    g.glyph_count
                                ),
                            ));
                        }
                    }
                    if let Err(e) = g.validate(d) {
                        out.push(Edition5Issue::error("GVAR", e.message));
                    }
                }
            }
            Ok(None) => {}
            Err(e) => out.push(Edition5Issue::error("GVAR", e.message)),
        }
    }
    // Outline pair: GLYF requires LOCA (no fallback to lowercase loca);
    // the glyph count comes from MAXP or the loca length.
    let glyf = font.table_data("GLYF");
    let loca = font.table_data("LOCA");
    if font.has_table("GLYF") {
        if loca.is_none() {
            out.push(Edition5Issue::error(
                "tables.LOCA",
                "GLYF is present without LOCA; the extended outline tables are selected as a pair",
            ));
        }
        if glyf.is_none() {
            out.push(Edition5Issue::error(
                "tables.GLYF",
                "GLYF is listed in the table directory but unreadable",
            ));
        }
        if let (Some(_), Some(loca)) = (glyf, loca) {
            let head = font.head().ok().flatten();
            let format = head.map_or(1, |h| h.index_to_loc_format);
            if format != 0 && format != 1 {
                out.push(Edition5Issue::error(
                    "head.indexToLocFormat",
                    format!("indexToLocFormat must be 0 or 1, got {format}"),
                ));
            } else if let Some(count) = font.glyph_count().ok().flatten() {
                let width = if format == 0 { 2usize } else { 4 };
                let expected = (count as usize + 1) * width;
                if loca.len() != expected {
                    out.push(Edition5Issue::error(
                        "LOCA",
                        format!(
                            "LOCA is {} bytes but {count} glyphs with indexToLocFormat={format} need {expected}",
                            loca.len()
                        ),
                    ));
                }
            }
        }
    } else if font.has_table("LOCA") && !font.has_table("loca") {
        out.push(Edition5Issue::warning(
            "tables.LOCA",
            "LOCA is present without GLYF; the legacy glyf/loca pair is used",
        ));
    }
    // Horizontal metrics context.
    if font.has_table("HMTX") {
        if !font.has_table("HHEA") {
            out.push(Edition5Issue::error(
                "tables.HHEA",
                "HMTX is present without HHEA; the extended metrics header is required",
            ));
        } else {
            match (font.hhea_profile(), font.glyph_count()) {
                (Ok(Some(h)), Ok(Some(n))) => {
                    if h.number_of_h_metrics == 0 || h.number_of_h_metrics > n {
                        out.push(Edition5Issue::error(
                            "HHEA.numberOfHMetrics",
                            format!(
                                "HHEA.numberOfHMetrics ({}) must be between 1 and the glyph count ({n})",
                                h.number_of_h_metrics
                            ),
                        ));
                    }
                }
                (Err(e), _) | (_, Err(e)) => {
                    out.push(Edition5Issue::error("HMTX", e.message));
                }
                _ => {}
            }
        }
        match font.hmtx_profile() {
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(e) => out.push(Edition5Issue::error("HMTX", e.message)),
        }
    }
    if font.has_table("VMTX") {
        if !font.has_table("VHEA") {
            out.push(Edition5Issue::error(
                "tables.VHEA",
                "VMTX is present without VHEA; the extended vertical metrics header is required",
            ));
        }
        match font.vmtx_profile() {
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(e) => out.push(Edition5Issue::error("VMTX", e.message)),
        }
    }
    // DMAP.
    if font.has_table("DMAP") || font.has_table("cmap") {
        match font.dmap() {
            Ok(Some(d)) => {
                let count = font.glyph_count().ok().flatten();
                if let Some(count) = count {
                    for (cp, gid) in d.mappings() {
                        if gid >= count {
                            out.push(Edition5Issue::error(
                                "DMAP",
                                format!(
                                    "DMAP maps U+{cp:04X} to glyph {gid} but the font has {count} glyphs"
                                ),
                            ));
                            break;
                        }
                    }
                    for (si, sub) in d.uvs_subtables().iter().enumerate() {
                        for rec in &sub.records {
                            for m in &rec.mappings {
                                if m.glyph_id >= count {
                                    out.push(Edition5Issue::error(
                                        format!("DMAP.uvs[{si}]"),
                                        format!(
                                            "DMAP format 15 maps U+{:04X} (selector U+{:04X}) to glyph {} but the font has {count} glyphs",
                                            m.unicode_value, rec.selector, m.glyph_id
                                        ),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(e) => out.push(Edition5Issue::error("DMAP", e.message)),
        }
    }
}

fn validate_avar2(font: &Font<'_>, out: &mut Vec<Edition5Issue>) {
    let Some(_data) = font.table_data("avar") else {
        return;
    };
    match font.avar() {
        Err(e) => out.push(Edition5Issue::error("avar", e.message)),
        Ok(Some(a)) => {
            if a.version.0 != 1 && a.version.0 != 2 {
                out.push(Edition5Issue::error(
                    "avar",
                    format!("Unsupported avar version {}.{}", a.version.0, a.version.1),
                ));
            }
            if a.version.0 == 2 && a.version.1 != 0 {
                out.push(Edition5Issue::error(
                    "avar",
                    format!(
                        "avar version 2 minor version must be 0, got {}",
                        a.version.1
                    ),
                ));
            }
            if a.version.0 == 2 {
                if let Ok(Some(fvar)) = font.fvar() {
                    if a.segment_maps.len() != fvar.axes.len() {
                        out.push(Edition5Issue::error(
                            "avar.axisSegmentMaps",
                            format!(
                                "avar has {} segment maps but fvar declares {} axes",
                                a.segment_maps.len(),
                                fvar.axes.len()
                            ),
                        ));
                    }
                }
                match &a.v2 {
                    Some(v2) => {
                        if v2.axis_index_map.is_none() && v2.var_store.is_none() {
                            out.push(Edition5Issue::warning(
                                "avar",
                                "avar version 2 has neither axisIndexMap nor varStore; it remaps no coordinates",
                            ));
                        }
                    }
                    None => out.push(Edition5Issue::error(
                        "avar",
                        "avar version 2 is missing its axisIndexMap/varStore offsets",
                    )),
                }
            } else if a.version.0 == 1 && a.v2.is_some() {
                out.push(Edition5Issue::error(
                    "avar",
                    "avar version 1 unexpectedly carries version 2 structures",
                ));
            }
        }
        Ok(None) => {}
    }
}

fn validate_varc(font: &Font<'_>, out: &mut Vec<Edition5Issue>) {
    if !font.has_table("VARC") {
        return;
    }
    let varc = match font.varc() {
        Ok(Some(v)) => v,
        Ok(None) => return,
        Err(e) => {
            out.push(Edition5Issue::error("VARC", e.message));
            return;
        }
    };
    if varc.version != (1, 0) {
        out.push(Edition5Issue::error(
            "VARC.version",
            format!(
                "VARC version must be 1.0, got {}.{}",
                varc.version.0, varc.version.1
            ),
        ));
    }
    if varc.coverage.len() != varc.glyph_records.len() {
        out.push(Edition5Issue::error(
            "VARC.coverage",
            format!(
                "VARC coverage has {} glyphs but {} glyph records exist",
                varc.coverage.len(),
                varc.glyph_records.len()
            ),
        ));
    }
    let glyph_count = font.glyph_count().ok().flatten();
    let axis_count = font
        .fvar()
        .ok()
        .flatten()
        .map(|f| f.axes.len())
        .or_else(|| {
            font.gvar_extended()
                .ok()
                .flatten()
                .map(|g| usize::from(g.axis_count))
        })
        .or_else(|| {
            font.table_data("gvar")
                .and_then(|d| d.get(4..6))
                .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
        });
    for (ci, comps) in varc.glyph_records.iter().enumerate() {
        for (k, c) in comps.iter().enumerate() {
            let at = format!("VARC.glyphs[{ci}].components[{k}]");
            if c.reserved_flags != 0 {
                out.push(Edition5Issue::error(
                    format!("{at}.flags"),
                    format!(
                        "VARC component has reserved flag bits set: 0x{:08x}",
                        c.reserved_flags
                    ),
                ));
            }
            if let Some(n) = glyph_count {
                if c.glyph_id >= n {
                    out.push(Edition5Issue::error(
                        format!("{at}.gid"),
                        format!(
                            "VARC component glyph id {} is out of range for {n} glyphs",
                            c.glyph_id
                        ),
                    ));
                }
            }
            if let Some(ci_cond) = c.condition_index {
                match &varc.conditions {
                    Some(list) if (ci_cond as usize) < list.len() => {}
                    Some(_) => out.push(Edition5Issue::error(
                        format!("{at}.conditionIndex"),
                        format!("conditionIndex {ci_cond} is out of range"),
                    )),
                    None => out.push(Edition5Issue::error(
                        format!("{at}.conditionIndex"),
                        "HAVE_CONDITION is set but the table has no conditionList",
                    )),
                }
            }
            if let Some(ai) = c.axis_indices_index {
                match &varc.axis_indices {
                    Some(list) if (ai as usize) < list.len() => {}
                    Some(_) => out.push(Edition5Issue::error(
                        format!("{at}.axisIndicesIndex"),
                        format!("axisIndicesIndex {ai} is out of range"),
                    )),
                    None => out.push(Edition5Issue::error(
                        format!("{at}.axisIndicesIndex"),
                        "HAVE_AXES is set but the table has no axisIndicesList",
                    )),
                }
                if let (Some(list), Some(ac)) = (&varc.axis_indices, axis_count) {
                    if let Some(axes) = list.get(ai as usize) {
                        for &axis in axes {
                            if usize::from(axis) >= ac {
                                out.push(Edition5Issue::error(
                                    format!("{at}.axisIndices"),
                                    format!("axis index {axis} is out of range for {ac} axes"),
                                ));
                            }
                        }
                    }
                }
            } else if c.axis_values_var_index.is_some() {
                out.push(Edition5Issue::error(
                    format!("{at}.axisValuesVarIndex"),
                    "axisValuesVarIndex is set without HAVE_AXES",
                ));
            }
            for (field, idx) in [
                ("axisValuesVarIndex", c.axis_values_var_index),
                ("transformVarIndex", c.transform_var_index),
            ] {
                if let Some(idx) = idx {
                    if idx != varc::NO_VARIATION_INDEX {
                        match &varc.multi_var_store {
                            Some(store) => {
                                let outer = (idx >> 16) as usize;
                                let inner = (idx & 0xFFFF) as usize;
                                let ok = store
                                    .item_data
                                    .get(outer)
                                    .is_some_and(|d| inner < d.delta_sets.len());
                                if !ok {
                                    out.push(Edition5Issue::error(
                                        format!("{at}.{field}"),
                                        format!("variation index {idx} (outer {outer}, inner {inner}) is out of range"),
                                    ));
                                }
                            }
                            None => out.push(Edition5Issue::error(
                                format!("{at}.{field}"),
                                "a variation index is set but the table has no multiVarStore",
                            )),
                        }
                    }
                }
            }
        }
    }
    if let Some(store) = &varc.multi_var_store {
        if store.format != 1 {
            out.push(Edition5Issue::error(
                "VARC.multiVarStore.format",
                format!(
                    "MultiItemVariationStore format must be 1, got {}",
                    store.format
                ),
            ));
        }
        for (di, data) in store.item_data.iter().enumerate() {
            for &ri in &data.region_indexes {
                if usize::from(ri) >= store.regions.len() {
                    out.push(Edition5Issue::error(
                        format!("VARC.multiVarStore.itemData[{di}]"),
                        format!("region index {ri} is out of range"),
                    ));
                    break;
                }
            }
        }
    }
}

fn validate_glyf_curves(font: &Font<'_>, out: &mut Vec<Edition5Issue>) {
    let uses_glyf = font.has_table("GLYF") || font.has_table("glyf");
    if !uses_glyf {
        return;
    }
    let format = font.head().ok().flatten().map(|h| h.glyph_data_format);
    if let Some(fmt) = format {
        if fmt != 0 && fmt != 1 {
            out.push(Edition5Issue::error(
                "head.glyphDataFormat",
                format!("head.glyphDataFormat is {fmt} but only formats 0 and 1 are defined"),
            ));
            return;
        }
    }
    // Cubic/conic formats are declared by head.glyphDataFormat = 1 (or the
    // uppercase GLYF table); a legacy format-0 glyf has no curve-flag rules to
    // check, so skip its per-glyph walk (it keeps OP_EDITION5/validation cheap
    // on large legacy fonts).
    if format != Some(1) && !font.has_table("GLYF") {
        return;
    }
    let outlines = match font.outlines() {
        Ok(Some(o)) if o.kind == super::OutlineKind::Glyf => o,
        Ok(_) => return,
        Err(e) => {
            out.push(Edition5Issue::error("glyf", e.message));
            return;
        }
    };
    // Only non-empty glyphs can carry curve flags; an empty glyph is a space.
    for (gid, glyph) in outlines.glyphs.iter().enumerate() {
        if glyph.len() < 10 {
            continue;
        }
        match outlines.decode_points(gid) {
            Ok(Some(decoded)) => {
                for v in curves::validate_outline(&decoded) {
                    out.push(Edition5Issue::error(
                        format!("glyf.glyph.{gid}"),
                        format!("glyph {gid}: {}", v.message),
                    ));
                }
            }
            Ok(None) => {}
            Err(e) => {
                out.push(Edition5Issue::error(
                    format!("glyf.glyph.{gid}"),
                    format!("glyph {gid}: {}", e.message),
                ));
            }
        }
    }
}

/// The 5th-edition inspection document (C ABI `OP_EDITION5`, additive): the
/// detected features, the extended table tags, the glyph count, VARC/avar
/// summaries and the [`validate`] findings, rendered as JSON.
pub fn report_json(font: &Font<'_>) -> crate::json::Json {
    use crate::json::{Json, obj};
    let f = font.edition5_features();
    let ext_tags: Vec<Json> = extended::PAIRS
        .iter()
        .filter(|(_, e)| font.has_table(e))
        .map(|(_, e)| Json::from(*e))
        .collect();
    let varc = match font.varc() {
        Ok(Some(v)) => {
            let components: usize = v.glyph_records.iter().map(Vec::len).sum();
            obj! {
                "version" => Json::Arr(vec![Json::from(v.version.0), Json::from(v.version.1)]),
                "covered_glyphs" => v.coverage.len(),
                "components" => components,
                "multi_var_store" => v.multi_var_store.is_some(),
                "conditions" => v.conditions.as_ref().map_or(0, Vec::len),
                "axis_indices" => v.axis_indices.as_ref().map_or(0, Vec::len),
            }
        }
        Ok(None) => Json::Null,
        Err(e) => obj! {"error" => e.message},
    };
    let avar = match font.avar() {
        Ok(Some(a)) => obj! {
            "version" => Json::Arr(vec![Json::from(a.version.0), Json::from(a.version.1)]),
            "segment_maps" => a.segment_maps.len(),
            "axis_index_map" => a.v2.as_ref().is_some_and(|v| v.axis_index_map.is_some()),
            "var_store" => a.v2.as_ref().is_some_and(|v| v.var_store.is_some()),
        },
        Ok(None) => Json::Null,
        Err(e) => obj! {"error" => e.message},
    };
    let glyph_count = font
        .glyph_count()
        .ok()
        .flatten()
        .map_or(Json::Null, Json::from);
    let validation: Vec<Json> = validate(font)
        .into_iter()
        .map(|e| {
            obj! {
                "location" => e.location,
                "message" => e.message,
                "severity" => if e.error { "error" } else { "warning" },
            }
        })
        .collect();
    obj! {
        "features" => obj! {
            "varc" => f.varc,
            "avar2" => f.avar2,
            "extended_tables" => f.extended_tables,
            "wide_glyphs" => f.wide_glyphs,
            "cubic_glyf" => f.cubic_glyf,
            "glyph_data_format" => f.glyph_data_format,
        },
        "extended_tables" => Json::Arr(ext_tags),
        "glyph_count" => glyph_count,
        "varc" => varc,
        "avar" => avar,
        "validation" => Json::Arr(validation),
    }
}
