//! Builds CFF2 table bytes: header, Top DICT, Global Subr INDEX, the
//! length-prefixed ItemVariationStore, CharStrings INDEX and Font DICT INDEX
//! (`Variation::Conversion::Cff2TableWriter`, `Cff2CharStringWriter`,
//! `Tables::Cff2::IndexBuilder`, `DictEncoder`).

use super::VARIATION_CONVERSION;
use super::command::VarCmd;
use super::float::f2dot14;
use super::region::RegionSet;
use crate::convert::ConvertError;

const CHARSTRINGS_OPERATOR: i64 = 17;
const FONT_DICT_INDEX_OPERATOR: [u8; 2] = [12, 36];
const VARIATION_STORE_OPERATOR: i64 = 24;
const PRIVATE_OPERATOR: u8 = 18;

const RMOVETO: u8 = 21;
const RLINETO: u8 = 5;
const RRCURVETO: u8 = 8;
const VSINDEX: u8 = 15;
const BLEND: u8 = 16;

fn pack_offset(out: &mut Vec<u8>, value: usize, off_size: usize) {
    match off_size {
        1 => out.push(value as u8),
        2 => out.extend_from_slice(&(value as u16).to_be_bytes()),
        3 => out.extend_from_slice(&[
            ((value >> 16) & 0xFF) as u8,
            ((value >> 8) & 0xFF) as u8,
            (value & 0xFF) as u8,
        ]),
        _ => out.extend_from_slice(&(value as u32).to_be_bytes()),
    }
}

/// `Cff2::IndexBuilder.build`: CFF2 INDEXes count with uint32.
pub(crate) fn index_builder(items: &[Vec<u8>]) -> Vec<u8> {
    if items.is_empty() {
        return 0u32.to_be_bytes().to_vec();
    }
    let data_size: usize = items.iter().map(Vec::len).sum();
    let max_offset = data_size + 1;
    let off_size = if max_offset <= 0xFF {
        1
    } else if max_offset <= 0xFFFF {
        2
    } else if max_offset <= 0xFF_FFFF {
        3
    } else {
        4
    };
    let mut out = Vec::new();
    out.extend_from_slice(&(items.len() as u32).to_be_bytes());
    out.push(off_size as u8);
    let mut offset = 1usize;
    pack_offset(&mut out, offset, off_size);
    for item in items {
        offset += item.len();
        pack_offset(&mut out, offset, off_size);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

/// `Cff2::DictEncoder.encode_integer` (the only operand kind the writer emits).
fn encode_integer(out: &mut Vec<u8>, value: i64) {
    if (-107..=107).contains(&value) {
        out.push((value + 139) as u8);
    } else if (108..=1131).contains(&value) {
        let v = value - 108;
        out.push(((v >> 8) + 247) as u8);
        out.push((v & 0xFF) as u8);
    } else if (-1131..=-108).contains(&value) {
        let v = -value - 108;
        out.push(((-(v >> 8)) + 251) as u8);
        out.push(((-(v & 0xFF)) & 0xFF) as u8);
    } else if (-32_768..=32_767).contains(&value) {
        out.push(28);
        out.extend_from_slice(&(value as i16).to_be_bytes());
    } else {
        out.push(29);
        out.extend_from_slice(&(value as i32).to_be_bytes());
    }
}

fn encode_entry(operands: &[i64], operator: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for operand in operands {
        encode_integer(&mut out, *operand);
    }
    out.extend_from_slice(operator);
    out
}

struct Layout {
    top_dict: Vec<u8>,
    charstrings_offset: usize,
    font_dict_index_offset: usize,
    variation_store_offset: Option<usize>,
}

fn same_offsets(a: &Layout, b: &Layout) -> bool {
    a.charstrings_offset == b.charstrings_offset
        && a.font_dict_index_offset == b.font_dict_index_offset
        && a.variation_store_offset == b.variation_store_offset
}

/// Build a complete CFF2 table (`Cff2TableWriter.build`).
pub(crate) fn cff2_table(
    charstrings: &[Vec<u8>],
    regions: Option<&RegionSet>,
    item_region_subsets: Option<&[Vec<usize>]>,
) -> Vec<u8> {
    let global_subr_index = index_builder(&[]);
    let charstrings_index = index_builder(charstrings);
    let font_dict = encode_entry(&[0, 0], &[PRIVATE_OPERATOR]);
    let font_dict_index = index_builder(&[font_dict]);
    let var_store = build_var_store(regions, item_region_subsets);

    let encode_top_dict = |charstrings_offset: usize,
                           font_dict_index_offset: usize,
                           variation_store_offset: Option<usize>| {
        let mut dict = Vec::new();
        dict.extend_from_slice(&encode_entry(
            &[charstrings_offset as i64],
            &[CHARSTRINGS_OPERATOR as u8],
        ));
        dict.extend_from_slice(&encode_entry(
            &[font_dict_index_offset as i64],
            &FONT_DICT_INDEX_OPERATOR,
        ));
        if let Some(offset) = variation_store_offset {
            dict.extend_from_slice(&encode_entry(
                &[offset as i64],
                &[VARIATION_STORE_OPERATOR as u8],
            ));
        }
        dict
    };

    let compute_layout = |top_dict: Vec<u8>| -> Layout {
        let global_subr_offset = 5 + top_dict.len();
        let post_global = global_subr_offset + global_subr_index.len();
        let (variation_store_offset, charstrings_offset) = match var_store.as_ref() {
            Some(store) => {
                let offset = post_global;
                (Some(offset), offset + store.len())
            }
            None => (None, post_global),
        };
        let font_dict_index_offset = charstrings_offset + charstrings_index.len();
        Layout {
            top_dict,
            charstrings_offset,
            font_dict_index_offset,
            variation_store_offset,
        }
    };

    let mut layout = compute_layout(encode_top_dict(0, 0, var_store.as_ref().map(|_| 0)));
    for _ in 0..10 {
        let top_dict = encode_top_dict(
            layout.charstrings_offset,
            layout.font_dict_index_offset,
            layout.variation_store_offset,
        );
        let next = compute_layout(top_dict);
        if same_offsets(&layout, &next) {
            break;
        }
        layout = next;
    }
    let final_dict = encode_top_dict(
        layout.charstrings_offset,
        layout.font_dict_index_offset,
        layout.variation_store_offset,
    );
    let layout = compute_layout(final_dict);

    let mut out = Vec::new();
    out.extend_from_slice(&[2, 0, 5]);
    out.extend_from_slice(&(layout.top_dict.len() as u16).to_be_bytes());
    out.extend_from_slice(&layout.top_dict);
    out.extend_from_slice(&global_subr_index);
    if let Some(store) = var_store.as_ref() {
        out.extend_from_slice(store);
    }
    out.extend_from_slice(&charstrings_index);
    out.extend_from_slice(&font_dict_index);
    out
}

fn build_var_store(
    regions: Option<&RegionSet>,
    item_region_subsets: Option<&[Vec<usize>]>,
) -> Option<Vec<u8>> {
    let regions = regions?;
    if regions.size() == 0 {
        return None;
    }
    let default_subset: Vec<Vec<usize>> = if item_region_subsets.is_none() {
        vec![(0..regions.size()).collect()]
    } else {
        Vec::new()
    };
    let subsets: &[Vec<usize>] = item_region_subsets.unwrap_or(&default_subset);
    if subsets.is_empty() {
        return None;
    }

    let mut region_list = Vec::new();
    region_list.extend_from_slice(&(regions.axis_count() as u16).to_be_bytes());
    region_list.extend_from_slice(&(regions.size() as u16).to_be_bytes());
    for region in regions.regions() {
        for (start, peak, finish) in region.to_axis_triples() {
            region_list.extend_from_slice(&f2dot14(start).to_be_bytes());
            region_list.extend_from_slice(&f2dot14(peak).to_be_bytes());
            region_list.extend_from_slice(&f2dot14(finish).to_be_bytes());
        }
    }

    let header_size = 8 + subsets.len() * 4;
    let region_list_offset = header_size;
    let mut data_offset = region_list_offset + region_list.len();
    let mut data_offsets = Vec::with_capacity(subsets.len());
    let mut data_blobs: Vec<Vec<u8>> = Vec::with_capacity(subsets.len());
    for subset in subsets {
        data_offsets.push(data_offset);
        let mut blob = Vec::new();
        blob.extend_from_slice(&0u16.to_be_bytes());
        blob.extend_from_slice(&0u16.to_be_bytes());
        blob.extend_from_slice(&(subset.len() as u16).to_be_bytes());
        for index in subset {
            blob.extend_from_slice(&(*index as u16).to_be_bytes());
        }
        data_offset += blob.len();
        data_blobs.push(blob);
    }

    let mut store = Vec::new();
    store.extend_from_slice(&1u16.to_be_bytes());
    store.extend_from_slice(&(region_list_offset as u32).to_be_bytes());
    store.extend_from_slice(&(subsets.len() as u16).to_be_bytes());
    for offset in data_offsets {
        store.extend_from_slice(&(offset as u32).to_be_bytes());
    }
    store.extend_from_slice(&region_list);
    for blob in data_blobs {
        store.extend_from_slice(&blob);
    }

    let mut out = Vec::new();
    out.extend_from_slice(&(store.len() as u16).to_be_bytes());
    out.extend_from_slice(&store);
    Some(out)
}

fn write_number(out: &mut Vec<u8>, value: i64) -> Result<(), ConvertError> {
    if (-107..=107).contains(&value) {
        out.push((value + 139) as u8);
    } else if (108..=1131).contains(&value) {
        let adjusted = value - 108;
        out.push((247 + adjusted / 256) as u8);
        out.push((adjusted % 256) as u8);
    } else if (-1131..=-108).contains(&value) {
        let adjusted = -value - 108;
        out.push((251 + adjusted / 256) as u8);
        out.push((adjusted % 256) as u8);
    } else if (-32_768..=32_767).contains(&value) {
        out.push(28);
        out.extend_from_slice(&(value as i16).to_be_bytes());
    } else {
        let fixed = i128::from(value) * 65_536;
        if !(-(1i128 << 31)..=((1i128 << 31) - 1)).contains(&fixed) {
            return Err(ConvertError::new(
                VARIATION_CONVERSION,
                format!("CharString coordinate {value} exceeds the 16.16 fixed range"),
            ));
        }
        out.push(255);
        out.extend_from_slice(&(fixed as i32).to_be_bytes());
    }
    Ok(())
}

/// `Cff2CharStringWriter.encode`.
pub(crate) fn encode_charstring(
    commands: &[VarCmd],
    region_count: usize,
    region_indexes: Option<&[usize]>,
    vsindex: usize,
) -> Result<Vec<u8>, ConvertError> {
    let mut out = Vec::new();
    if commands.is_empty() {
        return Ok(out);
    }
    if vsindex > 0 {
        write_number(&mut out, vsindex as i64)?;
        out.push(VSINDEX);
    }
    let mut current_x = super::command::BlendedNumber::zero(region_count);
    let mut current_y = super::command::BlendedNumber::zero(region_count);

    let emit_value =
        |out: &mut Vec<u8>, value: &super::command::BlendedNumber| -> Result<(), ConvertError> {
            let deltas: Vec<i64> = match region_indexes {
                Some(indexes) => indexes
                    .iter()
                    .map(|&index| value.deltas.get(index).copied().unwrap_or(0))
                    .collect(),
                None => value.deltas.clone(),
            };
            if deltas.iter().all(|d| *d == 0) {
                return write_number(out, value.base);
            }
            write_number(out, value.base)?;
            for delta in deltas {
                write_number(out, delta)?;
            }
            write_number(out, 1)?;
            out.push(BLEND);
            Ok(())
        };

    let emit_values =
        |out: &mut Vec<u8>, values: &[super::command::BlendedNumber]| -> Result<(), ConvertError> {
            for value in values {
                emit_value(out, value)?;
            }
            Ok(())
        };

    for command in commands {
        match command {
            VarCmd::Move { x, y } => {
                emit_values(&mut out, &[x.subtract(&current_x), y.subtract(&current_y)])?;
                out.push(RMOVETO);
                current_x = x.clone();
                current_y = y.clone();
            }
            VarCmd::Line { x, y } => {
                emit_values(&mut out, &[x.subtract(&current_x), y.subtract(&current_y)])?;
                out.push(RLINETO);
                current_x = x.clone();
                current_y = y.clone();
            }
            VarCmd::Curve {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                let values = [
                    x1.subtract(&current_x),
                    y1.subtract(&current_y),
                    x2.subtract(x1),
                    y2.subtract(y1),
                    x.subtract(x2),
                    y.subtract(y2),
                ];
                emit_values(&mut out, &values)?;
                out.push(RRCURVETO);
                current_x = x.clone();
                current_y = y.clone();
            }
        }
    }
    Ok(out)
}
