//! Converts a variable CFF2 font into a variable TrueType font (glyf + gvar)
//! (`Variation::Conversion::Cff2ToTtf`).

use super::command::NumCmd;
use super::glyf_writer::{self, Glyph};
use super::gvar_writer::{self, Tuple as GvarTuple};
use super::quadratic::{self, DEFAULT_TOLERANCE};
use super::region::RegionSet;
use super::{
    CORRUPTED_TABLE, MISSING_TABLE, UNSUPPORTED_VARIATION_CONVERSION, VARIATION_CONVERSION,
};
use crate::convert::{ConvertError, Tables};
use crate::sfnt::{Cff2VarStore, CffState, parse_cff2};
use crate::t2interp::{Interp, Seg};

fn table<'a>(tables: &'a Tables, tag: &[u8; 4]) -> Option<&'a Vec<u8>> {
    tables.iter().find(|(t, _)| t == tag).map(|(_, d)| d)
}

fn set_table(tables: &mut Tables, tag: &[u8; 4], data: Vec<u8>) {
    match tables.iter_mut().find(|(t, _)| t == tag) {
        Some(slot) => slot.1 = data,
        None => tables.push((*tag, data)),
    }
}

fn corrupted(message: impl Into<String>) -> ConvertError {
    ConvertError::new(CORRUPTED_TABLE, message)
}

fn missing(message: impl Into<String>) -> ConvertError {
    ConvertError::new(MISSING_TABLE, message)
}

fn unsupported(message: impl Into<String>) -> ConvertError {
    ConvertError::new(UNSUPPORTED_VARIATION_CONVERSION, message)
}

fn variation_error(message: impl Into<String>) -> ConvertError {
    ConvertError::new(VARIATION_CONVERSION, message)
}

fn excluded(tag: &[u8; 4], preserve_variation: bool) -> bool {
    // Ruby's `%w[CFF2 CFF cvar hmtx hhea maxp head glyf loca gvar]`: "CFF"
    // is three bytes and never matches the four-byte "CFF " tag.
    if matches!(
        tag,
        b"CFF2" | b"cvar" | b"hmtx" | b"hhea" | b"maxp" | b"head" | b"glyf" | b"loca" | b"gvar"
    ) {
        return true;
    }
    if !preserve_variation
        && matches!(
            tag,
            b"fvar" | b"avar" | b"STAT" | b"HVAR" | b"VVAR" | b"MVAR" | b"gvar" | b"cvar"
        )
    {
        return true;
    }
    false
}

pub(crate) fn cff2_to_ttf(
    tables: &Tables,
    preserve_variation: bool,
) -> Result<Tables, ConvertError> {
    let (cff2_glyphs, state) = match table(tables, b"CFF2") {
        Some(data) => {
            parse_cff2(data).map_err(|e| ConvertError::new(e.class.ruby_name(), e.message))?
        }
        None => (Vec::new(), CffState::default()),
    };
    let num_glyphs = parse_num_glyphs(tables)?;
    if cff2_glyphs.len() != num_glyphs {
        return Err(corrupted(format!(
            "CFF2 CharStrings count ({}) does not match maxp.numGlyphs ({num_glyphs})",
            cff2_glyphs.len()
        )));
    }
    let var_store = state.var_store.as_ref();
    let axis_count = parse_axis_count(tables, var_store);
    let regions = build_region_set(var_store, axis_count, preserve_variation)?;
    let region_count = regions.size();

    let mut glyphs: Vec<Glyph> = Vec::with_capacity(num_glyphs);
    let mut tuples_by_glyph: Vec<Vec<GvarTuple>> = vec![Vec::new(); num_glyphs];
    for (glyph_id, glyph_tuples) in tuples_by_glyph.iter_mut().enumerate() {
        let outline = convert_glyph(
            &cff2_glyphs,
            &state,
            glyph_id,
            region_count,
            &regions,
            glyph_tuples,
            preserve_variation,
        )?;
        glyphs.push(Glyph {
            x: outline.x,
            y: outline.y,
            on_curve: outline.on_curve,
            end_pts: outline.end_pts,
        });
    }

    let (glyf, loca, _) = glyf_writer::build_tables(&glyphs);

    let mut result: Tables = Vec::new();
    for (tag, data) in tables {
        if excluded(tag, preserve_variation) {
            continue;
        }
        result.push((*tag, data.clone()));
    }
    set_table(&mut result, b"glyf", glyf);
    set_table(&mut result, b"loca", loca);
    if preserve_variation
        && (table(tables, b"fvar").is_some() || tuples_by_glyph.iter().any(|t| !t.is_empty()))
    {
        let gvar = gvar_writer::build(axis_count, num_glyphs, &tuples_by_glyph)?;
        set_table(&mut result, b"gvar", gvar);
    }
    set_table(&mut result, b"maxp", build_maxp(&glyphs, num_glyphs));
    set_table(
        &mut result,
        b"head",
        build_head(table(tables, b"head"), &glyphs)?,
    );
    let (hmtx, hhea) = build_hmtx_hhea(tables, &glyphs)?;
    set_table(&mut result, b"hmtx", hmtx);
    set_table(&mut result, b"hhea", hhea);
    Ok(result)
}

fn parse_num_glyphs(tables: &Tables) -> Result<usize, ConvertError> {
    let maxp = table(tables, b"maxp").ok_or_else(|| missing("Font missing maxp table"))?;
    if maxp.len() < 6 {
        return Err(missing("Font missing maxp table"));
    }
    Ok(usize::from(u16::from_be_bytes([maxp[4], maxp[5]])))
}

fn parse_axis_count(tables: &Tables, var_store: Option<&Cff2VarStore>) -> usize {
    if let Some(fvar) = table(tables, b"fvar") {
        if fvar.len() >= 10 {
            return usize::from(u16::from_be_bytes([fvar[8], fvar[9]]));
        }
    }
    var_store
        .and_then(|store| store.regions().first())
        .map_or(0, Vec::len)
}

fn build_region_set(
    var_store: Option<&Cff2VarStore>,
    axis_count: usize,
    preserve_variation: bool,
) -> Result<RegionSet, ConvertError> {
    if !preserve_variation {
        return Ok(RegionSet::new(0));
    }
    if let Some(store) = var_store {
        if !store.regions().is_empty() {
            let set = RegionSet::from_cff2(store.regions());
            if axis_count > 0 && set.axis_count() != axis_count {
                return Err(variation_error(format!(
                    "CFF2 variation region axis count ({}) does not match fvar axis count ({axis_count})",
                    set.axis_count()
                )));
            }
            return Ok(set);
        }
    }
    Ok(RegionSet::new(axis_count))
}

struct Charstring {
    path: Vec<NumCmd>,
    nonlinear: Vec<&'static str>,
    used_store_indexes: Vec<usize>,
}

fn segs_to_commands(segs: &[Seg]) -> Vec<NumCmd> {
    segs.iter()
        .map(|seg| match *seg {
            Seg::Move(x, y) => NumCmd::Move { x, y },
            Seg::Line(x, y) => NumCmd::Line { x, y },
            Seg::Curve(c) => NumCmd::Curve {
                x1: c[0],
                y1: c[1],
                x2: c[2],
                y2: c[3],
                x: c[4],
                y: c[5],
            },
        })
        .collect()
}

fn charstring_for_glyph(
    glyphs: &[&[u8]],
    state: &CffState<'_>,
    glyph_id: usize,
    active_region: Option<usize>,
    item_region_indices: &[Vec<u16>],
) -> Result<Option<Charstring>, ConvertError> {
    let Some(data) = glyphs.get(glyph_id) else {
        return Ok(None);
    };
    let subrs: Option<&[&[u8]]> = if state.font_sources.is_empty() {
        None
    } else {
        let fd = state.fd_select.get(glyph_id).copied().unwrap_or(0) as usize;
        state
            .font_sources
            .get(fd)
            .and_then(|source| (!source.subrs.is_empty()).then_some(source.subrs.as_slice()))
    };
    let mut interp = Interp::new(&state.gsubrs, subrs);
    interp.enable_cff2(active_region, item_region_indices.to_vec());
    interp
        .run_main(data)
        .map_err(|e| corrupted(format!("Failed to parse CharString: {e}")))?;
    Ok(Some(Charstring {
        path: segs_to_commands(&interp.path),
        nonlinear: interp.nonlinear_operations().to_vec(),
        used_store_indexes: interp.used_store_indexes().to_vec(),
    }))
}

fn ensure_linear(operations: &[&'static str], glyph_id: usize) -> Result<(), ConvertError> {
    if operations.is_empty() {
        return Ok(());
    }
    let mut unique: Vec<&'static str> = Vec::new();
    for op in operations {
        if !unique.contains(op) {
            unique.push(*op);
        }
    }
    Err(unsupported(format!(
        "CFF2 glyph {glyph_id} uses non-linear CharString operator(s) {}; \
         cannot convert to linear gvar tuple deltas",
        unique.join(", ")
    )))
}

fn used_region_indexes(
    used_store_indexes: &[usize],
    var_store: Option<&Cff2VarStore>,
) -> Vec<usize> {
    let Some(store) = var_store else {
        return Vec::new();
    };
    let mut out: Vec<usize> = Vec::new();
    for &store_index in used_store_indexes {
        let Some(indices) = store.item_region_indices().get(store_index) else {
            continue;
        };
        for &index in indices {
            let index = usize::from(index);
            if !out.contains(&index) {
                out.push(index);
            }
        }
    }
    out
}

fn delta_commands(
    default_commands: &[NumCmd],
    basis_commands: &[NumCmd],
    glyph_id: usize,
    region: usize,
) -> Result<Vec<NumCmd>, ConvertError> {
    if default_commands.len() != basis_commands.len() {
        return Err(unsupported(format!(
            "CFF2 glyph {glyph_id} region {region} changes path topology \
             ({} vs {} commands); cannot convert to gvar",
            default_commands.len(),
            basis_commands.len()
        )));
    }
    let mut out = Vec::with_capacity(default_commands.len());
    for (command, basis) in default_commands.iter().zip(basis_commands.iter()) {
        if command.kind_name() != basis.kind_name() {
            return Err(unsupported(format!(
                "CFF2 glyph {glyph_id} region {region} changes command type \
                 ({} vs {}); cannot convert to gvar",
                command.kind_name(),
                basis.kind_name()
            )));
        }
        out.push(match (command, basis) {
            (NumCmd::Move { x, y }, NumCmd::Move { x: bx, y: by }) => NumCmd::Move {
                x: bx - x,
                y: by - y,
            },
            (NumCmd::Line { x, y }, NumCmd::Line { x: bx, y: by }) => NumCmd::Line {
                x: bx - x,
                y: by - y,
            },
            (
                NumCmd::Curve {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                },
                NumCmd::Curve {
                    x1: bx1,
                    y1: by1,
                    x2: bx2,
                    y2: by2,
                    x: bx,
                    y: by,
                },
            ) => NumCmd::Curve {
                x1: bx1 - x1,
                y1: by1 - y1,
                x2: bx2 - x2,
                y2: by2 - y2,
                x: bx - x,
                y: by - y,
            },
            _ => unreachable!("command kinds checked above"),
        });
    }
    Ok(out)
}

fn convert_glyph(
    glyphs: &[&[u8]],
    state: &CffState<'_>,
    glyph_id: usize,
    region_count: usize,
    regions: &RegionSet,
    tuples: &mut Vec<GvarTuple>,
    preserve_variation: bool,
) -> Result<quadratic::Outline, ConvertError> {
    let var_store = state.var_store.as_ref();
    let item_region_indices: Vec<Vec<u16>> = var_store
        .map(|store| store.item_region_indices().to_vec())
        .unwrap_or_default();

    let Some(charstring) =
        charstring_for_glyph(glyphs, state, glyph_id, None, &item_region_indices)?
    else {
        return Ok(quadratic::Outline {
            x: Vec::new(),
            y: Vec::new(),
            on_curve: Vec::new(),
            end_pts: Vec::new(),
            x_deltas: vec![Vec::new(); region_count],
            y_deltas: vec![Vec::new(); region_count],
        });
    };
    ensure_linear(&charstring.nonlinear, glyph_id)?;
    let default_commands = charstring.path;
    let mut region_commands: Vec<Option<Vec<NumCmd>>> = vec![None; region_count];
    if preserve_variation {
        let used_regions = used_region_indexes(&charstring.used_store_indexes, var_store);
        for region in used_regions {
            let Some(basis) =
                charstring_for_glyph(glyphs, state, glyph_id, Some(region), &item_region_indices)?
            else {
                continue;
            };
            ensure_linear(&basis.nonlinear, glyph_id)?;
            let delta = delta_commands(&default_commands, &basis.path, glyph_id, region)?;
            if region < region_count {
                region_commands[region] = Some(delta);
            }
        }
    }
    let outline = quadratic::build(
        &default_commands,
        &region_commands,
        region_count,
        DEFAULT_TOLERANCE,
    );
    if preserve_variation {
        append_tuples(&outline, regions, region_count, tuples);
    }
    Ok(outline)
}

fn append_tuples(
    outline: &quadratic::Outline,
    regions: &RegionSet,
    region_count: usize,
    tuples: &mut Vec<GvarTuple>,
) {
    for region in 0..region_count {
        let (Some(dx), Some(dy)) = (outline.x_deltas.get(region), outline.y_deltas.get(region))
        else {
            continue;
        };
        if !(dx.iter().any(|v| *v != 0) || dy.iter().any(|v| *v != 0)) {
            continue;
        }
        let Some(region_data) = regions.get(region) else {
            continue;
        };
        let mut tuple_dx = dx.clone();
        tuple_dx.extend_from_slice(&[0, 0, 0, 0]);
        let mut tuple_dy = dy.clone();
        tuple_dy.extend_from_slice(&[0, 0, 0, 0]);
        tuples.push(GvarTuple {
            region: region_data.clone(),
            dx: tuple_dx,
            dy: tuple_dy,
        });
    }
}

fn build_maxp(glyphs: &[Glyph], num_glyphs: usize) -> Vec<u8> {
    let max_points = glyphs.iter().map(|g| g.x.len()).max().unwrap_or(0);
    let max_contours = glyphs.iter().map(|g| g.end_pts.len()).max().unwrap_or(0);
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    for value in [
        num_glyphs,
        max_points,
        max_contours,
        0,
        0,
        2,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ] {
        out.extend_from_slice(&(value as u16).to_be_bytes());
    }
    out
}

fn build_head(head: Option<&Vec<u8>>, glyphs: &[Glyph]) -> Result<Vec<u8>, ConvertError> {
    let head = head
        .filter(|h| h.len() >= 52)
        .ok_or_else(|| missing("Font missing head table"))?;
    let mut data = head.clone();
    data[50..52].copy_from_slice(&1u16.to_be_bytes());
    let non_empty: Vec<&Glyph> = glyphs.iter().filter(|g| !g.x.is_empty()).collect();
    if !non_empty.is_empty() {
        let min_x = non_empty
            .iter()
            .flat_map(|g| g.x.iter())
            .min()
            .copied()
            .unwrap_or(0);
        let min_y = non_empty
            .iter()
            .flat_map(|g| g.y.iter())
            .min()
            .copied()
            .unwrap_or(0);
        let max_x = non_empty
            .iter()
            .flat_map(|g| g.x.iter())
            .max()
            .copied()
            .unwrap_or(0);
        let max_y = non_empty
            .iter()
            .flat_map(|g| g.y.iter())
            .max()
            .copied()
            .unwrap_or(0);
        data[36..38].copy_from_slice(&(min_x as i16).to_be_bytes());
        data[38..40].copy_from_slice(&(min_y as i16).to_be_bytes());
        data[40..42].copy_from_slice(&(max_x as i16).to_be_bytes());
        data[42..44].copy_from_slice(&(max_y as i16).to_be_bytes());
    }
    Ok(data)
}

fn parse_hmtx(hmtx: &[u8], hmetrics_count: usize, num_glyphs: usize) -> (Vec<i64>, Vec<i64>) {
    let mut advances: Vec<i64> = Vec::new();
    let mut lsbs: Vec<i64> = Vec::new();
    let mut pos = 0usize;
    for index in 0..hmetrics_count.min(num_glyphs) {
        let start = index * 4;
        let advance = hmtx
            .get(start..start + 2)
            .map(|b| i64::from(u16::from_be_bytes([b[0], b[1]])))
            .unwrap_or(0);
        let lsb = hmtx
            .get(start + 2..start + 4)
            .map(|b| i64::from(i16::from_be_bytes([b[0], b[1]])))
            .unwrap_or(0);
        advances.push(advance);
        lsbs.push(lsb);
        pos = (index + 1) * 4;
    }
    for index in hmetrics_count..num_glyphs {
        let start = pos + (index - hmetrics_count) * 2;
        let lsb = hmtx
            .get(start..start + 2)
            .map(|b| i64::from(i16::from_be_bytes([b[0], b[1]])))
            .unwrap_or(0);
        advances.push(advances.last().copied().unwrap_or(0));
        lsbs.push(lsb);
    }
    (advances, lsbs)
}

fn build_hmtx_hhea(tables: &Tables, glyphs: &[Glyph]) -> Result<(Vec<u8>, Vec<u8>), ConvertError> {
    let hhea = table(tables, b"hhea")
        .filter(|h| h.len() >= 36)
        .ok_or_else(|| missing("Font missing hhea or hmtx table"))?;
    let hmtx = table(tables, b"hmtx").ok_or_else(|| missing("Font missing hhea or hmtx table"))?;
    let num_glyphs = glyphs.len();
    let hmetrics_count = usize::from(u16::from_be_bytes([hhea[34], hhea[35]]));
    let (advances, source_lsbs) = parse_hmtx(hmtx, hmetrics_count, num_glyphs);

    let mut new_hmtx = Vec::with_capacity(num_glyphs * 4);
    let mut lsbs: Vec<i64> = Vec::with_capacity(num_glyphs);
    for (glyph_id, glyph) in glyphs.iter().enumerate() {
        let advance = advances[glyph_id];
        let lsb = if glyph.x.is_empty() {
            source_lsbs[glyph_id]
        } else {
            *glyph.x.iter().min().unwrap()
        };
        lsbs.push(lsb);
        new_hmtx.extend_from_slice(&(advance as u16).to_be_bytes());
        new_hmtx.extend_from_slice(&(lsb as i16).to_be_bytes());
    }

    let mut new_hhea = hhea.clone();
    new_hhea[34..36].copy_from_slice(&(num_glyphs as u16).to_be_bytes());
    let drawn: Vec<usize> = glyphs
        .iter()
        .enumerate()
        .filter(|(_, g)| !g.x.is_empty())
        .map(|(i, _)| i)
        .collect();
    let max_advance = advances.iter().max().copied().unwrap_or(0);
    if drawn.is_empty() {
        new_hhea[10..12].copy_from_slice(&(max_advance as u16).to_be_bytes());
    } else {
        let min_lsb = drawn.iter().map(|&i| lsbs[i]).min().unwrap_or(0);
        let min_rsb = drawn
            .iter()
            .map(|&i| {
                let glyph = &glyphs[i];
                let min = *glyph.x.iter().min().unwrap();
                let max = *glyph.x.iter().max().unwrap();
                advances[i] - lsbs[i] - (max - min)
            })
            .min()
            .unwrap_or(0);
        let max_extent = drawn
            .iter()
            .map(|&i| {
                let glyph = &glyphs[i];
                let min = *glyph.x.iter().min().unwrap();
                let max = *glyph.x.iter().max().unwrap();
                min + (max - min)
            })
            .max()
            .unwrap_or(0);
        new_hhea[10..12].copy_from_slice(&(max_advance as u16).to_be_bytes());
        new_hhea[12..14].copy_from_slice(&(min_lsb as i16).to_be_bytes());
        new_hhea[14..16].copy_from_slice(&(min_rsb as i16).to_be_bytes());
        new_hhea[16..18].copy_from_slice(&(max_extent as i16).to_be_bytes());
    }
    Ok((new_hmtx, new_hhea))
}
