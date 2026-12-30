//! Binary parsing/encoding helpers shared by the raw-bytes subset strategies,
//! mirroring Ruby `Fontisan::Subset::TableStrategy::RawBytes`.
//!
//! Every out-of-bounds read or unsupported construct raises
//! `Fontisan::SubsettingError` with the table tag in the message so malformed
//! inputs fail closed instead of producing corrupt output.

use super::SubsetError;

/// One CFF DICT entry: operands in stack order, the operator (escaped
/// operators are encoded as `1200 + second`), and the original encoded bytes
/// so untouched entries round-trip verbatim, including real numbers and
/// unknown operators.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DictEntry {
    pub operator: u32,
    pub operands: Vec<DictOperand>,
    pub raw: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum DictOperand {
    Int(i64),
    Real(f64),
}

impl DictOperand {
    pub fn int(&self) -> Option<i64> {
        match self {
            DictOperand::Int(v) => Some(*v),
            DictOperand::Real(_) => None,
        }
    }
}

pub(super) fn fail(tag: &str, message: impl AsRef<str>) -> SubsetError {
    SubsetError::new(
        "Fontisan::SubsettingError",
        format!("{tag}: {}", message.as_ref()),
    )
}

/// `RawBytes.fetch`: raw table bytes, failing closed when the table is absent
/// or empty.
pub(super) fn fetch<'a>(tag: &str, data: &'a [u8]) -> Result<&'a [u8], SubsetError> {
    if data.is_empty() {
        return Err(fail(tag, "table data is missing or empty"));
    }
    Ok(data)
}

pub(super) fn u16(data: &[u8], off: usize, tag: &str) -> Result<u16, SubsetError> {
    data.get(off..off.saturating_add(2))
        .filter(|b| b.len() == 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| fail(tag, format!("truncated reading uint16 at offset {off}")))
}

pub(super) fn i16(data: &[u8], off: usize, tag: &str) -> Result<i16, SubsetError> {
    Ok(u16(data, off, tag)? as i16)
}

pub(super) fn u32(data: &[u8], off: usize, tag: &str) -> Result<u32, SubsetError> {
    data.get(off..off.saturating_add(4))
        .filter(|b| b.len() == 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| fail(tag, format!("truncated reading uint32 at offset {off}")))
}

pub(super) fn p16(out: &mut Vec<u8>, value: i64, tag: &str) -> Result<(), SubsetError> {
    if !(0..=0xFFFF).contains(&value) {
        return Err(fail(tag, format!("uint16 out of range: {value}")));
    }
    out.extend_from_slice(&(value as u16).to_be_bytes());
    Ok(())
}

pub(super) fn p32(out: &mut Vec<u8>, value: i64, tag: &str) -> Result<(), SubsetError> {
    if !(0..=0xFFFF_FFFF).contains(&value) {
        return Err(fail(tag, format!("uint32 out of range: {value}")));
    }
    out.extend_from_slice(&(value as u32).to_be_bytes());
    Ok(())
}

pub(super) fn byteslice<'a>(
    data: &'a [u8],
    off: usize,
    len: usize,
    tag: &str,
) -> Result<&'a [u8], SubsetError> {
    data.get(off..off.saturating_add(len))
        .filter(|b| b.len() == len)
        .ok_or_else(|| {
            fail(
                tag,
                format!(
                    "range [{off}, {}) outside table size {}",
                    off.saturating_add(len),
                    data.len()
                ),
            )
        })
}

/// Parse a CFF DICT into ordered entries, preserving the original encoded
/// bytes of every entry. CFF1 operators are 0..21 (12 is the escape prefix);
/// CFF2 adds 22..27.
pub(super) fn dict_entries(
    data: &[u8],
    tag: &str,
    cff2: bool,
) -> Result<Vec<DictEntry>, SubsetError> {
    let mut entries = Vec::new();
    let mut stack: Vec<DictOperand> = Vec::new();
    let mut entry_start = 0usize;
    let mut pos = 0usize;
    let operator_max = if cff2 { 27 } else { 21 };

    while pos < data.len() {
        let byte = data[pos];
        if byte <= operator_max {
            let mut op_end = pos + 1;
            let operator = if byte == 12 {
                let second = data
                    .get(pos + 1)
                    .copied()
                    .ok_or_else(|| fail(tag, "truncated escaped DICT operator"))?;
                op_end = pos + 2;
                1200 + u32::from(second)
            } else {
                u32::from(byte)
            };
            let raw = data[entry_start..op_end].to_vec();
            entries.push(DictEntry {
                operator,
                operands: std::mem::take(&mut stack),
                raw,
            });
            pos = op_end;
            entry_start = pos;
        } else {
            let (value, next) = read_dict_operand(data, pos, tag)?;
            stack.push(value);
            pos = next;
        }
    }
    if !stack.is_empty() {
        return Err(fail(tag, "DICT ends with operands and no operator"));
    }
    Ok(entries)
}

fn read_dict_operand(
    data: &[u8],
    pos: usize,
    tag: &str,
) -> Result<(DictOperand, usize), SubsetError> {
    let byte = data
        .get(pos)
        .copied()
        .ok_or_else(|| fail(tag, format!("truncated DICT operand at {pos}")))?;
    Ok(match byte {
        28 => (
            DictOperand::Int(i64::from(i16(data, pos + 1, tag)?)),
            pos + 3,
        ),
        29 => {
            let bytes = byteslice(data, pos + 1, 4, tag)?;
            (
                DictOperand::Int(i64::from(i32::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3],
                ]))),
                pos + 5,
            )
        }
        30 => {
            let (v, next) = decode_real(data, pos + 1, tag)?;
            (DictOperand::Real(v), next)
        }
        32..=246 => (DictOperand::Int(i64::from(byte) - 139), pos + 1),
        247..=250 => {
            let second = data
                .get(pos + 1)
                .copied()
                .ok_or_else(|| fail(tag, format!("truncated DICT operand at {pos}")))?;
            (
                DictOperand::Int(i64::from(byte - 247) * 256 + i64::from(second) + 108),
                pos + 2,
            )
        }
        251..=254 => {
            let second = data
                .get(pos + 1)
                .copied()
                .ok_or_else(|| fail(tag, format!("truncated DICT operand at {pos}")))?;
            (
                DictOperand::Int(-(i64::from(byte - 251) * 256) - i64::from(second) - 108),
                pos + 2,
            )
        }
        _ => {
            return Err(fail(
                tag,
                format!("unsupported DICT operand byte {byte} at {pos}"),
            ));
        }
    })
}

fn decode_real(data: &[u8], mut pos: usize, tag: &str) -> Result<(f64, usize), SubsetError> {
    let mut nibbles = Vec::new();
    loop {
        let byte = data
            .get(pos)
            .copied()
            .ok_or_else(|| fail(tag, "truncated DICT real number"))?;
        pos += 1;
        let high = byte >> 4;
        if high == 0x0F {
            break;
        }
        nibbles.push(high);
        let low = byte & 0x0F;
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
            0x0D => return Err(fail(tag, "reserved nibble in DICT real number")),
            _ => {}
        }
    }
    let value = text.parse::<f64>().unwrap_or(0.0);
    Ok((value, pos))
}

pub(super) fn encode_dict_operator(operator: u32, out: &mut Vec<u8>) {
    if operator >= 1200 {
        out.push(12);
        out.push((operator - 1200) as u8);
    } else {
        out.push(operator as u8);
    }
}

/// Fixed 5-byte integer encoding (operator 29 + int32), used for patched
/// operands so rebuilding a DICT cannot change its size.
pub(super) fn encode_dict_int32(value: i64, out: &mut Vec<u8>) {
    out.push(29);
    out.extend_from_slice(&(value as i32).to_be_bytes());
}

/// `RawBytes.encode_dict_operator` over an operand list.
pub(super) fn encode_override_entry(operator: u32, operands: &[i64], out: &mut Vec<u8>) {
    for &v in operands {
        encode_dict_int32(v, out);
    }
    encode_dict_operator(operator, out);
}

pub(super) fn find_entry(entries: &[DictEntry], operator: u32) -> Option<&DictEntry> {
    entries.iter().rev().find(|e| e.operator == operator)
}

pub(super) fn single_int(entry: &DictEntry, name: &str, tag: &str) -> Result<i64, SubsetError> {
    if entry.operands.len() != 1 {
        return Err(fail(tag, format!("{name} expects one integer operand")));
    }
    entry.operands[0]
        .int()
        .ok_or_else(|| fail(tag, format!("{name} expects one integer operand")))
}

pub(super) fn pair_ints(
    entry: &DictEntry,
    name: &str,
    tag: &str,
) -> Result<(i64, i64), SubsetError> {
    if entry.operands.len() != 2 {
        return Err(fail(tag, format!("{name} expects two integer operands")));
    }
    match (&entry.operands[0], &entry.operands[1]) {
        (DictOperand::Int(a), DictOperand::Int(b)) => Ok((*a, *b)),
        _ => Err(fail(tag, format!("{name} expects two integer operands"))),
    }
}
