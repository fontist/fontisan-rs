//! CFF2 table parsing: header, Top DICT, Global Subr INDEX, length-prefixed
//! VariationStore, CharStrings INDEX, FDArray/FDSelect and per-glyph Type 2
//! interpretation state.
//!
//! CFF2 INDEXes count with uint32 (unlike CFF1's uint16). Top DICT operators:
//! 17 CharStrings, 24 VariationStore, [12, 36] FDArray, [12, 37] FDSelect.
//! Private DICTs use operators 22 (vsindex) and 23 (blend).
use super::cff::{CffState, FontSource};
use crate::sfnt::error::{Error, ErrorClass};

fn corrupted(msg: impl Into<String>) -> Error {
    Error::new(ErrorClass::CorruptedTable, msg)
}

fn store_slice(store: &[u8], pos: usize, len: usize) -> Result<&[u8], Error> {
    pos.checked_add(len)
        .and_then(|end| store.get(pos..end))
        .ok_or_else(|| corrupted("Unexpected end of CFF2 variation store"))
}

fn dict_bytes(data: &[u8], pos: usize, len: usize) -> Result<&[u8], Error> {
    pos.checked_add(len)
        .and_then(|end| data.get(pos..end))
        .ok_or_else(|| corrupted("Unexpected end of DICT"))
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be_i16(b: &[u8]) -> i16 {
    i16::from_be_bytes([b[0], b[1]])
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// A parsed CFF2 INDEX: per-object byte ranges and the end position.
struct Index {
    items: Vec<(usize, usize)>,
    #[allow(dead_code)]
    end: usize,
}

fn index(data: &[u8], start: usize) -> Result<Index, Error> {
    let eof = || corrupted(format!("unexpected EOF in CFF2 INDEX at offset {start}"));
    let count_bytes = start
        .checked_add(4)
        .and_then(|end| data.get(start..end))
        .ok_or_else(eof)?;
    let count = be32(count_bytes) as usize;
    if count == 0 {
        return Ok(Index {
            items: Vec::new(),
            end: start + 4,
        });
    }
    let off_size = usize::from(*data.get(start + 4).ok_or_else(eof)?);
    if !(1..=4).contains(&off_size) {
        return Err(corrupted(format!("invalid CFF2 offSize: {off_size}")));
    }
    let offsets_start = start + 5;
    let offsets_len = count
        .checked_add(1)
        .and_then(|n| n.checked_mul(off_size))
        .ok_or_else(eof)?;
    let data_start = offsets_start.checked_add(offsets_len).ok_or_else(eof)?;
    let offsets = data.get(offsets_start..data_start).ok_or_else(eof)?;
    let read_at = |i: usize| -> usize {
        offsets[i * off_size..(i + 1) * off_size]
            .iter()
            .fold(0usize, |acc, &b| (acc << 8) | usize::from(b))
    };
    let first = read_at(0);
    if first != 1 {
        return Err(corrupted(format!(
            "CFF2 INDEX first offset must be 1, got {first}"
        )));
    }
    for i in 0..count {
        if read_at(i + 1) < read_at(i) {
            return Err(corrupted("CFF2 INDEX offsets not ascending"));
        }
    }
    let last = read_at(count);
    let data_size = last.checked_sub(1).ok_or_else(eof)?;
    if data_size > data.len().saturating_sub(data_start) {
        return Err(eof());
    }
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let a = read_at(i);
        let b = read_at(i + 1);
        items.push((data_start + a - 1, data_start + b - 1));
    }
    Ok(Index {
        items,
        end: data_start + data_size,
    })
}

/// A parsed CFF2 ItemVariationStore: region definitions and the region
/// indexes each ItemVariationData subtable selects.
#[derive(Clone, Debug, Default)]
pub(crate) struct VarStore {
    regions: Vec<Vec<RegionAxis>>,
    item_region_indices: Vec<Vec<u16>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RegionAxis {
    pub(crate) start: f64,
    pub(crate) peak: f64,
    pub(crate) end: f64,
}

impl VarStore {
    fn read(data: &[u8], offset: usize) -> Result<Self, Error> {
        let length_bytes = offset
            .checked_add(2)
            .and_then(|end| data.get(offset..end))
            .ok_or_else(|| corrupted(format!("Invalid CFF2 variation store offset: {offset}")))?;
        let length = usize::from(be16(length_bytes));
        let store_start = offset + 2;
        let store = store_start
            .checked_add(length)
            .and_then(|end| data.get(store_start..end))
            .ok_or_else(|| corrupted("CFF2 variation store runs past the table"))?;
        Self::parse(store)
    }

    fn parse(store: &[u8]) -> Result<Self, Error> {
        let format = be16(store_slice(store, 0, 2)?);
        if format != 1 {
            return Err(corrupted(format!(
                "Invalid CFF2 variation store format: {format}"
            )));
        }
        let region_list_offset = be32(store_slice(store, 2, 4)?) as usize;
        let data_count = usize::from(be16(store_slice(store, 6, 2)?));
        let mut data_offsets = Vec::with_capacity(data_count);
        for i in 0..data_count {
            data_offsets.push(be32(store_slice(store, 8 + i * 4, 4)?) as usize);
        }
        let regions = Self::parse_region_list(store, region_list_offset)?;
        let mut item_region_indices = Vec::with_capacity(data_count);
        for relative in data_offsets {
            item_region_indices.push(Self::parse_item_data(store, relative)?);
        }
        Ok(Self {
            regions,
            item_region_indices,
        })
    }

    fn parse_region_list(store: &[u8], base: usize) -> Result<Vec<Vec<RegionAxis>>, Error> {
        let axis_count = usize::from(be16(store_slice(store, base, 2)?));
        let region_count = usize::from(be16(store_slice(store, base + 2, 2)?));
        let mut regions = Vec::with_capacity(region_count);
        let mut pos = base + 4;
        for _ in 0..region_count {
            let mut axes = Vec::with_capacity(axis_count);
            for _ in 0..axis_count {
                let b = store_slice(store, pos, 6)?;
                axes.push(RegionAxis {
                    start: f64::from(be_i16(&b[0..2])) / 16384.0,
                    peak: f64::from(be_i16(&b[2..4])) / 16384.0,
                    end: f64::from(be_i16(&b[4..6])) / 16384.0,
                });
                pos += 6;
            }
            regions.push(axes);
        }
        Ok(regions)
    }

    fn parse_item_data(store: &[u8], base: usize) -> Result<Vec<u16>, Error> {
        let header = store_slice(store, base, 6)?;
        let region_index_count = usize::from(be16(&header[4..6]));
        let bytes = store_slice(store, base + 6, region_index_count * 2)?;
        Ok((0..region_index_count)
            .map(|i| be16(&bytes[i * 2..i * 2 + 2]))
            .collect())
    }

    pub(crate) fn regions(&self) -> &[Vec<RegionAxis>] {
        &self.regions
    }

    pub(crate) fn item_region_indices(&self) -> &[Vec<u16>] {
        &self.item_region_indices
    }

    pub(crate) fn region_count(&self, store_index: usize) -> usize {
        self.item_region_indices
            .get(store_index)
            .map_or(0, Vec::len)
    }

    pub(crate) fn scalars(&self, store_index: usize) -> Vec<f64> {
        self.item_region_indices
            .get(store_index)
            .map(|indices| {
                indices
                    .iter()
                    .map(|&index| self.region_scalar(usize::from(index)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Region scalar at the default location (all normalized coordinates 0).
    fn region_scalar(&self, region_index: usize) -> f64 {
        let Some(axes) = self.regions.get(region_index) else {
            return 0.0;
        };
        let mut scalar = 1.0;
        for axis in axes {
            let peak = axis.peak;
            if peak == 0.0 {
                continue;
            }
            let coord = 0.0;
            if coord == peak {
                continue;
            }
            let (start, stop) = (axis.start, axis.end);
            if start > peak || peak > stop || (start < 0.0 && stop > 0.0) {
                continue;
            }
            if coord < start || coord > stop {
                return 0.0;
            }
            scalar *= if coord < peak {
                (coord - start) / (peak - start)
            } else {
                (stop - coord) / (stop - peak)
            };
            if scalar == 0.0 {
                return 0.0;
            }
        }
        scalar
    }
}

/// Read one DICT number at `pos` (the lead byte position); returns the value
/// and the position after it.
fn dict_number(data: &[u8], pos: usize) -> Result<(f64, usize), Error> {
    let lead = *data
        .get(pos)
        .ok_or_else(|| corrupted("Unexpected end of DICT"))?;
    let mut p = pos + 1;
    match lead {
        28 => {
            let b = dict_bytes(data, p, 2)?;
            Ok((f64::from(i16::from_be_bytes([b[0], b[1]])), p + 2))
        }
        29 => {
            let b = dict_bytes(data, p, 4)?;
            Ok((
                f64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])),
                p + 4,
            ))
        }
        30 => {
            let mut nibbles = Vec::new();
            loop {
                let byte = *data
                    .get(p)
                    .ok_or_else(|| corrupted("Unexpected end of DICT"))?;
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
            Ok((text.parse::<f64>().unwrap_or(0.0), p))
        }
        32..=246 => Ok((f64::from(i32::from(lead) - 139), p)),
        247..=250 => {
            let b = *data
                .get(p)
                .ok_or_else(|| corrupted("Unexpected end of DICT"))?;
            Ok((
                (f64::from(lead) - 247.0) * 256.0 + f64::from(b) + 108.0,
                p + 1,
            ))
        }
        251..=254 => {
            let b = *data
                .get(p)
                .ok_or_else(|| corrupted("Unexpected end of DICT"))?;
            Ok((
                -(f64::from(lead) - 251.0) * 256.0 - f64::from(b) - 108.0,
                p + 1,
            ))
        }
        other => Err(corrupted(format!("Invalid DICT operand byte: {other}"))),
    }
}

/// Apply a CFF2 DICT blend to the operand stack (the last operand is the
/// number of blended values, followed by their per-region deltas).
fn apply_dict_blend(
    stack: &mut Vec<f64>,
    vsindex: usize,
    var_store: Option<&VarStore>,
) -> Result<(), Error> {
    let store =
        var_store.ok_or_else(|| corrupted("Blend operator used without a variation store"))?;
    let Some(count) = stack.pop() else {
        return Ok(());
    };
    let count = count as i64;
    if count <= 0 {
        return Ok(());
    }
    let count = count as usize;
    let regions = store.region_count(vsindex);
    let needed = count * (regions + 1);
    if stack.len() < needed {
        return Err(corrupted(format!(
            "Blend operator requires {needed} operands, got {}",
            stack.len()
        )));
    }
    let start = stack.len() - needed;
    let operands: Vec<f64> = stack.drain(start..).collect();
    let scalars = store.scalars(vsindex);
    let mut values = Vec::with_capacity(count);
    for i in 0..count {
        let mut value = operands[i];
        for (r, scalar) in scalars.iter().enumerate() {
            value += operands[count + i * regions + r] * scalar;
        }
        values.push(value);
    }
    stack.extend(values);
    Ok(())
}

/// One CFF2 DICT operator and its operand stack.
type Cff2Dict = Vec<(u32, Vec<f64>)>;

/// Parse a CFF2 DICT into its (operator, operands) pairs in order. Operators:
/// 0..27 single byte, [12, x] escaped as 1200 + x. 22 selects the variation
/// store index; 23 blends the operand stack and emits no entry.
fn parse_dict(data: &[u8], var_store: Option<&VarStore>) -> Result<Cff2Dict, Error> {
    let mut ops = Vec::new();
    let mut stack: Vec<f64> = Vec::new();
    let mut vsindex = 0usize;
    let mut pos = 0usize;
    while pos < data.len() {
        let lead = data[pos];
        pos += 1;
        if lead <= 27 {
            let op = if lead == 12 {
                let second = *data
                    .get(pos)
                    .ok_or_else(|| corrupted("Unexpected end of DICT"))?;
                pos += 1;
                1200 + u32::from(second)
            } else {
                u32::from(lead)
            };
            match op {
                22 => {
                    let value = stack.pop().unwrap_or(0.0);
                    vsindex = if value < 0.0 { 0 } else { value as usize };
                }
                23 => apply_dict_blend(&mut stack, vsindex, var_store)?,
                _ => ops.push((op, std::mem::take(&mut stack))),
            }
        } else {
            let (value, next) = dict_number(data, pos - 1)?;
            pos = next;
            stack.push(value);
        }
    }
    Ok(ops)
}

fn operand(ops: &[(u32, Vec<f64>)], op: u32) -> Option<Vec<f64>> {
    ops.iter()
        .find(|(candidate, _)| *candidate == op)
        .map(|(_, operands)| operands.clone())
}

fn private_range(ops: &[(u32, Vec<f64>)]) -> Option<(usize, usize)> {
    let operands = operand(ops, 18)?;
    let as_usize = |v: f64| -> Option<usize> {
        if v < 0.0 || v.fract() != 0.0 {
            None
        } else {
            Some(v as usize)
        }
    };
    match operands.as_slice() {
        [size, offset] => Some((as_usize(*offset)?, as_usize(*size)?)),
        [only] => Some((as_usize(*only)?, as_usize(*only)?)),
        _ => None,
    }
}

/// Walks the CFF2 table: the CharStrings INDEX plus per-glyph Type 2 state.
pub(crate) fn parse_all(data: &[u8]) -> Result<(Vec<&[u8]>, CffState<'_>), Error> {
    if data.is_empty() {
        return Err(corrupted("Failed to parse CFF2 table: empty data"));
    }
    if data.len() < 5 {
        return Err(corrupted(format!(
            "Failed to parse CFF2 header: need 5 bytes, got {}",
            data.len()
        )));
    }
    let header = &data[..5];
    let (major, minor, header_size, top_len) = (
        header[0],
        header[1],
        usize::from(header[2]),
        usize::from(be16(&header[3..5])),
    );
    if major != 2 || minor != 0 {
        return Err(corrupted(format!("Invalid CFF2 version: {major}.{minor}")));
    }
    if header_size < 5 {
        return Err(corrupted(format!(
            "Invalid CFF2 header size: {header_size}"
        )));
    }
    let top_end = header_size
        .checked_add(top_len)
        .filter(|&end| end <= data.len())
        .ok_or_else(|| corrupted("CFF2 Top DICT runs past the table"))?;
    let top_bytes = &data[header_size..top_end];
    let top_ops = parse_dict(top_bytes, None)
        .map_err(|e| corrupted(format!("Failed to parse CFF2 Top DICT: {}", e.message)))?;
    let charstrings_offset = operand(&top_ops, 17).and_then(|v| v.last().copied());
    let vstore_offset = operand(&top_ops, 24).and_then(|v| v.last().copied());
    let fd_array_offset = operand(&top_ops, 1236).and_then(|v| v.last().copied());
    let fd_select_offset = operand(&top_ops, 1237).and_then(|v| v.last().copied());

    let gsubrs = index(data, header_size + top_len)?;
    let var_store = match vstore_offset {
        Some(offset) => {
            let raw = offset as i64;
            let offset = usize::try_from(raw).map_err(|_| {
                corrupted(format!(
                    "Failed to parse CFF2 variation store: Invalid CFF2 variation store offset: {raw}"
                ))
            })?;
            Some(VarStore::read(data, offset).map_err(|e| {
                corrupted(format!(
                    "Failed to parse CFF2 variation store: {}",
                    e.message
                ))
            })?)
        }
        None => None,
    };

    let glyphs: Vec<&[u8]> = match charstrings_offset {
        Some(offset) => {
            let offset = usize::try_from(offset as i64)
                .map_err(|_| corrupted("Failed to parse CharStrings INDEX: negative seek"))?;
            let ix = index(data, offset).map_err(|e| {
                corrupted(format!("Failed to parse CharStrings INDEX: {}", e.message))
            })?;
            ix.items.iter().map(|&(s, e)| &data[s..e]).collect()
        }
        None => Vec::new(),
    };

    let mut state = CffState {
        gsubrs: gsubrs.items.iter().map(|&(s, e)| &data[s..e]).collect(),
        cff2: true,
        var_store,
        ..CffState::default()
    };

    if let Some(offset) = fd_array_offset {
        let offset = usize::try_from(offset as i64)
            .map_err(|_| corrupted("Failed to parse FDArray: negative seek"))?;
        let fd_index = index(data, offset)
            .map_err(|e| corrupted(format!("Failed to parse FDArray: {}", e.message)))?;
        for &(s, e) in &fd_index.items {
            let ops = parse_dict(&data[s..e], state.var_store.as_ref())
                .map_err(|e| corrupted(format!("Failed to parse FDArray: {}", e.message)))?;
            let source = match private_range(&ops) {
                Some((private_offset, size)) => {
                    let Some(bytes) = private_offset
                        .checked_add(size)
                        .and_then(|end| data.get(private_offset..end))
                    else {
                        state.font_sources.push(FontSource::default());
                        continue;
                    };
                    let private_ops = parse_dict(bytes, state.var_store.as_ref())?;
                    let mut source = FontSource {
                        private: Some(bytes),
                        subrs: Vec::new(),
                    };
                    if let Some(off) = operand(&private_ops, 19).and_then(|v| v.last().copied()) {
                        let absolute = private_offset
                            + usize::try_from(off as i64).map_err(|_| {
                                corrupted("Failed to parse Local Subr INDEX: negative offset")
                            })?;
                        let subr_index = index(data, absolute).map_err(|e| {
                            corrupted(format!("Failed to parse Local Subr INDEX: {}", e.message))
                        })?;
                        source.subrs = subr_index.items.iter().map(|&(s, e)| &data[s..e]).collect();
                    }
                    source
                }
                None => FontSource::default(),
            };
            state.font_sources.push(source);
        }
    }

    if let Some(offset) = fd_select_offset {
        let offset = usize::try_from(offset as i64)
            .map_err(|_| corrupted("Failed to parse FDSelect: negative seek"))?;
        state.fd_select = super::cff::fd_select(data, offset, glyphs.len())
            .map_err(|e| corrupted(format!("Failed to parse FDSelect: {}", e.message)))?;
    }

    Ok((glyphs, state))
}

/// The CharStrings INDEX entries, with the spec-based CFF2 index walk.
pub(super) fn glyphs(data: &[u8]) -> Result<Vec<&[u8]>, Error> {
    parse_all(data).map(|(glyphs, _)| glyphs)
}

/// `Cff2#private_dict(font_index)`: the Private DICT of the Font DICT at
/// `font_index` as `(operator, operands)` pairs, or `None` when the FDArray
/// or its Private entry is absent.
pub(super) fn private_dict(data: &[u8], font_index: usize) -> Result<Option<Cff2Dict>, Error> {
    let (_, state) = parse_all(data)?;
    let Some(source) = state.font_sources.get(font_index) else {
        return Ok(None);
    };
    let Some(bytes) = source.private else {
        return Ok(None);
    };
    parse_dict(bytes, state.var_store.as_ref()).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A CharStrings INDEX with 8-byte offsets near i64::MAX must fail, not overflow.
    #[test]
    fn huge_offsets_fail_without_overflow() {
        for (first, second) in [(i64::MAX, 0), (0, i64::MIN), (i64::MIN, i64::MAX)] {
            let mut d = vec![2, 0, 5, 0, 3, 139 + 8, 139 + 8, 17];
            d.extend_from_slice(&1u32.to_be_bytes()); // count
            d.push(8); // offSize
            d.extend_from_slice(&first.to_be_bytes());
            d.extend_from_slice(&second.to_be_bytes());
            assert!(glyphs(&d).is_err(), "{first} {second}");
        }
    }

    /// fuzz finding: CharStrings INDEX with count 0xFFFFFFFF and offSize 0 never ended.
    #[test]
    fn huge_count_with_zero_off_size_fails_fast() {
        // Header: major 2, minor 0, headerSize 5, topDictLength 3. Top DICT at 5:
        // operand 8, operand 8, operator 17 (CharStrings offset 8, where the INDEX starts).
        let mut d = vec![2, 0, 5, 0, 3, 139 + 8, 139 + 8, 17];
        d.extend_from_slice(&u32::MAX.to_be_bytes()); // count
        d.push(0); // offSize 0
        d.extend_from_slice(&[0; 8]);
        let error = glyphs(&d).unwrap_err();
        assert_eq!(error.class, ErrorClass::CorruptedTable);
        assert_eq!(error.message, "invalid CFF2 offSize: 0");
    }

    /// Header and Top DICT bounds errors carry Ruby `Cff2#parse!` classes/messages.
    #[test]
    fn header_and_top_dict_errors_match_the_table_parser() {
        let e = glyphs(&[]).unwrap_err();
        assert_eq!(e.message, "Failed to parse CFF2 table: empty data");
        let e = glyphs(&[2, 0, 5]).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse CFF2 header: need 5 bytes, got 3"
        );
        let e = glyphs(&[1, 0, 5, 0, 3, 139 + 8, 139 + 8, 17]).unwrap_err();
        assert_eq!(e.message, "Invalid CFF2 version: 1.0");
        let e = glyphs(&[2, 0, 5, 0, 99, 139 + 8, 139 + 8, 17]).unwrap_err();
        assert_eq!(e.message, "CFF2 Top DICT runs past the table");
        // Top DICT operand byte 28 with one byte left: Ruby reports end of DICT.
        let e = glyphs(&[2, 0, 5, 0, 2, 28, 1]).unwrap_err();
        assert_eq!(
            e.message,
            "Failed to parse CFF2 Top DICT: Unexpected end of DICT"
        );
    }
}
