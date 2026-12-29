//! `hinting_bytecode` (Ruby `HintingBytecodeCheck`): bounded verification of
//! TrueType hinting bytecode and CFF/CFF2 hint operators. Emits structured
//! issues instead of raising on malformed data; execution is bounded by the
//! verifiers' step/depth limits.

use crate::audit::types::{CheckError, Issue};
use crate::hints::bytecode_verifier::{BytecodeVerifier, BytecodeVerifierOptions};
use crate::hints::cff_hint_verifier::CffHintVerifier;
use crate::sfnt::{Font, Maxp, OutlineKind};

pub const CODE: &str = "hinting_bytecode";

pub fn run(font: &Font<'_>) -> Result<Vec<Issue>, CheckError> {
    let mut issues = Vec::new();
    if font.has_table("glyf") {
        issues.extend(verify_truetype(font));
    }
    if font.has_table("CFF ") || font.has_table("CFF2") {
        issues.extend(verify_cff(font));
    }
    Ok(issues)
}

fn verify_truetype(font: &Font<'_>) -> Vec<Issue> {
    let maxp = font.maxp().ok().flatten();
    let fpgm = font.fpgm().map(|program| program.instructions);
    let prep = font.hint_prep_bytes();
    let cvt_count = font.cvt().map_or(0, |cvt| cvt.values.len());
    let axis_count = font
        .fvar()
        .ok()
        .flatten()
        .map_or(0, |fvar| fvar.axes.len());
    let (max_stack, max_zones, max_function_defs, max_instruction_defs) = match &maxp {
        Some(maxp) => (
            Some(maxp.v1.map_or(0, |v| i64::from(v[9]))),
            Some(maxp.v1.map_or(0, |v| i64::from(v[4]))),
            Some(maxp.v1.map_or(0, |v| i64::from(v[7]))),
            Some(maxp.v1.map_or(0, |v| i64::from(v[8]))),
        ),
        None => (None, None, None, None),
    };
    let glyphs = glyph_instructions(font, maxp.as_ref());
    let refs: Vec<(usize, &[u8])> = glyphs
        .iter()
        .map(|(gid, bytes)| (*gid, bytes.as_slice()))
        .collect();
    let mut verifier = BytecodeVerifier::new(BytecodeVerifierOptions {
        max_stack,
        cvt_count,
        max_zones,
        max_function_defs,
        max_instruction_defs,
        axis_count,
        ..BytecodeVerifierOptions::default()
    });
    verifier
        .verify(fpgm.as_deref(), prep.as_deref(), &refs)
        .into_iter()
        .map(|finding| Issue::new(CODE, finding.severity, finding.message).at(finding.location))
        .collect()
}

fn glyph_instructions(font: &Font<'_>, maxp: Option<&Maxp>) -> Vec<(usize, Vec<u8>)> {
    let Some(maxp) = maxp else {
        return Vec::new();
    };
    if !font.has_table("glyf") || !font.has_table("loca") || !font.has_table("head") {
        return Vec::new();
    }
    let outlines = match font.outlines() {
        Ok(Some(outlines)) if outlines.kind == OutlineKind::Glyf => outlines,
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for gid in 0..usize::from(maxp.num_glyphs) {
        if let Ok(bytes) = outlines.glyf_instructions(gid) {
            if !bytes.is_empty() {
                out.push((gid, bytes));
            }
        }
    }
    out
}

fn verify_cff(font: &Font<'_>) -> Vec<Issue> {
    CffHintVerifier::new()
        .verify_font(font)
        .into_iter()
        .map(|finding| Issue::new(CODE, finding.severity, finding.message).at(finding.location))
        .collect()
}
