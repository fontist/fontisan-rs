//! CFF2 binary primitives (TN 5177): header, INDEX, DICT parse/encode, FDSelect.

use std::collections::HashMap;

use super::super::super::SubsetError;
use super::super::{corrupted, corrupted_table, push_u16, slice};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DictOp {
    One(u8),
    Two(u8),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Operand {
    Int(i64),
    Real(f64),
}

impl Operand {
    pub fn to_i(self) -> i64 {
        match self {
            Operand::Int(v) => v,
            Operand::Real(f) => f.trunc() as i64,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum DictValue {
    Scalar(Operand),
    Array(Vec<Operand>),
}

impl DictValue {
    pub fn operands(&self) -> Vec<Operand> {
        match self {
            DictValue::Scalar(v) => vec![*v],
            DictValue::Array(v) => v.clone(),
        }
    }
    pub fn is_scalar_int(&self) -> Option<i64> {
        match self {
            DictValue::Scalar(Operand::Int(v)) => Some(*v),
            _ => None,
        }
    }
    pub fn is_scalar(&self) -> bool {
        matches!(self, DictValue::Scalar(_))
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Dict {
    entries: Vec<(DictOp, DictValue)>,
}

impl Dict {
    pub fn get(&self, op: DictOp) -> Option<&DictValue> {
        self.entries.iter().find(|(o, _)| *o == op).map(|(_, v)| v)
    }
    pub fn set(&mut self, op: DictOp, value: DictValue) {
        if let Some((_, slot)) = self.entries.iter_mut().find(|(o, _)| *o == op) {
            *slot = value;
        } else {
            self.entries.push((op, value));
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = &(DictOp, DictValue)> {
        self.entries.iter()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

pub(crate) struct Header {
    pub major_version: u8,
    pub minor_version: u8,
    pub header_size: u8,
    pub top_dict_length: u16,
}

pub(crate) fn read_header(raw: &[u8]) -> Result<Header, SubsetError> {
    let up = |what: &str| corrupted("CFF2", format!("Unexpected EOF while reading {what}"));
    let major_version = *raw.first().ok_or_else(|| up("uint8"))?;
    let minor_version = *raw.get(1).ok_or_else(|| up("uint8"))?;
    let header_size = *raw.get(2).ok_or_else(|| up("uint8"))?;
    let top_dict_length = u16::from_be_bytes([
        *raw.get(3).ok_or_else(|| up("uint16"))?,
        *raw.get(4).ok_or_else(|| up("uint16"))?,
    ]);
    if major_version != 2 || minor_version != 0 {
        return Err(corrupted_table(format!(
            "Invalid CFF2 version: {major_version}.{minor_version}"
        )));
    }
    Ok(Header {
        major_version,
        minor_version,
        header_size,
        top_dict_length,
    })
}

pub(crate) fn build_header(top_dict_size: u16) -> Vec<u8> {
    let mut out = vec![2, 0, 5];
    push_u16(&mut out, top_dict_size);
    out
}

pub(crate) struct CffIndex {
    pub items: Vec<Vec<u8>>,
    pub total_size: usize,
}

impl CffIndex {
    pub fn count(&self) -> usize {
        self.items.len()
    }
}

pub(crate) fn read_index(raw: &[u8], offset: usize) -> Result<CffIndex, SubsetError> {
    let eof = || corrupted_table(format!("unexpected EOF in CFF2 INDEX at offset {offset}"));
    let mut pos = offset;
    let count_bytes = raw.get(pos..pos.saturating_add(4)).ok_or_else(eof)?;
    let count = u32::from_be_bytes([
        count_bytes[0],
        count_bytes[1],
        count_bytes[2],
        count_bytes[3],
    ]) as usize;
    pos += 4;
    if count == 0 {
        return Ok(CffIndex {
            items: Vec::new(),
            total_size: 4,
        });
    }
    let off_size = usize::from(*raw.get(pos).ok_or_else(eof)?);
    if !(1..=4).contains(&off_size) {
        return Err(corrupted_table(format!("invalid CFF2 offSize: {off_size}")));
    }
    pos += 1;
    let mut offsets = Vec::with_capacity(count + 1);
    for _ in 0..=count {
        let bytes = raw.get(pos..pos.saturating_add(off_size)).ok_or_else(eof)?;
        pos += off_size;
        let value = bytes
            .iter()
            .fold(0usize, |acc, &b| (acc << 8) | usize::from(b));
        offsets.push(value);
    }
    if offsets[0] != 1 {
        return Err(corrupted_table(format!(
            "CFF2 INDEX first offset must be 1, got {}",
            offsets[0]
        )));
    }
    for w in offsets.windows(2) {
        if w[1] < w[0] {
            return Err(corrupted_table("CFF2 INDEX offsets not ascending"));
        }
    }
    let last = offsets[count];
    let data_size = last.checked_sub(1).ok_or_else(eof)?;
    let remaining = raw.len().saturating_sub(pos);
    if data_size > remaining {
        return Err(eof());
    }
    let data = raw[pos..pos + data_size].to_vec();
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let start = offsets[i].saturating_sub(1).min(data.len());
        let end = offsets[i + 1].saturating_sub(1).min(data.len());
        if end < start {
            items.push(Vec::new());
        } else {
            items.push(data[start..end].to_vec());
        }
    }
    Ok(CffIndex {
        items,
        total_size: 4 + 1 + (count + 1) * off_size + data.len(),
    })
}

pub(crate) fn build_index(items: &[Vec<u8>]) -> Vec<u8> {
    if items.is_empty() {
        return vec![0, 0, 0, 0];
    }
    let mut data = Vec::new();
    for item in items {
        data.extend_from_slice(item);
    }
    let max_offset = data.len() + 1;
    let off_size: usize = if max_offset <= 0xFF {
        1
    } else if max_offset <= 0xFFFF {
        2
    } else if max_offset <= 0xFF_FFFF {
        3
    } else {
        4
    };
    let mut offsets = Vec::with_capacity(items.len() + 1);
    let mut offset = 1usize;
    offsets.push(offset);
    for item in items {
        offset += item.len();
        offsets.push(offset);
    }
    let mut out = Vec::new();
    out.extend_from_slice(&(items.len() as u32).to_be_bytes());
    out.push(off_size as u8);
    for value in offsets {
        match off_size {
            1 => out.push(value as u8),
            2 => out.extend_from_slice(&(value as u16).to_be_bytes()),
            3 => {
                out.push(((value >> 16) & 0xFF) as u8);
                out.push(((value >> 8) & 0xFF) as u8);
                out.push((value & 0xFF) as u8);
            }
            _ => out.extend_from_slice(&(value as u32).to_be_bytes()),
        }
    }
    out.extend_from_slice(&data);
    out
}

fn is_operator_byte(byte: u8) -> bool {
    !((28..=30).contains(&byte) || (32..=254).contains(&byte))
}

pub(crate) fn parse_dict(data: &[u8]) -> Result<Dict, SubsetError> {
    let mut dict = Dict::default();
    let mut operands: Vec<Operand> = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let byte = data[pos];
        if is_operator_byte(byte) {
            pos += 1;
            let op = if byte == 12 {
                let second = data.get(pos).copied();
                if second.is_some() {
                    pos += 1;
                }
                DictOp::Two(second.unwrap_or(0))
            } else {
                DictOp::One(byte)
            };
            let value = if operands.len() == 1 {
                DictValue::Scalar(operands[0])
            } else {
                DictValue::Array(operands.clone())
            };
            operands.clear();
            dict.set(op, value);
        } else {
            operands.push(read_dict_number(data, &mut pos)?);
        }
    }
    Ok(dict)
}

fn read_dict_number(data: &[u8], pos: &mut usize) -> Result<Operand, SubsetError> {
    let byte = *data
        .get(*pos)
        .ok_or_else(|| SubsetError::new("NoMethodError", "undefined method 'getbyte' for nil"))?;
    *pos += 1;
    Ok(match byte {
        28 => {
            let b1 = *data.get(*pos).ok_or_else(|| {
                SubsetError::new("NoMethodError", "undefined method '<<' for nil")
            })?;
            let b2 = *data.get(*pos + 1).ok_or_else(|| {
                SubsetError::new("TypeError", "no implicit conversion from nil to integer")
            })?;
            *pos += 2;
            let value = (u16::from(b1) << 8) | u16::from(b2);
            let signed = if value > 0x7FFF {
                i64::from(value) - 0x10000
            } else {
                i64::from(value)
            };
            Operand::Int(signed)
        }
        29 => {
            let bytes = data.get(*pos..*pos + 4).ok_or_else(|| {
                SubsetError::new("NoMethodError", "undefined method 'unpack1' for nil")
            })?;
            *pos += 4;
            Operand::Int(i64::from(i32::from_be_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3],
            ])))
        }
        30 => Operand::Real(read_real_number(data, pos, false)?),
        32..=246 => Operand::Int(i64::from(byte) - 139),
        247..=250 => {
            let b2 = *data.get(*pos).ok_or_else(|| {
                SubsetError::new("TypeError", "nil can't be coerced into Integer")
            })?;
            *pos += 1;
            Operand::Int((i64::from(byte) - 247) * 256 + i64::from(b2) + 108)
        }
        251..=254 => {
            let b2 = *data.get(*pos).ok_or_else(|| {
                SubsetError::new("TypeError", "nil can't be coerced into Integer")
            })?;
            *pos += 1;
            Operand::Int(-((i64::from(byte) - 251) * 256) - i64::from(b2) - 108)
        }
        _ => Operand::Int(0),
    })
}

/// `TableReader#read_real_number` (uppercase exp) or the blend rewriter's
/// `read_dict_real` (lowercase, used only by the tokenizer).
pub(crate) fn read_real_text(data: &[u8], pos: &mut usize) -> Result<String, SubsetError> {
    let mut nibbles = Vec::new();
    loop {
        let byte = *data
            .get(*pos)
            .ok_or_else(|| SubsetError::new("NoMethodError", "undefined method '>>' for nil"))?;
        *pos += 1;
        nibbles.push((byte >> 4) & 0x0F);
        nibbles.push(byte & 0x0F);
        if byte & 0x0F == 0x0F {
            break;
        }
    }
    let mut text = String::new();
    for nibble in nibbles {
        if nibble == 0x0F {
            break;
        }
        match nibble {
            0..=9 => text.push(char::from(b'0' + nibble)),
            0x0A => text.push('.'),
            0x0B => text.push('e'),
            0x0C => text.push_str("e-"),
            0x0E => text.push('-'),
            _ => {}
        }
    }
    Ok(text)
}

fn read_real_number(data: &[u8], pos: &mut usize, _lowercase: bool) -> Result<f64, SubsetError> {
    let text = read_real_text(data, pos)?;
    Ok(text.parse::<f64>().unwrap_or_else(|_| ruby_to_f(&text)))
}

fn ruby_to_f(text: &str) -> f64 {
    // Ruby String#to_f parses the longest numeric prefix.
    let bytes = text.as_bytes();
    let mut end = 0usize;
    let mut seen_digit = false;
    let mut seen_dot = false;
    let mut seen_exp = false;
    while end < bytes.len() {
        let c = bytes[end];
        match c {
            b'0'..=b'9' => seen_digit = true,
            b'.' if !seen_dot && !seen_exp => seen_dot = true,
            b'e' | b'E' if seen_digit && !seen_exp => seen_exp = true,
            b'+' | b'-' if end > 0 && matches!(bytes[end - 1], b'e' | b'E') => {}
            b'-' if end == 0 => {}
            _ => break,
        }
        end += 1;
    }
    text[..end].parse::<f64>().unwrap_or(0.0)
}

pub(crate) fn encode_integer(value: i64) -> Vec<u8> {
    if (-107..=107).contains(&value) {
        vec![(value + 139) as u8]
    } else if (108..=1131).contains(&value) {
        let v = value - 108;
        vec![((v >> 8) + 247) as u8, (v & 0xFF) as u8]
    } else if (-1131..=-108).contains(&value) {
        let v = -value - 108;
        vec![((-(v >> 8)) + 251) as u8, (-(v & 0xFF) & 0xFF) as u8]
    } else if (-32768..=32767).contains(&value) {
        let mut out = vec![28];
        out.extend_from_slice(&(value as i16 as u16).to_be_bytes());
        out
    } else {
        let mut out = vec![29];
        out.extend_from_slice(&(value as i32 as u32).to_be_bytes());
        out
    }
}

fn ruby_float_to_s(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    let neg = value.is_sign_negative();
    let abs = value.abs();
    let sci = format!("{abs:e}");
    let (mant, exp_str) = sci.split_once('e').expect("scientific format");
    let exp: i32 = exp_str.parse().expect("exponent");
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if neg { "-" } else { "" };
    if !(-4..16).contains(&exp) {
        let (first, rest) = digits.split_at(1);
        let frac = if rest.is_empty() { "0" } else { rest };
        let esign = if exp < 0 { '-' } else { '+' };
        let eabs = exp.abs();
        format!("{sign}{first}.{frac}e{esign}{eabs:02}")
    } else if exp >= 0 {
        let int_len = (exp + 1) as usize;
        if digits.len() <= int_len {
            let mut s = digits.clone();
            s.push_str(&"0".repeat(int_len - digits.len()));
            format!("{sign}{s}.0")
        } else {
            format!("{sign}{}.{}", &digits[..int_len], &digits[int_len..])
        }
    } else {
        let zeros = "0".repeat((-exp - 1) as usize);
        format!("{sign}0.{zeros}{digits}")
    }
}

pub(crate) fn encode_real(value: f64) -> Vec<u8> {
    let text = ruby_float_to_s(value);
    let mut nibbles = Vec::new();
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
    let mut out = vec![30];
    for pair in nibbles.chunks(2) {
        out.push((pair[0] << 4) | (pair[1] & 0x0F));
    }
    out
}

pub(crate) fn encode_operator(op: DictOp) -> Vec<u8> {
    match op {
        DictOp::One(b) => vec![b],
        DictOp::Two(b) => vec![12, b],
    }
}

pub(crate) fn encode_dict_int32(value: i64) -> Vec<u8> {
    let mut out = vec![29];
    out.extend_from_slice(&(value as i32 as u32).to_be_bytes());
    out
}

pub(crate) fn read_fd_select(
    raw: &[u8],
    offset: usize,
    num_glyphs: usize,
) -> Result<Vec<u16>, SubsetError> {
    let nil_unpack = || corrupted("CFF2", "undefined method 'unpack1' for nil");
    let Some(&format) = raw.get(offset) else {
        return Err(nil_unpack());
    };
    let mut pos = offset + 1;
    match format {
        0 => {
            if num_glyphs == 0 {
                return Ok(Vec::new());
            }
            let bytes = raw
                .get(pos..)
                .ok_or_else(|| corrupted("CFF2", "undefined method 'unpack' for nil"))?;
            Ok(bytes
                .iter()
                .take(num_glyphs)
                .map(|&b| u16::from(b))
                .collect())
        }
        3 => {
            let num_ranges = usize::from(fd_u16(raw, &mut pos).ok_or_else(nil_unpack)?);
            let mut assignments = vec![0u16; num_glyphs];
            let mut ranges = Vec::with_capacity(num_ranges);
            for _ in 0..num_ranges {
                let first = usize::from(fd_u16(raw, &mut pos).ok_or_else(nil_unpack)?);
                let fd = u16::from(fd_u8(raw, &mut pos).ok_or_else(nil_unpack)?);
                ranges.push((first, fd));
            }
            let sentinel = usize::from(fd_u16(raw, &mut pos).ok_or_else(nil_unpack)?);
            for pair in ranges.windows(2) {
                let (first, fd) = pair[0];
                let next = pair[1].0;
                fill_assign(
                    &mut assignments,
                    fd,
                    first as i64,
                    next as i64 - first as i64,
                );
            }
            if let Some(&(last_first, last_fd)) = ranges.last() {
                fill_assign(
                    &mut assignments,
                    last_fd,
                    last_first as i64,
                    sentinel as i64 - last_first as i64,
                );
            }
            Ok(assignments)
        }
        4 => {
            let num_ranges = fd_u32(raw, &mut pos).ok_or_else(nil_unpack)? as usize;
            let mut assignments = vec![0u16; num_glyphs];
            let mut ranges = Vec::with_capacity(num_ranges);
            for _ in 0..num_ranges {
                let first = fd_u32(raw, &mut pos).ok_or_else(nil_unpack)? as usize;
                let fd = fd_u16(raw, &mut pos).ok_or_else(nil_unpack)?;
                ranges.push((first, fd));
            }
            let sentinel = fd_u32(raw, &mut pos).ok_or_else(nil_unpack)? as usize;
            for pair in ranges.windows(2) {
                let (first, fd) = pair[0];
                let next = pair[1].0;
                fill_assign(
                    &mut assignments,
                    fd,
                    first as i64,
                    next as i64 - first as i64,
                );
            }
            if let Some(&(last_first, last_fd)) = ranges.last() {
                fill_assign(
                    &mut assignments,
                    last_fd,
                    last_first as i64,
                    sentinel as i64 - last_first as i64,
                );
            }
            Ok(assignments)
        }
        other => Err(corrupted_table(format!(
            "unsupported FDSelect format: {other}"
        ))),
    }
}

fn fd_u8(raw: &[u8], pos: &mut usize) -> Option<u8> {
    let v = *raw.get(*pos)?;
    *pos += 1;
    Some(v)
}

fn fd_u16(raw: &[u8], pos: &mut usize) -> Option<u16> {
    let b = raw.get(*pos..*pos + 2)?;
    *pos += 2;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn fd_u32(raw: &[u8], pos: &mut usize) -> Option<u32> {
    let b = raw.get(*pos..*pos + 4)?;
    *pos += 4;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn fill_assign(assignments: &mut [u16], fd: u16, start: i64, len: i64) {
    if len <= 0 || start < 0 || start >= assignments.len() as i64 {
        return;
    }
    let start = start as usize;
    let end = (start as i64 + len).min(assignments.len() as i64) as usize;
    for slot in &mut assignments[start..end] {
        *slot = fd;
    }
}

pub(crate) fn build_fd_select(assignments: &[u16]) -> Vec<u8> {
    if assignments.is_empty() {
        return vec![0];
    }
    let mut out = Vec::with_capacity(assignments.len() + 1);
    out.push(0);
    for &fd in assignments {
        out.push(fd as u8);
    }
    out
}

#[allow(dead_code)]
pub(crate) fn unused_map() -> HashMap<u8, u8> {
    HashMap::new()
}

#[allow(dead_code)]
fn _unused(slice_fn: &[u8]) -> &[u8] {
    slice(slice_fn, 0, 0)
}
