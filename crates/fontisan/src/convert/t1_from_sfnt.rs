//! OTF → Type 1 (fontisan#192 gap 4, stage 2): the op-level conversion the
//! Ruby `CffToType1Converter` performs - parse the Type 2 charstring into
//! operations (stems counted as they arrive, hint masks consumed), rescale
//! coordinates to 1000 upm, extract the odd-stack width, and emit the Type 1
//! bytecode (hsbw prefix, walk, endchar) - then assemble the canonical PFB
//! with the source's names, FontInfo, Private entries and scaled FontBBox.

use crate::convert::ConvertError;
use crate::convert::t1write::Pfb;

const HSBW_ESCAPE: u8 = 12;
const HSBW_OP: u8 = 34;
const ENDCHAR: u8 = 14;

/// One parsed Type 2 operation: the operator name is the CFF byte meaning
/// the Ruby converter dispatches on.
#[derive(Clone, Debug)]
struct Op {
    name: OpName,
    operands: Vec<Num>,
}

/// A Type 2 operand as Ruby's CharStringParser yields it: integers stay
/// integers, 16.16 fixed-point values (the 255 escape) are Floats until
/// `encode_number` rounds them.
#[derive(Clone, Copy, Debug)]
enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    /// Ruby's `encode_number` prelude: `num.round unless num.is_a?(Integer)`.
    fn rounded(self) -> i64 {
        match self {
            Num::Int(v) => v,
            Num::Float(f) => f.round() as i64,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpName {
    Hstem,
    Vstem,
    Hstemhm,
    Vstemhm,
    Hintmask,
    Rmoveto,
    Hmoveto,
    Vmoveto,
    Rlineto,
    Hlineto,
    Vlineto,
    Rrcurveto,
    Vvcurveto,
    Hhcurveto,
    Hvcurveto,
    Vhcurveto,
    Rcurveline,
    Rlinecurve,
    Callsubr,
    Return,
    Endchar,
    Other,
}

const COORD_OPS: &[OpName] = &[
    OpName::Rmoveto,
    OpName::Hmoveto,
    OpName::Vmoveto,
    OpName::Rlineto,
    OpName::Hlineto,
    OpName::Vlineto,
    OpName::Rrcurveto,
    OpName::Hhcurveto,
    OpName::Hvcurveto,
    OpName::Vhcurveto,
    OpName::Rcurveline,
    OpName::Rlinecurve,
    OpName::Hstem,
    OpName::Vstem,
    OpName::Hstemhm,
    OpName::Vstemhm,
];

fn name_of(op: u32) -> OpName {
    match op {
        1 => OpName::Hstem,
        3 => OpName::Vstem,
        18 => OpName::Hstemhm,
        23 => OpName::Vstemhm,
        19 | 20 => OpName::Hintmask,
        21 => OpName::Rmoveto,
        22 => OpName::Hmoveto,
        4 => OpName::Vmoveto,
        5 => OpName::Rlineto,
        6 => OpName::Hlineto,
        7 => OpName::Vlineto,
        8 => OpName::Rrcurveto,
        26 => OpName::Vvcurveto,
        27 => OpName::Hhcurveto,
        31 => OpName::Hvcurveto,
        30 => OpName::Vhcurveto,
        24 => OpName::Rcurveline,
        25 => OpName::Rlinecurve,
        10 => OpName::Callsubr,
        11 => OpName::Return,
        14 => OpName::Endchar,
        _ => OpName::Other,
    }
}

/// The Type 2 charstring walk (Ruby's `CharStringParser#parse`): operands
/// accumulate until an operator byte; stems count as they arrive; hintmask
/// consumes `(stems + 7) / 8` mask bytes. A truncated operand is the
/// `CorruptedTableError` Ruby raises, message and all.
fn parse_charstring(data: &[u8]) -> Result<Vec<Op>, String> {
    let mut ops = Vec::new();
    let mut operands: Vec<Num> = Vec::new();
    let mut stems: usize = 0;
    let mut i = 0usize;
    while i < data.len() {
        let b0 = data[i];
        i += 1;
        if b0 <= 31 && b0 != 28 {
            let name = if b0 == 12 {
                if data.get(i).is_none() {
                    return Err(parse_error("Unexpected end of CharString"));
                }
                i += 1;
                // Escape operators are outside the converter's vocabulary;
                // they carry no mask or stems.
                OpName::Other
            } else {
                name_of(u32::from(b0))
            };
            if matches!(
                name,
                OpName::Hstem | OpName::Vstem | OpName::Hstemhm | OpName::Vstemhm
            ) {
                stems += operands.len() / 2;
            }
            if name == OpName::Hintmask {
                let mask = stems.div_ceil(8);
                i += mask;
            }
            ops.push(Op {
                name,
                operands: std::mem::take(&mut operands),
            });
        } else {
            let (value, consumed) =
                read_number(&data[i.saturating_sub(1)..]).map_err(|e| parse_error(&e))?;
            operands.push(value);
            i += consumed - 1;
        }
    }
    Ok(ops)
}

fn parse_error(detail: &str) -> String {
    format!("Failed to parse CharString: {detail}")
}

/// CFF number encodings (byte offsets relative to the first byte).
fn read_number(data: &[u8]) -> Result<(Num, usize), String> {
    let b = *data
        .first()
        .ok_or_else(|| "Unexpected end of CharString".to_string())?;
    match b {
        28 => {
            if data.len() < 3 {
                return Err("Unexpected end of CharString reading shortint".to_string());
            }
            Ok((Num::Int(i16::from_be_bytes([data[1], data[2]]) as i64), 3))
        }
        32..=246 => Ok((Num::Int(i64::from(b) - 139), 1)),
        247..=250 => {
            if data.len() < 2 {
                return Err("Unexpected end of CharString reading positive integer".to_string());
            }
            Ok((
                Num::Int(i64::from(b - 247) * 256 + i64::from(data[1]) + 108),
                2,
            ))
        }
        251..=254 => {
            if data.len() < 2 {
                return Err("Unexpected end of CharString reading negative integer".to_string());
            }
            Ok((
                Num::Int(-(i64::from(b - 251) * 256 + i64::from(data[1]) + 108)),
                2,
            ))
        }
        255 => {
            if data.len() < 5 {
                return Err("Unexpected end of CharString reading fixed-point".to_string());
            }
            Ok((
                Num::Float(
                    f64::from(i32::from_be_bytes([data[1], data[2], data[3], data[4]])) / 65536.0,
                ),
                5,
            ))
        }
        _ => Err(format!("Invalid CharString number byte: {b}")),
    }
}

/// Ruby's `Rational#round` (half away from zero) over num/den.
fn rational_round(num: i64, den: i64) -> i64 {
    if den <= 0 {
        return num.div_euclid(den.max(1));
    }
    let a = num.abs() * 2 + den;
    let q = a / (den * 2);
    if num >= 0 { q } else { -q }
}

/// Multiply every coordinate operand by the scale factor, rounding to whole
/// font units (Ruby's `apply_scale!`). Ruby only runs this when the scale
/// differs from 1; a Float operand rounds as a Float there (not as an
/// exact rational), matching the Integer/Float split of the parser.
fn apply_scale(ops: &mut [Op], num: i64, den: i64) {
    if num == den {
        return;
    }
    let scale = num as f64 / den as f64;
    for op in ops.iter_mut() {
        op.operands = op
            .operands
            .iter()
            .map(|v| {
                Num::Int(match v {
                    Num::Int(value) => rational_round(value * num, den),
                    Num::Float(value) => (value * scale).round() as i64,
                })
            })
            .collect();
    }
}

/// The odd-stack width before the first move (Ruby's `extract_width`). The
/// candidate operators are Ruby's list minus its `rrcurveline` typo — which
/// no parser ever yields — so `rrcurveto` is not a width anchor.
fn extract_width(ops: &[Op], default_width: i64) -> Num {
    if ops.is_empty() {
        return Num::Int(default_width);
    }
    let Some(idx) = ops.iter().position(|op| {
        matches!(
            op.name,
            OpName::Rmoveto
                | OpName::Hmoveto
                | OpName::Vmoveto
                | OpName::Rcurveline
                | OpName::Vvcurveto
                | OpName::Hhcurveto
        )
    }) else {
        return Num::Int(default_width);
    };
    let before: usize = ops[..idx].iter().map(|op| op.operands.len()).sum();
    if before % 2 == 1 {
        if let Some(first) = ops[idx].operands.first() {
            return *first;
        }
    }
    Num::Int(default_width)
}

/// Ruby's `CffToType1Converter#encode_number`: one cutoff at 107, then the
/// 255 escape - no 108..1131 two-byte form (that is the OTHER path's
/// encoder, `TTFToType1Converter#encode_number`, which t1write carries).
fn cff_encode_number(num: i64) -> Vec<u8> {
    if (-107..=107).contains(&num) {
        vec![(num + 139) as u8]
    } else {
        let num = if num < 0 { num + 32768 } else { num };
        vec![255, (num % 256) as u8, (num >> 8) as u8]
    }
}

fn push_number(out: &mut Vec<u8>, num: Num) {
    out.extend_from_slice(&cff_encode_number(num.rounded()));
}

/// The Type 1 byte conversion (Ruby's `convert_operations`).
fn convert_operations(ops: &[Op], width: Num) -> Vec<u8> {
    let mut out = cff_encode_number(0);
    push_number(&mut out, width);
    out.push(HSBW_ESCAPE);
    out.push(HSBW_OP);

    let mut first_move = true;
    let mut skip_first_operand = false;
    if !ops.is_empty() {
        if let Some(idx) = ops.iter().position(|op| {
            matches!(
                op.name,
                OpName::Rmoveto
                    | OpName::Hmoveto
                    | OpName::Vmoveto
                    | OpName::Rcurveline
                    | OpName::Vvcurveto
                    | OpName::Hhcurveto
            )
        }) {
            let before: usize = ops[..idx].iter().map(|op| op.operands.len()).sum();
            skip_first_operand = before % 2 == 1;
        }
    }

    for op in ops {
        if COORD_OPS.contains(&op.name) && op.operands.is_empty() {
            continue;
        }
        match op.name {
            OpName::Hstem | OpName::Vstem | OpName::Hstemhm | OpName::Vstemhm => {
                for val in &op.operands {
                    push_number(&mut out, *val);
                }
                out.push(stem_op_code(op.name));
            }
            OpName::Rmoveto => {
                let mut operands = op.operands.as_slice();
                if first_move && skip_first_operand && !operands.is_empty() {
                    operands = &operands[1..];
                    skip_first_operand = false;
                }
                if operands.len() >= 2 {
                    push_number(&mut out, operands[0]);
                    push_number(&mut out, operands[1]);
                    out.push(21);
                } else if operands.len() == 1 {
                    push_number(&mut out, operands[0]);
                    out.push(4);
                }
                first_move = false;
            }
            OpName::Hmoveto => {
                let mut operands = op.operands.as_slice();
                if first_move && skip_first_operand && !operands.is_empty() {
                    if operands.len() > 1 {
                        operands = &operands[..1];
                    }
                    skip_first_operand = false;
                }
                if let Some(&dx) = operands.first() {
                    push_number(&mut out, dx);
                }
                out.push(22);
                first_move = false;
            }
            OpName::Vmoveto => {
                if let Some(&dy) = op.operands.first() {
                    push_number(&mut out, dy);
                }
                out.push(4);
                first_move = false;
            }
            OpName::Rlineto => {
                if op.operands.len() < 2 {
                    continue;
                }
                push_number(&mut out, op.operands[0]);
                push_number(&mut out, op.operands[1]);
                out.push(5);
                first_move = false;
            }
            OpName::Hlineto => {
                if let Some(&dx) = op.operands.first() {
                    push_number(&mut out, dx);
                }
                out.push(6);
                first_move = false;
            }
            OpName::Vlineto => {
                if let Some(&dy) = op.operands.first() {
                    push_number(&mut out, dy);
                }
                out.push(7);
                first_move = false;
            }
            OpName::Rrcurveto => {
                if op.operands.len() < 6 {
                    continue;
                }
                for val in &op.operands[..6] {
                    push_number(&mut out, *val);
                }
                out.push(8);
                first_move = false;
            }
            OpName::Hhcurveto
            | OpName::Hvcurveto
            | OpName::Vhcurveto
            | OpName::Rcurveline
            | OpName::Rlinecurve => {
                for val in &op.operands {
                    push_number(&mut out, *val);
                }
                out.push(flex_op_code(op.name));
                first_move = false;
            }
            OpName::Callsubr | OpName::Return | OpName::Endchar => {
                out.push(subr_op_code(op.name));
                first_move = false;
            }
            OpName::Hintmask | OpName::Vvcurveto | OpName::Other => {
                first_move = false;
            }
        }
    }
    out.push(ENDCHAR);
    out
}

fn stem_op_code(name: OpName) -> u8 {
    match name {
        OpName::Hstem => 1,
        OpName::Vstem => 3,
        OpName::Hstemhm => 18,
        _ => 23,
    }
}

fn flex_op_code(name: OpName) -> u8 {
    match name {
        OpName::Hhcurveto => 27,
        OpName::Hvcurveto => 31,
        OpName::Vhcurveto => 30,
        OpName::Rcurveline => 24,
        _ => 25,
    }
}

fn subr_op_code(name: OpName) -> u8 {
    match name {
        OpName::Callsubr => 10,
        OpName::Return => 11,
        _ => 14,
    }
}

/// The otf → type1 conversion: the PFB bytes for an OTF source, mirroring
/// Ruby's `Type1Converter#convert_otf_to_type1` + `build_type1_data`.
pub fn otf_to_type1(tables: &[([u8; 4], Vec<u8>)]) -> Result<Vec<u8>, ConvertError> {
    let tag = |t: &[u8]| {
        tables
            .iter()
            .find(|(tag, _)| tag.as_slice() == t)
            .map(|(_, data)| data.as_slice())
    };
    let name_data = tag(b"name");
    let head_data = tag(b"head");
    let post_data = tag(b"post");
    let os2_data = tag(b"OS/2");
    let Some(cff_data) = tag(b"CFF ") else {
        return Err(ConvertError::transform("CFF table not found"));
    };

    let name = name_data.and_then(|d| crate::sfnt::tables::Name::parse(d).ok());
    let head = head_data.and_then(|d| crate::sfnt::tables::Head::parse(d).ok());
    let post = post_data.and_then(|d| crate::sfnt::tables::Post::parse(d).ok());
    let os2 = os2_data.and_then(|d| crate::sfnt::tables::Os2::parse(d).ok());
    let cff = crate::cffread::parse(cff_data)
        .map_err(|e| ConvertError::transform(format!("Failed to parse CFF table: {e}")))?;

    let psname = name
        .as_ref()
        .and_then(|n| n.english_name(6))
        .unwrap_or_else(|| "Untitled".to_string());
    let version = name
        .as_ref()
        .and_then(|n| n.english_name(5))
        .unwrap_or_else(|| "1.0".to_string());

    // fontinfo_of: version, FullName, FamilyName, [Copyright], ItalicAngle,
    // isFixedPitch, Weight - the rendered lines the PFB header writes.
    let mut fontinfo = vec![format!("/version ({version}) def")];
    let name_ref = name.as_ref();
    fontinfo.push(format!(
        "/FullName ({}) def",
        name_ref
            .and_then(|n| n.english_name(4))
            .unwrap_or_else(|| psname.clone())
    ));
    fontinfo.push(format!(
        "/FamilyName ({}) def",
        name_ref
            .and_then(|n| n.english_name(1))
            .unwrap_or_else(|| psname.clone())
    ));
    if let Some(copyright) = name_ref.and_then(|n| n.english_name(0)) {
        fontinfo.push(format!("/Copyright ({copyright}) def"));
    }
    let italic_angle = post
        .as_ref()
        .map_or(0.0, |p| f64::from(p.italic_angle_raw) / 65536.0);
    fontinfo.push(format!("/ItalicAngle {italic_angle:.6} def"));
    let fixed_pitch = post.as_ref().is_some_and(|p| p.is_fixed_pitch != 0);
    fontinfo.push(format!("/isFixedPitch {fixed_pitch} def"));
    let weight_class = os2.as_ref().map_or(0, |o| o.us_weight_class);
    let weight = if weight_class == 0 {
        "Regular".to_string()
    } else {
        WEIGHT_NAMES[((weight_class / 100).clamp(1, 9) - 1) as usize].to_string()
    };
    fontinfo.push(format!("/Weight ({weight}) def"));

    // bbox_of: the head box scaled to 1000 upm.
    let upm = i64::from(head.as_ref().map_or(0, |h| h.units_per_em));
    let scale = if upm > 0 { (1000, upm) } else { (1, 1) };
    let scaled = |v: i64| rational_round(v * scale.0, scale.1) as i32;
    let bbox = head.as_ref().map_or([0; 4], |h| {
        [
            scaled(i64::from(h.x_min)),
            scaled(i64::from(h.y_min)),
            scaled(i64::from(h.x_max)),
            scaled(i64::from(h.y_max)),
        ]
    });

    // private_entries_from: the CFF Private DICT's hint fields carried over.
    let op_value = |op: u32| -> Option<String> {
        let v = cff.private_ops.iter().find(|(o, _)| *o == op)?.1.as_slice();
        Some(match v.len() {
            1 => v[0].to_string(),
            _ => format!(
                "[{}]",
                v.iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        })
    };
    let mut private_entries: Vec<(&str, String)> = vec![
        ("BlueValues", "[0 0]".to_string()),
        ("password", "5839".to_string()),
        ("MinFeature", "{16 16}".to_string()),
    ];
    if cff.has_private {
        if let Some(blue) = op_value(6) {
            private_entries[0].1 = blue;
        }
        if let Some(hw) = op_value(10) {
            private_entries.push(("StdHW", hw));
        }
        if let Some(vw) = op_value(11) {
            private_entries.push(("StdVW", vw));
        }
        let force_bold = op_value(1214).unwrap_or_else(|| "false".to_string());
        private_entries.push(("ForceBold", force_bold));
    }

    // The converter's widths from the Private DICT (ops 21/20), scaled.
    let scalar = |op: u32| -> i64 {
        cff.private_ops
            .iter()
            .find(|(o, _)| *o == op)
            .and_then(|(_, v)| v.first())
            .copied()
            .unwrap_or(0)
    };
    let default = rational_round(scalar(20) * scale.0, scale.1);

    // Glyph names: the charset SIDs (standard strings + the font's String
    // INDEX), Ruby's dangling-SID and duplicate fallbacks, post table next.
    let mut names: Vec<String> = Vec::with_capacity(cff.charstrings.len());
    for gid in 0..cff.charstrings.len() {
        let mut name = charset_name(&cff, gid)
            .or_else(|| {
                post.as_ref()
                    .and_then(|p| p.glyph_names().get(gid).cloned())
            })
            .unwrap_or_else(|| format!("glyph{gid}"));
        if gid > 0 && (name == ".notdef" || names.contains(&name)) {
            name = format!("glyph{gid}");
        }
        names.push(name);
    }

    let mut charstrings = Vec::with_capacity(cff.charstrings.len());
    for (gid, cs) in cff.charstrings.iter().enumerate() {
        let mut ops = parse_charstring(cs).map_err(ConvertError::transform)?;
        apply_scale(&mut ops, scale.0, scale.1);
        let width = extract_width(&ops, default);
        charstrings.push((names[gid].as_str(), convert_operations(&ops, width)));
    }

    Pfb {
        psname: &psname,
        version: &version,
        fontinfo,
        bbox,
        private_entries,
        charstrings,
    }
    .write()
}

/// Ruby's `charset&.glyph_name(gid)`: nil when the charset has no name at
/// that position.
fn charset_name(cff: &crate::cffread::Cff, gid: usize) -> Option<String> {
    cff.charset_names.as_ref()?.get(gid)?.clone()
}

/// Ruby's `PFBGenerator::WEIGHT_NAMES`.
const WEIGHT_NAMES: [&str; 9] = [
    "Thin",
    "ExtraLight",
    "Light",
    "Regular",
    "Medium",
    "SemiBold",
    "Bold",
    "ExtraBold",
    "Black",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_operand_stays_float_until_encoded() {
        let ops = parse_charstring(&[255, 0, 0x3e, 0x80, 0x00, ENDCHAR]).unwrap();
        assert!(matches!(ops[0].operands[0], Num::Float(v) if v == 62.5));
    }

    #[test]
    fn scaled_fixed_point_rounds_as_a_float() {
        let mut ops = vec![Op {
            name: OpName::Hstem,
            operands: vec![Num::Float(62.5)],
        }];
        apply_scale(&mut ops, 1000, 2048);
        assert!(matches!(ops[0].operands[0], Num::Int(31)));
    }

    #[test]
    fn vstemhm_counts_stems_for_the_hintmask_length() {
        let data = [139, 139, 139, 139, 23, 19, 0x00, ENDCHAR];
        let ops = parse_charstring(&data).unwrap();
        let names: Vec<OpName> = ops.iter().map(|op| op.name).collect();
        assert_eq!(
            names,
            vec![OpName::Vstemhm, OpName::Hintmask, OpName::Endchar]
        );
    }

    #[test]
    fn extract_width_ignores_rrcurveto_as_a_move_anchor() {
        let ops = vec![
            Op {
                name: OpName::Hstem,
                operands: vec![Num::Int(5)],
            },
            Op {
                name: OpName::Rrcurveto,
                operands: vec![Num::Int(10); 6],
            },
            Op {
                name: OpName::Rmoveto,
                operands: vec![Num::Int(111), Num::Int(222)],
            },
        ];
        assert!(matches!(extract_width(&ops, 100), Num::Int(111)));
    }

    #[test]
    fn truncated_fixed_point_is_the_ruby_parse_error() {
        let err = parse_charstring(&[255, 0, 1]).unwrap_err();
        assert_eq!(
            err,
            "Failed to parse CharString: Unexpected end of CharString reading fixed-point"
        );
    }
}

#[cfg(test)]
mod vvwidth_dump {
    //! Dumps the per-glyph Type 1 charstrings for a fixture OTF, mirroring
    //! convert_cff's pipeline, for a byte-diff against the Ruby converter's
    //! output (fontist/fontisan corpus fixtures).
    use super::*;
    use crate::sfnt::tables::{Head, Name, Post};

    #[test]
    fn dump_source_sans3_charstrings() {
        let Some(path) = std::env::var_os("FONTISAN_T1_OTF") else {
            return; // fixture not provided
        };
        let input = std::fs::read(&path).expect("read fixture");
        let tag = |t: &[u8]| find_table(&input, t).map(|(start, len)| &input[start..start + len]);
        let cff_data = tag(b"CFF ").expect("CFF table");
        let cff = crate::cffread::parse(cff_data).expect("parse CFF");
        let name = tag(b"name").and_then(|d| Name::parse(d).ok());
        let post = tag(b"post").and_then(|d| Post::parse(d).ok());
        let head = tag(b"head").and_then(|d| Head::parse(d).ok());

        let upm = i64::from(head.as_ref().map_or(0, |h| h.units_per_em));
        let scale = if upm > 0 { (1000, upm) } else { (1, 1) };
        let default = rational_round(
            cff.private_ops
                .iter()
                .find(|(o, _)| *o == 20)
                .and_then(|(_, v)| v.first())
                .copied()
                .unwrap_or(0)
                * scale.0,
            scale.1,
        );

        let mut out = std::collections::BTreeMap::new();
        for (gid, cs) in cff.charstrings.iter().enumerate() {
            let mut ops = parse_charstring(cs).expect("parse charstring");
            apply_scale(&mut ops, scale.0, scale.1);
            let width = extract_width(&ops, default);
            let bytes = convert_operations(&ops, width);
            out.insert(format!("glyph{gid}"), bytes);
        }
        let _ = (name, post);
        let dump: Vec<String> = out
            .iter()
            .map(|(name, bytes)| format!("{name} {}", bytes.len()))
            .collect();
        std::fs::write(
            std::env::var("FONTISAN_T1_DUMP")
                .unwrap_or_else(|_| "/tmp/t1-parity/rust-charstrings.txt".into()),
            dump.join("\n"),
        )
        .expect("write dump");
        // also the raw bytes, concatenated in the same order
        let all: Vec<u8> = out.values().flatten().copied().collect();
        std::fs::write(
            std::env::var("FONTISAN_T1_RAW")
                .unwrap_or_else(|_| "/tmp/t1-parity/rust-raw.bin".into()),
            all,
        )
        .expect("write raw");
    }

    fn find_table(data: &[u8], tag: &[u8]) -> Option<(usize, usize)> {
        let num = u16::from_be_bytes([data[4], data[5]]) as usize;
        for i in 0..num {
            let off = 12 + i * 16;
            if &data[off..off + 4] == tag {
                let start = u32::from_be_bytes([
                    data[off + 8],
                    data[off + 9],
                    data[off + 10],
                    data[off + 11],
                ]) as usize;
                let len = u32::from_be_bytes([
                    data[off + 12],
                    data[off + 13],
                    data[off + 14],
                    data[off + 15],
                ]) as usize;
                return Some((start, len));
            }
        }
        None
    }
}
