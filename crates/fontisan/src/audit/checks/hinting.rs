//! `hinting` (Ruby `HintingCheck`): TrueType hint programs against `maxp`,
//! `gasp`, and the CFF/CFF2 Private DICT hinting hints.
//!
//! CFF quirks reproduced from the reference:
//!  * `Tables::Cff` and `Tables::Cff2` are mapped only for OpenType-flavored
//!    (`OTTO`) fonts, so TrueType-flavored fonts give no issue.
//!  * `Cff.read` parses eagerly and its failure raises out of the check
//!    (`Fontisan::CorruptedTableError: Failed to parse CFF table: ...`); only
//!    the Private DICT lookup is rescued (no issue).
//!  * has_blues needs an Array with at least one operand (one operand is a
//!    scalar); has_stems needs a scalar non-zero number (an Array raises on
//!    `zero?`, rescued to false).

use crate::audit::ruby::{check_error, need};
use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::{CffValue, Font};

pub const CODE: &str = "hinting";
const OTTO: u32 = 0x4F54_544F;

pub fn run(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if font.has_edition5_table("glyf") {
        truetype(font)
    } else if font.has_table("CFF ") || font.has_table("CFF2") {
        cff(font)
    } else {
        Ok(Vec::new())
    }
}

fn no_program(table: &str) -> Issue {
    let what = if table == "cvt" {
        "control values"
    } else {
        "pre-program"
    };
    Issue::new(
        CODE,
        Severity::Info,
        format!(
            "Font has 'fpgm' but no '{table}' table \u{2014} {what} are recommended for consistent hinting"
        ),
    )
    .at(format!("tables.{table}"))
}

fn truetype(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut issues = Vec::new();
    let has_fpgm = font.has_table("fpgm");
    let glyf_tag = if font.has_table("GLYF") {
        "GLYF"
    } else {
        "glyf"
    };
    if has_fpgm && font.table_nonempty(glyf_tag) {
        let maxp = need(font.maxp_profile(), "version_1_0?")?;
        if let Some(v1) = maxp.v1 {
            let (zones, stack) = (v1[4], v1[9]);
            if font.table_nonempty("fpgm") && stack == 0 {
                issues.push(
                    Issue::new(
                        CODE,
                        Severity::Warning,
                        "maxp.maxStackElements is 0 but the font has hinting instructions \u{2014} rendering may fail",
                    )
                    .at("maxp.max_stack_elements"),
                );
            }
            if !(1..=2).contains(&zones) {
                issues.push(
                    Issue::new(
                        CODE,
                        Severity::Warning,
                        format!(
                            "maxp.maxZones is {zones} but must be 1 or 2 per the OpenType spec"
                        ),
                    )
                    .at("maxp.max_zones"),
                );
            }
        }
    }
    if !font.has_table("prep") && has_fpgm {
        issues.push(no_program("prep"));
    }
    if !font.has_table("cvt ") && has_fpgm {
        issues.push(no_program("cvt"));
    }
    if !font.has_table("gasp") {
        issues.push(
            Issue::new(
                CODE,
                Severity::Info,
                "TrueType font has no 'gasp' table \u{2014} grid-fitting behavior per ppem is implementation-defined",
            )
            .at("tables.gasp"),
        );
    }
    Ok(issues)
}

fn cff(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if font.sfnt_version != OTTO {
        return Ok(Vec::new());
    }
    let private = if font.has_table("CFF2") {
        font.cff2_private_dict(0).map_err(check_error)?
    } else {
        let Some(cff) = font.cff().map_err(check_error)? else {
            return Ok(Vec::new());
        };
        cff.private_dict(0)
    };
    let Some(private) = private else {
        return Ok(Vec::new());
    };
    let has_blues = [6u16, 7]
        .iter()
        .any(|op| matches!(private.get(*op), Some(CffValue::Array(a)) if !a.is_empty()));
    let has_stems = [10u16, 11].iter().any(|op| match private.get(*op) {
        Some(CffValue::Scalar(n)) => !n.is_zero(),
        _ => false,
    });
    if has_blues || has_stems {
        return Ok(Vec::new());
    }
    Ok(vec![Issue::new(
        CODE,
        Severity::Info,
        "CFF Private DICT has no BlueValues or StdHW/StdVW \u{2014} alignment zones and stem widths are the primary hinting mechanism for CFF outlines",
    )
    .at("cff.private_dict")])
}
