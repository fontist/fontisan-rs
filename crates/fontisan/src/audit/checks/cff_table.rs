//! `ot_cff` (Ruby `CffTableCheck`): CFF and CFF2 CharStrings counts against
//! maxp.numGlyphs. The Name-INDEX-empty rule can never fire after a
//! successful parse.
use crate::audit::ruby::{check_error, need};
use crate::audit::types::{CheckError, Issue, Severity};
use crate::sfnt::Font;

pub const CODE: &str = "ot_cff";

pub fn run(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    if font.has_table("CFF2") {
        return cff2(font);
    }
    if !font.has_table("CFF ") {
        return Ok(vec![]);
    }
    let Some(count) = font.cff_charstring_count().map_err(check_error)? else {
        return Ok(vec![]);
    };
    charstrings_count_issue(font, count, "CFF ", "cff .charstrings")
}

fn cff2(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let Some(count) = font.cff2_charstring_count().map_err(check_error)? else {
        return Ok(vec![]);
    };
    charstrings_count_issue(font, count, "CFF2", "cff2.charstrings")
}

fn charstrings_count_issue(
    font: &Font<'_>,
    count: usize,
    tag: &str,
    location: &str,
) -> Result<Vec<Issue>, CheckError> {
    if !font.has_table("maxp") {
        return Ok(vec![]);
    }
    let maxp = need(font.maxp(), "num_glyphs")?.num_glyphs as usize;
    if count == maxp {
        return Ok(vec![]);
    }
    Ok(vec![
        Issue::new(
            CODE,
            Severity::Error,
            format!("{tag} CharStrings count ({count}) does not match maxp.numGlyphs ({maxp})"),
        )
        .at(location),
    ])
}
