//! Converts a variable TrueType font (glyf + gvar) to a variable
//! OpenType/CFF2 font (`Variation::Conversion::TtfToCff2`).

use super::cff2_writer;
use super::command::{BlendedNumber, VarCmd};
use super::float::ruby_round;
use super::geometry::TrueTypeGeometry;
use super::hvar_writer;
use super::linear_path::CubicVariablePath;
use super::{MISSING_TABLE, region::RegionSet};
use crate::convert::{ConvertError, Tables};
use std::collections::HashMap;

fn table<'a>(tables: &'a Tables, tag: &[u8; 4]) -> Option<&'a Vec<u8>> {
    tables.iter().find(|(t, _)| t == tag).map(|(_, d)| d)
}

fn set_table(tables: &mut Tables, tag: &[u8; 4], data: Vec<u8>) {
    match tables.iter_mut().find(|(t, _)| t == tag) {
        Some(slot) => slot.1 = data,
        None => tables.push((*tag, data)),
    }
}

fn excluded(tag: &[u8; 4], preserve_variation: bool) -> bool {
    // Ruby's `%w[glyf loca gvar cvar CFF CFF2]`: "CFF" is three bytes and
    // never matches the four-byte "CFF " tag.
    if matches!(tag, b"glyf" | b"loca" | b"gvar" | b"cvar" | b"CFF2") {
        return true;
    }
    if !preserve_variation
        && matches!(
            tag,
            b"fvar" | b"avar" | b"STAT" | b"HVAR" | b"VVAR" | b"MVAR"
        )
    {
        return true;
    }
    false
}

pub(crate) fn ttf_to_cff2(
    tables: &Tables,
    preserve_variation: bool,
) -> Result<Tables, ConvertError> {
    let geometry = TrueTypeGeometry::new(tables)?;
    let region_set = &geometry.region_set;
    let (charstrings, subsets) =
        build_charstrings(&geometry, region_set.size(), preserve_variation)?;

    let mut result: Tables = Vec::new();
    for (tag, data) in tables {
        if excluded(tag, preserve_variation) || tag == b"HVAR" {
            continue;
        }
        result.push((*tag, data.clone()));
    }

    let regions = if subsets.is_empty() {
        None
    } else {
        Some(region_set)
    };
    let cff2 = cff2_writer::cff2_table(&charstrings, regions, Some(&subsets));
    set_table(&mut result, b"CFF2", cff2);
    set_table(&mut result, b"maxp", build_maxp(geometry.num_glyphs));
    set_table(&mut result, b"head", build_head(table(tables, b"head"))?);

    if let Some(hvar) = build_hvar(&geometry, preserve_variation, tables)? {
        set_table(&mut result, b"HVAR", hvar);
    }
    Ok(result)
}

type CharstringBuild = (Vec<Vec<u8>>, Vec<Vec<usize>>);

fn build_charstrings(
    geometry: &TrueTypeGeometry<'_>,
    region_count: usize,
    preserve_variation: bool,
) -> Result<CharstringBuild, ConvertError> {
    let mut charstrings: Vec<Vec<u8>> = Vec::with_capacity(geometry.num_glyphs);
    let mut subsets: Vec<Vec<usize>> = Vec::new();
    let mut subset_index: HashMap<Vec<usize>, usize> = HashMap::new();
    for glyph_id in 0..geometry.num_glyphs {
        let glyph = geometry.flatten_glyph(glyph_id)?;
        let path = CubicVariablePath::from_flattened(&glyph);
        if !preserve_variation {
            let stripped = default_only(&path.commands);
            charstrings.push(cff2_writer::encode_charstring(&stripped, 0, None, 0)?);
            continue;
        }
        let used = path.used_regions(region_count);
        if used.is_empty() {
            charstrings.push(cff2_writer::encode_charstring(&path.commands, 0, None, 0)?);
            continue;
        }
        let index = match subset_index.get(&used) {
            Some(&index) => index,
            None => {
                let index = subsets.len();
                subset_index.insert(used.clone(), index);
                subsets.push(used.clone());
                index
            }
        };
        charstrings.push(cff2_writer::encode_charstring(
            &path.commands,
            used.len(),
            Some(&used),
            index,
        )?);
    }
    Ok((charstrings, subsets))
}

fn strip(value: &BlendedNumber) -> BlendedNumber {
    BlendedNumber {
        base: value.base,
        deltas: Vec::new(),
    }
}

fn default_only(commands: &[VarCmd]) -> Vec<VarCmd> {
    commands
        .iter()
        .map(|command| match command {
            VarCmd::Move { x, y } => VarCmd::Move {
                x: strip(x),
                y: strip(y),
            },
            VarCmd::Line { x, y } => VarCmd::Line {
                x: strip(x),
                y: strip(y),
            },
            VarCmd::Curve {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => VarCmd::Curve {
                x1: strip(x1),
                y1: strip(y1),
                x2: strip(x2),
                y2: strip(y2),
                x: strip(x),
                y: strip(y),
            },
        })
        .collect()
}

fn build_maxp(num_glyphs: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(6);
    out.extend_from_slice(&0x0000_5000u32.to_be_bytes());
    out.extend_from_slice(&(num_glyphs as u16).to_be_bytes());
    out
}

fn build_head(head: Option<&Vec<u8>>) -> Result<Vec<u8>, ConvertError> {
    let head = head
        .filter(|h| h.len() >= 52)
        .ok_or_else(|| ConvertError::new(MISSING_TABLE, "TrueType font missing head table"))?;
    let mut data = head.clone();
    data[50] = 0;
    data[51] = 0;
    Ok(data)
}

fn build_hvar(
    geometry: &TrueTypeGeometry<'_>,
    preserve_variation: bool,
    tables: &Tables,
) -> Result<Option<Vec<u8>>, ConvertError> {
    if !preserve_variation {
        return Ok(None);
    }
    if let Some(existing) = table(tables, b"HVAR") {
        if !existing.is_empty() {
            return Ok(Some(existing.clone()));
        }
    }
    if !geometry.advance_variation()? {
        return Ok(None);
    }
    let advance_deltas: Vec<Vec<i64>> = geometry
        .advance_deltas_all()?
        .into_iter()
        .map(|row| row.into_iter().map(ruby_round).collect())
        .collect();
    let regions: &RegionSet = &geometry.region_set;
    hvar_writer::build(regions, &advance_deltas)
}
