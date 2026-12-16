//! Type 1 → OpenType (CFF) / TrueType conversion: the port of Ruby's
//! `Type1Converter` path, including its `CharStringConverter` (the Type 1
//! CharString parser's operator/number handling as written, not the Adobe
//! spec), its table builders and the `CffTableBuilder` layout.

use super::outline_t2o;
use super::{ConvertError, Tables};
use crate::t1read::{self, Type1Font};
use std::collections::BTreeMap;

fn u16_be(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}

fn i16_be(v: i64) -> [u8; 2] {
    (v as i16).to_be_bytes()
}

fn u32_be(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

// ---- CharStringConverter --------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Hstem,
    Vstem,
    Rlineto,
    Hlineto,
    Vlineto,
    Rrcurveto,
    Callsubr,
    Return,
    Endchar,
    Rmoveto,
    Hmoveto,
    Vhcurveto,
    Hvcurveto,
    Seac,
    Sbw,
    Hsbw,
    Div,
    Callgsubr,
    Vmoveto,
}

#[derive(Clone, Debug)]
enum Cmd {
    Num(i64),
    Op(Op),
}

#[derive(Clone, Copy, Debug)]
struct Seac {
    base: i64,
    accent: i64,
    adx: i64,
    ady: i64,
}

fn op_for_byte(byte: u8) -> Option<Op> {
    match byte {
        1 => Some(Op::Hstem),
        3 => Some(Op::Vstem),
        4 => Some(Op::Vmoveto),
        5 => Some(Op::Rlineto),
        6 => Some(Op::Hlineto),
        7 => Some(Op::Vlineto),
        8 => Some(Op::Rrcurveto),
        10 => Some(Op::Callsubr),
        11 => Some(Op::Return),
        14 => Some(Op::Endchar),
        21 => Some(Op::Rmoveto),
        22 => Some(Op::Hmoveto),
        30 => Some(Op::Vhcurveto),
        31 => Some(Op::Hvcurveto),
        _ => None,
    }
}

fn op_for_two_byte(byte: Option<u8>) -> Option<Op> {
    match byte {
        Some(6) => Some(Op::Seac),
        Some(7) => Some(Op::Sbw),
        Some(34) => Some(Op::Hsbw),
        Some(36) => Some(Op::Div),
        Some(5) => Some(Op::Callgsubr),
        _ => None,
    }
}

fn parse_seac(commands: &[Cmd]) -> Option<Seac> {
    let nums: Vec<i64> = commands
        .iter()
        .filter_map(|c| match c {
            Cmd::Num(n) => Some(*n),
            _ => None,
        })
        .collect();
    if nums.len() < 5 {
        return None;
    }
    let n = nums.len();
    Some(Seac {
        base: nums[n - 2],
        accent: nums[n - 1],
        adx: nums[n - 3],
        ady: nums[n - 4],
    })
}

/// Ruby `CharStringParser#parse` (its operator map and number handling).
fn parse_charstring(cs: &[u8]) -> (Vec<Cmd>, Option<Seac>) {
    let mut commands = Vec::new();
    let mut seac = None;
    let mut i = 0usize;
    while i < cs.len() {
        let byte = cs[i];
        if byte <= 31 {
            let op = if byte == 12 {
                op_for_two_byte(cs.get(i + 1).copied())
            } else {
                op_for_byte(byte)
            };
            if let Some(op) = op {
                commands.push(Cmd::Op(op));
                if op == Op::Seac {
                    seac = parse_seac(&commands);
                }
            }
            if seac.is_some() {
                break;
            }
            i += 1;
        } else if byte == 255 {
            let b1 = i64::from(cs.get(i + 1).copied().unwrap_or(0));
            let b2 = i64::from(cs.get(i + 2).copied().unwrap_or(0));
            let mut num = b1 | (b2 << 8);
            if num >= 32768 {
                num -= 32768;
            }
            commands.push(Cmd::Num(num));
            i += 3;
        } else if (32..=246).contains(&byte) {
            commands.push(Cmd::Num(i64::from(byte) - 139));
            i += 1;
        } else {
            i += 1;
        }
    }
    (commands, seac)
}

fn encode_cff_number(value: i64) -> Vec<u8> {
    if (-107..=107).contains(&value) {
        vec![(value + 139) as u8]
    } else if (108..=1131).contains(&value) {
        let v = value - 108;
        vec![((v >> 8) + 247) as u8, (v & 0xFF) as u8]
    } else if (-1131..=-108).contains(&value) {
        let v = -value - 108;
        vec![((v >> 8) + 251) as u8, (v & 0xFF) as u8]
    } else if (-32768..=32767).contains(&value) {
        vec![255, ((value >> 8) & 0xFF) as u8, (value & 0xFF) as u8, 0, 0]
    } else {
        // Ruby raises Fontisan::Error here; the parser never yields such values.
        Vec::new()
    }
}

fn encode_cff_operator(op_code: u8) -> Vec<u8> {
    if op_code > 31 && op_code != 12 {
        vec![12, op_code - 12]
    } else {
        vec![op_code]
    }
}

fn op_to_cff(op: Op) -> Option<u8> {
    Some(match op {
        Op::Hmoveto => 22,
        Op::Vmoveto => 4,
        Op::Rlineto => 5,
        Op::Hlineto => 6,
        Op::Vlineto => 7,
        Op::Rrcurveto => 8,
        Op::Hvcurveto => 31,
        Op::Vhcurveto => 30,
        Op::Hstem => 1,
        Op::Vstem => 3,
        Op::Endchar => 14,
        Op::Callsubr => 10,
        Op::Return => 11,
        Op::Seac => 12,
        // Absent from Ruby's TYPE1_TO_CFF hash (or handled before conversion).
        Op::Rmoveto | Op::Sbw | Op::Hsbw | Op::Div | Op::Callgsubr => return None,
    })
}

fn convert_commands(commands: &[Cmd]) -> Vec<u8> {
    let mut result = Vec::new();
    for c in commands {
        match c {
            Cmd::Num(n) => result.extend(encode_cff_number(*n)),
            Cmd::Op(op) => {
                if let Some(code) = op_to_cff(*op) {
                    result.extend(encode_cff_operator(code));
                }
            }
        }
    }
    result
}

fn delete_suffix_0e(b: &[u8]) -> &[u8] {
    b.strip_suffix(&[0x0E]).unwrap_or(b)
}

fn convert_charstring(cs: &[u8], font: &Type1Font) -> Vec<u8> {
    let (commands, seac) = parse_charstring(cs);
    if let Some(seac) = seac {
        return expand_seac(seac, font);
    }
    convert_commands(&commands)
}

fn expand_seac(seac: Seac, font: &Type1Font) -> Vec<u8> {
    let Some(base_name) = t1read::standard_encoding_name(seac.base) else {
        return vec![14];
    };
    let Some(accent_name) = t1read::standard_encoding_name(seac.accent) else {
        return vec![14];
    };
    let (Some(base_cs), Some(accent_cs)) = (font.glyph(base_name), font.glyph(accent_name)) else {
        return vec![14];
    };
    let base_cff = convert_charstring(base_cs, font);
    let accent_cff = convert_charstring(accent_cs, font);
    let mut io = Vec::new();
    io.extend_from_slice(delete_suffix_0e(&base_cff));
    if seac.adx != 0 {
        io.extend(encode_cff_number(seac.adx));
    }
    if seac.ady != 0 {
        io.extend(encode_cff_number(seac.ady));
    }
    io.extend_from_slice(delete_suffix_0e(&accent_cff));
    io.push(14);
    io
}

fn convert_charstrings(font: &Type1Font) -> Vec<(String, Vec<u8>)> {
    font.charstrings
        .iter()
        .map(|(name, cs)| (name.clone(), convert_charstring(cs, font)))
        .collect()
}

// ---- table builders -------------------------------------------------------

fn build_head_table(font: &Type1Font) -> Vec<u8> {
    let bbox = font.font.font_bbox;
    let version_str = font
        .font
        .version
        .clone()
        .unwrap_or_else(|| "001.000".into());
    let parts: Vec<&str> = version_str.split('.').collect();
    let major = parts
        .first()
        .map(|s| t1read::ruby_to_i(s.as_bytes()))
        .unwrap_or(0);
    let minor = parts
        .get(1)
        .map(|s| t1read::ruby_to_i(s.as_bytes()))
        .unwrap_or(0);
    let version = major as f64 + (minor as f64 / 1000.0);
    let integer_part = version.trunc() as i64;
    let fractional_part = ((version - integer_part as f64) * 65536.0).trunc() as i64;
    let version_raw = ((integer_part << 16) | fractional_part) as u32;

    let mut data = Vec::new();
    data.extend(u32_be(version_raw));
    data.extend(u32_be(0x0001_0000));
    data.extend(u32_be(0));
    data.extend(u32_be(0x5F0F_3CF5));
    data.extend(u16_be(0));
    data.extend(u16_be(1000));
    data.extend(1_577_836_800u64.to_be_bytes());
    data.extend(1_577_836_800u64.to_be_bytes());
    for v in bbox {
        data.extend(i16_be(v));
    }
    data.extend(u16_be(0));
    data.extend(u16_be(8));
    data.extend(i16_be(2));
    data.extend(i16_be(0));
    data.extend(i16_be(0));
    data
}

fn build_hhea_table(font: &Type1Font) -> Vec<u8> {
    let bbox = font.font.font_bbox;
    let blue = &font.private.blue_values;
    let ascent = if blue.len() >= 4 {
        blue[3]
    } else if blue.len() >= 3 {
        blue[2]
    } else {
        bbox[3]
    };
    let descent = if blue.len() >= 2 {
        blue[0]
    } else if blue.len() >= 1 {
        blue[0]
    } else {
        bbox[1]
    };
    let descent = descent.min(-1);
    let advance_max = (bbox[2] - bbox[0]) + 100;
    let num_glyphs = font.charstrings.len().max(1);

    let mut data = Vec::new();
    data.extend(u32_be(0x0001_0000));
    data.extend(i16_be(ascent));
    data.extend(i16_be(descent));
    data.extend(i16_be(0));
    data.extend(u16_be(advance_max as u16));
    data.extend(i16_be(bbox[0]));
    data.extend(i16_be(0));
    data.extend(i16_be(bbox[2]));
    data.extend(i16_be(1));
    data.extend(i16_be(0));
    data.extend(i16_be(0));
    data.extend([0u8; 8]);
    data.extend(i16_be(0));
    data.extend(u16_be(num_glyphs as u16));
    data
}

fn build_maxp_table(font: &Type1Font) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend(u32_be(0x0000_5000));
    data.extend(u16_be(font.charstrings.len().max(1) as u16));
    data
}

fn utf16be(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for unit in s.encode_utf16() {
        out.extend_from_slice(&unit.to_be_bytes());
    }
    out
}

fn build_name_table(font: &Type1Font) -> Vec<u8> {
    let d = &font.font;
    let font_name = d.font_name.clone().unwrap_or_else(|| "Unnamed".to_string());
    let family_name = d
        .family_name
        .clone()
        .or_else(|| d.font_name.clone())
        .unwrap_or_else(|| font_name.clone());
    let full_name = d
        .full_name
        .clone()
        .or_else(|| d.family_name.clone())
        .or_else(|| d.font_name.clone())
        .unwrap_or_else(|| family_name.clone());
    let version = d.version.clone().unwrap_or_else(|| "001.000".to_string());
    let copyright = d.copyright.clone().unwrap_or_default();
    let postscript_name = font_name.clone();
    let weight = d.weight.clone().unwrap_or_else(|| "Regular".to_string());
    let notice = d.notice.clone().unwrap_or_default();

    let records: Vec<(u16, String)> = vec![
        (0, copyright.clone()),
        (1, family_name),
        (2, weight),
        (3, format!("{version};{copyright};{postscript_name}")),
        (4, full_name),
        (5, version),
        (6, postscript_name),
        (7, notice),
    ];
    let records: Vec<(u16, String)> = records.into_iter().filter(|(_, s)| !s.is_empty()).collect();
    let mut storage = Vec::new();
    let mut encoded: Vec<(u16, Vec<u8>, u16)> = Vec::new();
    for (name_id, string) in &records {
        let bytes = utf16be(string);
        let offset = storage.len();
        storage.extend_from_slice(&bytes);
        encoded.push((*name_id, bytes, offset as u16));
    }
    let mut data = Vec::new();
    data.extend(u16_be(0));
    data.extend(u16_be(encoded.len() as u16));
    data.extend(u16_be((6 + encoded.len() * 12) as u16));
    for (name_id, bytes, offset) in &encoded {
        data.extend(u16_be(3));
        data.extend(u16_be(1));
        data.extend(u16_be(0x0409));
        data.extend(u16_be(*name_id));
        data.extend(u16_be(bytes.len() as u16));
        data.extend(u16_be(*offset));
    }
    data.extend(storage);
    data
}

fn weight_class(weight: &str) -> u16 {
    let w = weight.to_lowercase();
    if w.contains("thin") {
        100
    } else if w.contains("extralight") {
        200
    } else if w.contains("light") {
        300
    } else if w.contains("regular") || w.contains("normal") {
        400
    } else if w.contains("medium") {
        400
    } else if w.contains("semibold") || w.contains("semib") {
        600
    } else if w.contains("extrabold") {
        800
    } else if w.contains("bold") {
        700
    } else if w.contains("black") || w.contains("heavy") {
        900
    } else {
        400
    }
}

fn build_os2_table(font: &Type1Font) -> Vec<u8> {
    let bbox = font.font.font_bbox;
    let blue = &font.private.blue_values;
    let weight = font
        .font
        .weight
        .clone()
        .unwrap_or_else(|| "Medium".to_string());
    let wc = weight_class(&weight);
    let avg_width = ((bbox[2] - bbox[0]) as f64 * 0.5).trunc() as i64;

    let mut data = Vec::new();
    data.extend(u16_be(4));
    data.extend(i16_be(avg_width));
    data.extend(u16_be(wc));
    data.extend(u16_be(5));
    data.extend(u16_be(0));
    for v in [650i64, 600, 0, 75, 650, 600, 0, 350, 50, 300] {
        data.extend(i16_be(v));
    }
    data.extend(i16_be(0));
    data.extend([2u8, 11, 5, 5, 2, 5, 5, 5, 4, 3]);
    data.extend(u32_be(1));
    data.extend(u32_be(0));
    data.extend(u32_be(0));
    data.extend(u32_be(0));
    data.extend(b"UKWN");
    let fs_selection: u16 = if (400..=500).contains(&wc) {
        0x40
    } else if wc >= 700 {
        0x20
    } else {
        0
    };
    data.extend(u16_be(fs_selection));
    data.extend(u16_be(32));
    data.extend(u16_be(0xFFFD));
    let typo_ascender = if blue.len() >= 4 { blue[3] } else { bbox[3] };
    let typo_descender = if blue.len() >= 2 { blue[0] } else { bbox[1] };
    let typo_descender = typo_descender.min(-1);
    data.extend(i16_be(typo_ascender));
    data.extend(i16_be(typo_descender));
    data.extend(i16_be(0));
    data.extend(u16_be(bbox[3].max(1000) as u16));
    data.extend(u16_be((-bbox[1]).max(200) as u16));
    data.extend(u32_be(1));
    data.extend(u32_be(0));
    data.extend(i16_be(500));
    data.extend(i16_be(700));
    data.extend(u16_be(0));
    data.extend(u16_be(32));
    data.extend(u16_be(0));
    data
}

fn build_post_table(font: &Type1Font) -> Vec<u8> {
    let d = &font.font;
    let italic_angle = d.italic_angle.unwrap_or(0);
    let angle_raw = (italic_angle as f64 * 65536.0).trunc() as u32;
    let underline_position = d.underline_position.unwrap_or(-100);
    let underline_thickness = d.underline_thickness.unwrap_or(50);
    let fixed = if d.is_fixed_pitch.unwrap_or(false) {
        1u32
    } else {
        0
    };
    let mut data = Vec::new();
    data.extend(u32_be(0x0003_0000));
    data.extend(u32_be(angle_raw));
    data.extend(i16_be(underline_position));
    data.extend(i16_be(underline_thickness));
    data.extend(u32_be(fixed));
    data.extend(u32_be(0));
    data.extend(u32_be(0));
    data.extend(u32_be(0));
    data.extend(u32_be(0));
    data
}

fn hsbw_of(bytes: &[u8]) -> Vec<i64> {
    let mut numbers = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() && numbers.len() < 2 {
        let v = bytes[i];
        match v {
            32..=246 => {
                numbers.push(i64::from(v) - 139);
                i += 1;
            }
            247..=250 => {
                let b = i64::from(bytes.get(i + 1).copied().unwrap_or(0));
                numbers.push(((i64::from(v) - 247) << 8) + b + 108);
                i += 2;
            }
            251..=254 => {
                let b = i64::from(bytes.get(i + 1).copied().unwrap_or(0));
                numbers.push(-((i64::from(v) - 251) << 8) - b - 108);
                i += 2;
            }
            255 => {
                if let Some(s) = bytes.get(i + 1..i + 5) {
                    let raw = u32::from_be_bytes([s[0], s[1], s[2], s[3]]);
                    let signed = if raw >= 0x8000_0000 {
                        i64::from(raw) - (1i64 << 32)
                    } else {
                        i64::from(raw)
                    };
                    numbers.push((signed as f64 / 65536.0).round() as i64);
                }
                i += 5;
            }
            _ => i += 1,
        }
    }
    numbers
}

fn build_hmtx_table(charstrings: &[Vec<u8>]) -> Vec<u8> {
    let mut data = Vec::new();
    for cs in charstrings {
        let nums = hsbw_of(cs);
        let width = nums.get(1).copied().unwrap_or(0);
        data.extend(u16_be(width.max(0) as u16));
        data.extend(i16_be(0));
    }
    data
}

fn build_cmap_format4(map: &BTreeMap<u32, u32>) -> Vec<u8> {
    struct Segment {
        start: u32,
        end: u32,
        start_glyph: u32,
        glyphs: Vec<u32>,
    }
    let mut segments: Vec<Segment> = Vec::new();
    for (&unicode, &gid) in map {
        if let Some(cur) = segments.last_mut() {
            if unicode == cur.end + 1 && gid == cur.glyphs.last().copied().unwrap_or(0) + 1 {
                cur.end = unicode;
                cur.glyphs.push(gid);
                continue;
            }
        }
        segments.push(Segment {
            start: unicode,
            end: unicode,
            start_glyph: gid,
            glyphs: vec![gid],
        });
    }
    segments.push(Segment {
        start: 0xFFFF,
        end: 0xFFFF,
        start_glyph: 0,
        glyphs: vec![0],
    });
    let seg_count = segments.len() as u32;
    let seg_count_x2 = seg_count * 2;
    let entry_selector = (seg_count as f64).log2().floor() as u32;
    let search_range = (1u32 << entry_selector) * 2;
    let range_shift = (seg_count as i64 - (search_range as i64) / 2) * 2;

    let mut data = Vec::new();
    data.extend(u16_be(4));
    let placeholder_length = 14 + seg_count * 8 + seg_count * 2 + 100;
    data.extend(u16_be(placeholder_length as u16));
    data.extend(u16_be(0));
    data.extend(u16_be(seg_count_x2 as u16));
    data.extend(u16_be(search_range as u16));
    data.extend(u16_be(entry_selector as u16));
    data.extend(u16_be(range_shift as u16));

    let mut end_codes = Vec::new();
    let mut start_codes = Vec::new();
    let mut id_deltas = Vec::new();
    let mut id_range_offsets = Vec::new();
    let mut glyph_id_array: Vec<u32> = Vec::new();
    for seg in &segments {
        end_codes.push(seg.end);
        start_codes.push(seg.start);
        if seg.start == 0xFFFF {
            id_deltas.push(1i64);
            id_range_offsets.push(0u32);
        } else if seg.end - seg.start == seg.glyphs.len() as u32 - 1 {
            id_deltas.push(i64::from(seg.start_glyph) - i64::from(seg.start));
            id_range_offsets.push(0);
        } else {
            id_deltas.push(0);
            id_range_offsets.push((glyph_id_array.len() as u32) * 2 + 2);
            glyph_id_array.extend_from_slice(&seg.glyphs);
        }
    }
    for code in end_codes {
        data.extend(u16_be(code as u16));
    }
    data.extend(u16_be(0));
    for code in start_codes {
        data.extend(u16_be(code as u16));
    }
    for delta in id_deltas {
        data.extend(i16_be(delta));
    }
    for off in id_range_offsets {
        data.extend(u16_be(off as u16));
    }
    for gid in glyph_id_array {
        data.extend(u16_be(gid as u16));
    }
    let length = data.len() as u16;
    data[2..4].copy_from_slice(&length.to_be_bytes());
    data
}

fn build_cmap_table(font: &Type1Font) -> Vec<u8> {
    let glyph_names = font.glyph_names();
    let mut map: BTreeMap<u32, u32> = BTreeMap::new();
    for (idx, name) in glyph_names.iter().enumerate() {
        let mut unicode = t1read::agl_unicode_for_name(name);
        if unicode.is_none() && idx < 128 {
            unicode = Some(idx as u64);
        }
        if let Some(u) = unicode {
            if u <= 0xFFFF {
                map.entry(u as u32).or_insert(idx as u32);
            }
        }
    }
    map.entry(0).or_insert(0);
    let subtable = build_cmap_format4(&map);
    let mut data = Vec::new();
    data.extend(u16_be(0));
    data.extend(u16_be(1));
    data.extend(u16_be(3));
    data.extend(u16_be(1));
    data.extend(u32_be(12));
    data.extend(subtable);
    data
}

// ---- conversion -----------------------------------------------------------

/// Ruby `Type1Converter#convert_type1_to_otf`.
pub(crate) fn to_otf_tables(font: &Type1Font) -> Result<Tables, ConvertError> {
    let cff_charstrings = convert_charstrings(font);
    let values: Vec<Vec<u8>> = cff_charstrings.into_iter().map(|(_, cs)| cs).collect();
    let font_name = font.font.font_name.clone().unwrap_or_default().into_bytes();
    let cff_data = outline_t2o::cff::cff_table(&values, font_name);

    let mut tables: Tables = Vec::new();
    tables.push((*b"head", build_head_table(font)));
    tables.push((*b"hhea", build_hhea_table(font)));
    tables.push((*b"maxp", build_maxp_table(font)));
    tables.push((*b"name", build_name_table(font)));
    tables.push((*b"OS/2", build_os2_table(font)));
    tables.push((*b"post", build_post_table(font)));
    tables.push((*b"cmap", build_cmap_table(font)));
    tables.push((*b"hmtx", build_hmtx_table(&values)));
    tables.push((*b"CFF ", cff_data));
    Ok(tables)
}

/// The production-profile checks that can fail on a Type 1 converter's
/// output: the name/OS2/head/hhea rules depend on the source's parsed
/// dictionary (bbox, blue values, font name); the rest of the generated
/// tables are fixed values that pass.
fn validate_output(font: &Type1Font) -> Result<(), ConvertError> {
    let bbox = font.font.font_bbox;
    let blue = &font.private.blue_values;
    let name = font
        .font
        .font_name
        .clone()
        .unwrap_or_else(|| "Unnamed".to_string());
    let mut errors = Vec::new();
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        errors.push("Table 'name' failed validation");
    }
    let typo_ascender = if blue.len() >= 4 { blue[3] } else { bbox[3] };
    if typo_ascender <= 0 {
        errors.push("Table 'OS/2' failed validation");
    }
    if !(bbox[0] < bbox[2] && bbox[1] < bbox[3]) {
        errors.push("Table 'head' failed validation");
    }
    let hhea_ascent = if blue.len() >= 4 {
        blue[3]
    } else if blue.len() >= 3 {
        blue[2]
    } else {
        bbox[3]
    };
    if hhea_ascent <= 0 {
        errors.push("Table 'hhea' failed validation");
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ConvertError::transform(format!(
            "Transformation failed: Output validation failed: {}",
            errors.join(", ")
        )))
    }
}

/// The Type 1 → OTF conversion as written bytes (OTTO).
pub(crate) fn convert_to_otf(input: &[u8]) -> Result<Vec<u8>, ConvertError> {
    let font = Type1Font::parse(input).map_err(|e| {
        ConvertError::new(
            e.class.ruby_name(),
            format!("Failed to load font: {}", e.message),
        )
    })?;
    let tables = to_otf_tables(&font)?;
    validate_output(&font)?;
    Ok(super::write_font(&tables, 0x4F54_544F))
}

/// The Type 1 → TTF conversion: OTF intermediate, then `OutlineConverter`.
pub(crate) fn convert_to_ttf(input: &[u8]) -> Result<Vec<u8>, ConvertError> {
    let font = Type1Font::parse(input).map_err(|e| {
        ConvertError::new(
            e.class.ruby_name(),
            format!("Failed to load font: {}", e.message),
        )
    })?;
    let otf_tables = to_otf_tables(&font)?;
    let ttf_tables = super::outline_o2t::convert(&otf_tables)?;
    validate_output(&font)?;
    Ok(super::write_font(&ttf_tables, 0x0001_0000))
}
