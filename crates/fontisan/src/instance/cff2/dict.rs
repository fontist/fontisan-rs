//! CFF2 DICT parsing and encoding (port of `Tables::Cff::Dict` in CFF2 mode,
//! `Tables::Cff2#parse_dict`, and `Tables::Cff2::DictEncoder`).

use super::super::bytes::*;
use super::varstore::VarStore;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Num {
    Int(i64),
    Real(f64),
}

impl Num {
    pub fn as_f64(self) -> f64 {
        match self {
            Num::Int(v) => v as f64,
            Num::Real(v) => v,
        }
    }

    /// Ruby `#to_i`: Float truncates toward zero.
    pub fn to_i(self) -> i64 {
        match self {
            Num::Int(v) => v,
            Num::Real(v) => v as i64,
        }
    }

    fn add(self, rhs: Num) -> Num {
        match (self, rhs) {
            (Num::Int(a), Num::Int(b)) => Num::Int(a.wrapping_add(b)),
            _ => Num::Real(self.as_f64() + rhs.as_f64()),
        }
    }

    fn mul_real(self, scalar: f64) -> Num {
        Num::Real(self.as_f64() * scalar)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Val {
    One(Num),
    Many(Vec<Num>),
}

impl Val {
    pub fn as_operands(&self) -> Vec<Num> {
        match self {
            Val::One(n) => vec![*n],
            Val::Many(v) => v.clone(),
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Val::One(n) => Some(n.to_i()),
            Val::Many(_) => None,
        }
    }
}

/// Operator codes use 0..27 for single-byte operators and 1200 + x for the
/// [12, x] escapes.
fn common_operator_name(code: u32) -> Option<&'static str> {
    Some(match code {
        0 => "version",
        1 => "notice",
        2 => "full_name",
        3 => "family_name",
        4 => "weight",
        1200 => "copyright",
        1201 => "is_fixed_pitch",
        1202 => "italic_angle",
        1203 => "underline_position",
        1204 => "underline_thickness",
        1205 => "paint_type",
        1206 => "charstring_type",
        1207 => "font_matrix",
        1208 => "stroke_width",
        1220 => "synthetic_base",
        1221 => "postscript",
        1222 => "base_font_name",
        1223 => "base_font_blend",
        _ => return None,
    })
}

fn private_operator_name_only(code: u32) -> Option<&'static str> {
    Some(match code {
        6 => "blue_values",
        7 => "other_blues",
        8 => "family_blues",
        9 => "family_other_blues",
        1209 => "blue_scale",
        1210 => "blue_shift",
        1211 => "blue_fuzz",
        10 => "std_hw",
        11 => "std_vw",
        1212 => "stem_snap_h",
        1213 => "stem_snap_v",
        1214 => "force_bold",
        1217 => "language_group",
        1218 => "expansion_factor",
        1219 => "initial_random_seed",
        19 => "subrs",
        20 => "default_width_x",
        21 => "nominal_width_x",
        _ => return None,
    })
}

fn private_operator_name(code: u32) -> Option<&'static str> {
    common_operator_name(code).or_else(|| private_operator_name_only(code))
}

pub(crate) const CFF2_PRIVATE_KEYS: [&str; 13] = [
    "blue_values",
    "other_blues",
    "family_blues",
    "family_other_blues",
    "blue_scale",
    "blue_shift",
    "blue_fuzz",
    "std_hw",
    "std_vw",
    "stem_snap_h",
    "stem_snap_v",
    "language_group",
    "expansion_factor",
];

pub(crate) const DELTA_KEYS: [&str; 6] = [
    "blue_values",
    "other_blues",
    "family_blues",
    "family_other_blues",
    "stem_snap_h",
    "stem_snap_v",
];

fn private_code(name: &str) -> Option<u32> {
    Some(match name {
        "blue_values" => 6,
        "other_blues" => 7,
        "family_blues" => 8,
        "family_other_blues" => 9,
        "blue_scale" => 1209,
        "blue_shift" => 1210,
        "blue_fuzz" => 1211,
        "std_hw" => 10,
        "std_vw" => 11,
        "stem_snap_h" => 1212,
        "stem_snap_v" => 1213,
        "language_group" => 1217,
        "expansion_factor" => 1218,
        _ => return None,
    })
}

const DICT_END: &str = "Unexpected end of DICT";

fn dict_bytes(data: &[u8], pos: usize, len: usize) -> R<&[u8]> {
    let end = pos.checked_add(len).ok_or_else(|| corrupted(DICT_END))?;
    data.get(pos..end).ok_or_else(|| corrupted(DICT_END))
}

/// Read one DICT number at `pos` (lead byte position); returns value and the
/// position after it.
pub(crate) fn read_dict_number(data: &[u8], pos: usize) -> R<(Num, usize)> {
    let lead = *data.get(pos).ok_or_else(|| corrupted(DICT_END))?;
    let mut p = pos + 1;
    match lead {
        28 => {
            let b = dict_bytes(data, p, 2)?;
            Ok((Num::Int(i64::from(i16::from_be_bytes([b[0], b[1]]))), p + 2))
        }
        29 => {
            let b = dict_bytes(data, p, 4)?;
            Ok((
                Num::Int(i64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))),
                p + 4,
            ))
        }
        30 => {
            let mut nibbles = Vec::new();
            loop {
                let byte = *data.get(p).ok_or_else(|| corrupted(DICT_END))?;
                p += 1;
                let high = byte >> 4;
                let low = byte & 0x0F;
                if high == 0x0F {
                    break;
                }
                nibbles.push(high);
                if low == 0x0F {
                    break;
                }
                nibbles.push(low);
            }
            let mut text = String::new();
            for nibble in nibbles {
                match nibble {
                    0..=9 => text.push(char::from(b'0' + nibble)),
                    0x0A => text.push('.'),
                    0x0B => text.push('e'),
                    0x0C => text.push_str("e-"),
                    0x0E => text.push('-'),
                    _ => {}
                }
            }
            Ok((Num::Real(ruby_str_to_f(&text)), p))
        }
        32..=246 => Ok((Num::Int(i64::from(lead) - 139), p)),
        247..=250 => {
            let b = *data.get(p).ok_or_else(|| corrupted(DICT_END))?;
            Ok((
                Num::Int((i64::from(lead) - 247) * 256 + i64::from(b) + 108),
                p + 1,
            ))
        }
        251..=254 => {
            let b = *data.get(p).ok_or_else(|| corrupted(DICT_END))?;
            Ok((
                Num::Int(-(i64::from(lead) - 251) * 256 - i64::from(b) - 108),
                p + 1,
            ))
        }
        other => Err(corrupted(format!("Invalid DICT operand byte: {other}"))),
    }
}

fn ruby_str_to_f(text: &str) -> f64 {
    text.parse::<f64>().unwrap_or(0.0)
}

fn set_top_entry(entries: &mut Vec<(u32, Val)>, key: u32, value: Val) {
    if let Some(slot) = entries.iter_mut().find(|(k, _)| *k == key) {
        slot.1 = value;
    } else {
        entries.push((key, value));
    }
}

/// `Tables::Cff2#parse_dict`: Top DICT and Font DICTs (blends resolved at the
/// default location).
pub(crate) fn parse_top_dict(data: &[u8], var_store: Option<&VarStore>) -> R<Vec<(u32, Val)>> {
    let mut entries: Vec<(u32, Val)> = Vec::new();
    let mut stack: Vec<Num> = Vec::new();
    let mut vsindex: i64 = 0;
    let mut pos = 0usize;
    while pos < data.len() {
        let lead = data[pos];
        pos += 1;
        if lead <= 27 {
            let key = if lead == 12 {
                let second = *data.get(pos).ok_or_else(|| corrupted(DICT_END))?;
                pos += 1;
                1200 + u32::from(second)
            } else {
                u32::from(lead)
            };
            if key == 22 {
                vsindex = stack.pop().map_or(0, Num::to_i);
            } else if key == 23 {
                apply_dict_blend(&mut stack, vsindex, var_store)?;
            } else {
                let value = if stack.len() == 1 {
                    Val::One(stack[0])
                } else {
                    Val::Many(stack.clone())
                };
                set_top_entry(&mut entries, key, value);
                stack.clear();
            }
        } else {
            pos -= 1;
            let (value, next) = read_dict_number(data, pos)?;
            pos = next;
            stack.push(value);
        }
    }
    Ok(entries)
}

fn apply_dict_blend(stack: &mut Vec<Num>, vsindex: i64, var_store: Option<&VarStore>) -> R<()> {
    let Some(var_store) = var_store else {
        return Err(corrupted("Blend operator used without a variation store"));
    };
    if stack.is_empty() {
        return Ok(());
    }
    let count = stack.pop().unwrap().to_i();
    if count <= 0 {
        return Ok(());
    }
    let count = count as usize;
    let regions = var_store.region_count(vsindex);
    let needed = count * (regions + 1);
    if stack.len() < needed {
        return Err(corrupted(format!(
            "Blend operator requires {needed} operands, got {}",
            stack.len()
        )));
    }
    let operands = stack.split_off(stack.len() - needed);
    let scalars = var_store.scalars(vsindex, None);
    let mut values = Vec::with_capacity(count);
    for i in 0..count {
        let mut acc = operands[i];
        for r in 0..regions {
            let term =
                operands[count + i * regions + r].mul_real(scalars.get(r).copied().unwrap_or(0.0));
            acc = acc.add(term);
        }
        values.push(acc);
    }
    stack.extend(values);
    Ok(())
}

struct BlendOperand {
    bases: Vec<Num>,
    deltas: Vec<Vec<Num>>,
    scalars: Vec<f64>,
}

enum Operand {
    Num(Num),
    Blend(BlendOperand),
}

fn operand_num(op: &Operand) -> R<Num> {
    match op {
        Operand::Num(n) => Ok(*n),
        Operand::Blend(_) => Err(corrupted("Blend operand used as a number")),
    }
}

fn blend_operand_stack(
    stack: &mut Vec<Operand>,
    vsindex: i64,
    var_store: Option<&VarStore>,
    coords: Option<&[f64]>,
) -> R<()> {
    let Some(var_store) = var_store else {
        return Err(corrupted("Blend operator used without a variation store"));
    };
    if stack.is_empty() {
        return Ok(());
    }
    let count = match stack.pop().unwrap() {
        Operand::Num(n) => n.to_i(),
        Operand::Blend(_) => return Err(corrupted("Blend operand used as a number")),
    };
    if count <= 0 {
        return Ok(());
    }
    let count = count as usize;
    let regions = var_store.region_count(vsindex);
    let needed = count * (regions + 1);
    if stack.len() < needed {
        return Err(corrupted(format!(
            "Blend operator requires {needed} operands, got {}",
            stack.len()
        )));
    }
    let operands = stack.split_off(stack.len() - needed);
    let bases = operands[..count]
        .iter()
        .map(operand_num)
        .collect::<R<Vec<_>>>()?;
    let raw_deltas = &operands[count..];
    let mut deltas = Vec::with_capacity(count);
    for i in 0..count {
        let row = if regions == 0 {
            Vec::new()
        } else {
            raw_deltas[i * regions..(i + 1) * regions]
                .iter()
                .map(operand_num)
                .collect::<R<Vec<_>>>()?
        };
        deltas.push(row);
    }
    let scalars = var_store.scalars(vsindex, coords);
    stack.push(Operand::Blend(BlendOperand {
        bases,
        deltas,
        scalars,
    }));
    Ok(())
}

fn blended_base_value(
    base: Num,
    operand: &BlendOperand,
    index: usize,
    round_blends: bool,
) -> R<Num> {
    let deltas = operand.deltas.get(index).map_or(&[][..], Vec::as_slice);
    let mut delta = 0.0f64;
    for (r, d) in deltas.iter().enumerate() {
        let scalar = operand.scalars.get(r).copied().unwrap_or(0.0);
        delta += d.as_f64() * scalar;
    }
    if round_blends {
        let floored = (delta + 0.5).floor() as i64;
        Ok(base.add(Num::Int(floored)))
    } else {
        Ok(base.add(Num::Real(delta)))
    }
}

fn blended_scalar(operand: &BlendOperand, round_blends: bool) -> R<Num> {
    let Some(&base) = operand.bases.first() else {
        return Err(corrupted("Blend operand has no base value"));
    };
    blended_base_value(base, operand, 0, round_blends)
}

fn accumulate_blended_deltas(
    operand: &BlendOperand,
    values: &mut Vec<Num>,
    round_blends: bool,
) -> R<()> {
    let mut previous = Num::Int(0);
    for (i, &raw_base) in operand.bases.iter().enumerate() {
        let base = previous.add(raw_base);
        previous = base;
        values.push(blended_base_value(base, operand, i, round_blends)?);
    }
    Ok(())
}

fn cff2_operator_value(name: &str, operands: &[Operand], round_blends: bool) -> R<Val> {
    let any_blend = operands.iter().any(|o| matches!(o, Operand::Blend(_)));
    let is_delta = DELTA_KEYS.contains(&name);
    if any_blend {
        if is_delta {
            let mut values = Vec::new();
            for op in operands {
                match op {
                    Operand::Blend(b) => accumulate_blended_deltas(b, &mut values, round_blends)?,
                    Operand::Num(n) => values.push(*n),
                }
            }
            Ok(Val::Many(values))
        } else {
            let mut values = Vec::new();
            for op in operands {
                match op {
                    Operand::Blend(b) => values.push(blended_scalar(b, round_blends)?),
                    Operand::Num(n) => values.push(*n),
                }
            }
            if values.len() == 1 {
                Ok(Val::One(values[0]))
            } else {
                Ok(Val::Many(values))
            }
        }
    } else if is_delta {
        let mut total = Num::Int(0);
        let mut values = Vec::with_capacity(operands.len());
        for op in operands {
            total = total.add(operand_num(op)?);
            values.push(total);
        }
        Ok(Val::Many(values))
    } else {
        let mut values = Vec::with_capacity(operands.len());
        for op in operands {
            values.push(operand_num(op)?);
        }
        if values.len() == 1 {
            Ok(Val::One(values[0]))
        } else {
            Ok(Val::Many(values))
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PrivateDict {
    pub entries: Vec<(&'static str, Val)>,
}

impl PrivateDict {
    pub fn parse(
        data: &[u8],
        var_store: Option<&VarStore>,
        coords: Option<&[f64]>,
        round_blends: bool,
    ) -> R<Self> {
        let mut entries: Vec<(&'static str, Val)> = Vec::new();
        let mut stack: Vec<Operand> = Vec::new();
        let mut vsindex: i64 = 0;
        let mut pos = 0usize;
        while pos < data.len() {
            let lead = data[pos];
            pos += 1;
            if lead <= 27 {
                let key = if lead == 12 {
                    let second = *data.get(pos).ok_or_else(|| corrupted(DICT_END))?;
                    pos += 1;
                    1200 + u32::from(second)
                } else {
                    u32::from(lead)
                };
                if key == 22 {
                    let v = match stack.pop() {
                        Some(Operand::Num(n)) => n.to_i(),
                        Some(Operand::Blend(_)) => {
                            return Err(corrupted("Blend operand used as a number"));
                        }
                        None => 0,
                    };
                    vsindex = if v < 0 { 0 } else { v };
                    stack.clear();
                } else if key == 23 {
                    blend_operand_stack(&mut stack, vsindex, var_store, coords)?;
                } else {
                    if let Some(name) = private_operator_name(key) {
                        let value = cff2_operator_value(name, &stack, round_blends)?;
                        set_private_entry(&mut entries, name, value);
                    }
                    stack.clear();
                }
            } else {
                pos -= 1;
                let (n, next) = read_dict_number(data, pos)?;
                pos = next;
                stack.push(Operand::Num(n));
            }
        }
        Ok(Self { entries })
    }

    pub fn get(&self, name: &str) -> Option<&Val> {
        self.entries
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v)
    }
}

fn set_private_entry(entries: &mut Vec<(&'static str, Val)>, name: &'static str, value: Val) {
    if let Some(slot) = entries.iter_mut().find(|(n, _)| *n == name) {
        slot.1 = value;
    } else {
        entries.push((name, value));
    }
}

/// `Cff2Instancer#encode_private_dict`.
pub(crate) fn encode_private_dict(dict: Option<&PrivateDict>) -> Vec<u8> {
    let Some(dict) = dict else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, value) in &dict.entries {
        if !CFF2_PRIVATE_KEYS.contains(name) {
            continue;
        }
        let Some(code) = private_code(name) else {
            continue;
        };
        let operands = if DELTA_KEYS.contains(name) {
            delta_operands(&value.as_operands())
        } else {
            value.as_operands()
        };
        out.extend(encode_entry(&operands, code));
    }
    out
}

fn delta_operands(values: &[Num]) -> Vec<Num> {
    let mut previous = 0i64;
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let current = match value {
            Num::Real(f) => (f + 0.5).floor() as i64,
            Num::Int(i) => *i,
        };
        let delta = current - previous;
        previous = current;
        out.push(Num::Int(delta));
    }
    out
}

/// `Cff2Instancer#encode_other_top_dict`.
pub(crate) fn encode_other_top_dict(top_dict: &[(u32, Val)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (code, value) in top_dict {
        if matches!(*code, 24 | 17 | 1236 | 1237) {
            continue;
        }
        let operands = value.as_operands();
        out.extend(encode_entry(&operands, *code));
    }
    out
}

/// `Cff2::DictEncoder.encode_entry`.
pub(crate) fn encode_entry(operands: &[Num], code: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for operand in operands {
        match operand {
            Num::Real(v) => out.extend(encode_real(*v)),
            Num::Int(v) => out.extend(encode_integer(*v)),
        }
    }
    out.extend(encode_operator(code));
    out
}

fn encode_operator(code: u32) -> Vec<u8> {
    if code >= 1200 {
        vec![12, (code - 1200) as u8]
    } else {
        vec![code as u8]
    }
}

/// `Cff2::DictEncoder.encode_integer`.
pub(crate) fn encode_integer(value: i64) -> Vec<u8> {
    if (-107..=107).contains(&value) {
        vec![(value + 139) as u8]
    } else if (108..=1131).contains(&value) {
        let v = value - 108;
        vec![((v >> 8) + 247) as u8, (v & 0xFF) as u8]
    } else if (-1131..=-108).contains(&value) {
        let v = -value - 108;
        vec![(251 + (v >> 8)) as u8, (v & 0xFF) as u8]
    } else if (-32768..=32767).contains(&value) {
        let mut out = vec![28];
        out.extend((value as i16).to_be_bytes());
        out
    } else {
        let mut out = vec![29];
        out.extend((value as u32).to_be_bytes());
        out
    }
}

/// `Cff2::DictEncoder.encode_real`.
pub(crate) fn encode_real(value: f64) -> Vec<u8> {
    let text = rb_float(value);
    let mut nibbles: Vec<u8> = Vec::new();
    for c in text.chars() {
        match c {
            '0'..='9' => nibbles.push(c as u8 - b'0'),
            '.' => nibbles.push(0x0A),
            '-' => nibbles.push(0x0E),
            'e' | 'E' => nibbles.push(0x0B),
            _ => {}
        }
    }
    nibbles.push(0x0F);
    if nibbles.len() % 2 == 1 {
        nibbles.push(0x0F);
    }
    let mut out = vec![30u8];
    for pair in nibbles.chunks_exact(2) {
        out.push((pair[0] << 4) | (pair[1] & 0x0F));
    }
    out
}

/// `Cff2Instancer#offset_operand`: fixed-width 5-byte DICT integer.
pub(crate) fn offset_operand(value: u32) -> Vec<u8> {
    let mut out = vec![29u8];
    out.extend(value.to_be_bytes());
    out
}

/// `Cff2Instancer#encode_font_dict`.
pub(crate) fn encode_font_dict(blob: &[u8], offset: u32) -> Vec<u8> {
    if blob.is_empty() {
        return Vec::new();
    }
    let mut out = encode_integer(blob.len() as i64);
    out.extend(offset_operand(offset));
    out.push(18);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_two_byte_integers_round_trip() {
        for value in [-108i64, -196, -364, -1131] {
            let bytes = encode_integer(value);
            assert_eq!(bytes.len(), 2);
            let (first, second) = (i64::from(bytes[0]), i64::from(bytes[1]));
            assert_eq!(-(first - 251) * 256 - second - 108, value);
        }
    }

    #[test]
    fn real_encoding_matches_ruby_to_s() {
        // 0.0625 -> nibbles "0.0625" then the 0xF end marker and pad.
        assert_eq!(encode_real(0.0625), vec![30, 0x0A, 0x06, 0x25, 0xFF]);
        // 125.0 -> "125.0": 1 2 5 . 0 F (even length).
        assert_eq!(encode_real(125.0), vec![30, 0x12, 0x5A, 0x0F]);
    }

    #[test]
    fn top_dict_blend_uses_zero_region_scalars_and_preserves_int_type() {
        let mut store = Vec::new();
        store.extend(1u16.to_be_bytes()); // format
        store.extend(12u32.to_be_bytes()); // region list offset
        store.extend(1u16.to_be_bytes()); // data count
        store.extend(22u32.to_be_bytes()); // data offset
        store.extend(1u16.to_be_bytes()); // axis count
        store.extend(1u16.to_be_bytes()); // region count
        for v in [0i16, 16_384, 16_384] {
            store.extend(v.to_be_bytes());
        }
        // item data: item_count 1, word count 1, region index count 1, index 0
        for v in [1u16, 1, 1, 0] {
            store.extend(v.to_be_bytes());
        }
        let mut data = Vec::new();
        data.extend((store.len() as u16).to_be_bytes());
        data.extend(&store);
        let store = VarStore::read(&data, 0).unwrap();
        // 10 20 5 6 2 blend 17: bases 10, 20 with deltas 5, 6, region
        // scalar 0 at the default location => 10.0, 20.0 (Float).
        let bytes = [139 + 10, 139 + 20, 139 + 5, 139 + 6, 139 + 2, 23, 17];
        let dict = parse_top_dict(&bytes, Some(&store)).unwrap();
        assert_eq!(dict.len(), 1);
        assert_eq!(dict[0].0, 17);
        match &dict[0].1 {
            Val::Many(v) => {
                assert_eq!(v.len(), 2);
                assert_eq!(v[0], Num::Real(10.0));
                assert_eq!(v[1], Num::Real(20.0));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// The Ruby cff2_instancer_spec fixture: one axis, one region peaking at
    /// 1.0, one item-data row referencing region 0.
    fn spec_var_store() -> VarStore {
        let mut store = Vec::new();
        store.extend(1u16.to_be_bytes()); // format
        store.extend(12u32.to_be_bytes()); // regionListOffset
        store.extend(1u16.to_be_bytes()); // dataCount
        store.extend(22u32.to_be_bytes()); // dataOffset
        store.extend(1u16.to_be_bytes()); // axisCount
        store.extend(1u16.to_be_bytes()); // regionCount
        for v in [0i16, 16_384, 16_384] {
            store.extend(v.to_be_bytes());
        }
        for v in [1u16, 0, 1, 0] {
            store.extend(v.to_be_bytes());
        }
        let mut data = Vec::new();
        data.extend((store.len() as u16).to_be_bytes());
        data.extend(&store);
        VarStore::read(&data, 0).unwrap()
    }

    fn spec_dict(numbers: &[i64], operator: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for &n in numbers {
            bytes.extend(encode_integer(n));
        }
        bytes.extend(operator);
        bytes
    }

    #[test]
    fn private_dict_decodes_delta_encoded_blend_bases() {
        let store = spec_var_store();
        // 10 10 5 0 2 blend BlueValues: delta-encoded bases [10, 20],
        // region deltas [5, 0]; at scalar 1.0 => [15, 20].
        let bytes = spec_dict(&[10, 10, 5, 0, 2], &[23, 6]);
        let dict = PrivateDict::parse(&bytes, Some(&store), Some(&[1.0]), true).unwrap();
        let value = dict
            .entries
            .iter()
            .find(|(name, _)| *name == "blue_values")
            .map(|(_, v)| v)
            .expect("blue_values");
        match value {
            Val::Many(values) => {
                assert_eq!(values.as_slice(), &[Num::Int(15), Num::Int(20)]);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn private_dict_keeps_blended_value_at_default_location() {
        let store = spec_var_store();
        // 28 73 1 blend StdHW: 28 + 73 * 0.0 = 28.
        let bytes = spec_dict(&[28, 73, 1], &[23, 10]);
        let dict = PrivateDict::parse(&bytes, Some(&store), Some(&[0.0]), true).unwrap();
        let value = dict
            .entries
            .iter()
            .find(|(name, _)| *name == "std_hw")
            .map(|(_, v)| v)
            .expect("std_hw");
        assert!(matches!(value, Val::One(Num::Int(28))), "{value:?}");
    }
}
