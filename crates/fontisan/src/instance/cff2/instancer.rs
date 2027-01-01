//! Port of `Variation::Instancing::Cff2Instancer`.

use super::super::bytes::*;
use super::super::colr;
use super::super::layout;
use super::super::mvar::MvarApplier;
use super::super::{AxisSpace, MISSING_CLASS, get, put, round, update_name, update_os2};
use super::charstring::{CharStringContext, PathCmd, interpret, path_bounds, write_path};
use super::dict::{
    PrivateDict, encode_font_dict, encode_other_top_dict, encode_private_dict, offset_operand,
};
use super::table::{Cff2Table, read_index};
use crate::convert::{ConvertError, Tables};
use crate::instance::hvar::ItemVariationStore;

const CFF2_DROPPED: [&[u8; 4]; 8] = [
    b"fvar", b"avar", b"HVAR", b"VVAR", b"MVAR", b"STAT", b"cvar", b"DSIG",
];

type GlyphBounds = Option<[f64; 4]>;

struct FdPrivate {
    private: PrivateDict,
    local_subrs: Option<Vec<Vec<u8>>>,
}

pub(crate) fn instance_tables_cff2(
    tables: &Tables,
    coords: &[([u8; 4], f64)],
) -> Result<Tables, ConvertError> {
    if get(tables, b"fvar").is_none() {
        return Err(ConvertError::new(
            MISSING_CLASS,
            "Missing required variation table: fvar",
        ));
    }
    for tag in [b"head", b"hhea", b"hmtx", b"maxp", b"CFF2"] {
        if get(tables, tag).is_none() {
            return Err(ConvertError::new(
                "Fontisan::MissingTableError",
                format!(
                    "Font missing required {} table",
                    String::from_utf8_lossy(tag)
                ),
            ));
        }
    }
    let fvar = get(tables, b"fvar").expect("checked");
    let space = AxisSpace::new(fvar, get(tables, b"avar").map(Vec::as_slice))?;
    let location = space.validate(coords)?;
    let norm = space.normalize(&location);

    let maxp = get(tables, b"maxp").expect("checked");
    let num_glyphs = usize::from(bu16(maxp, 4)?);
    let cff2_bytes = get(tables, b"CFF2").expect("checked");
    let cff2 = Cff2Table::parse(cff2_bytes)?;
    let fds = parse_fd_privates(&cff2, &norm)?;

    let mut out: Tables = tables
        .iter()
        .filter(|(t, _)| !CFF2_DROPPED.contains(&t))
        .cloned()
        .collect();
    let (static_cff2, glyph_bounds) = build_static_cff2(&cff2, num_glyphs, &norm, &fds)?;
    put(&mut out, b"CFF2", static_cff2);

    let metrics = read_metrics(tables, num_glyphs)?;
    write_hmtx(&mut out, &metrics, &norm)?;
    if let Some(mvar) = get(tables, b"MVAR") {
        MvarApplier::new(mvar).apply(&mut out, &norm)?;
    }
    update_head_hhea(&mut out, &metrics, &glyph_bounds);
    layout::resolve_layout(&mut out, &norm)?;
    colr::resolve_colr(&mut out, &norm)?;
    update_os2(&mut out, &space, &location);
    update_name(&mut out, fvar, &space, &location)?;
    Ok(out)
}

fn parse_fd_privates(cff2: &Cff2Table, norm: &[f64]) -> R<Vec<Option<FdPrivate>>> {
    let mut out = Vec::with_capacity(cff2.font_dicts.len());
    for fd in 0..cff2.font_dicts.len() {
        let entry = match cff2.private_info(fd) {
            None => None,
            Some((size, offset)) => {
                if size <= 0 || offset < 0 {
                    None
                } else {
                    match cff2.byteslice(offset, size) {
                        None => None,
                        Some(bytes) => {
                            let private = PrivateDict::parse(
                                &bytes,
                                cff2.var_store.as_ref(),
                                Some(norm),
                                true,
                            )?;
                            let local_subrs = match private.get("subrs").and_then(|v| v.as_i64()) {
                                None => None,
                                Some(subrs_offset) => {
                                    let absolute = offset + subrs_offset;
                                    let ix = read_index(&cff2.data, absolute).map_err(|e| {
                                        corrupted(format!(
                                            "Failed to parse Local Subr INDEX: {}",
                                            e.message
                                        ))
                                    })?;
                                    Some(
                                        ix.items
                                            .iter()
                                            .map(|&(s, e)| cff2.data[s..e].to_vec())
                                            .collect(),
                                    )
                                }
                            };
                            Some(FdPrivate {
                                private,
                                local_subrs,
                            })
                        }
                    }
                }
            }
        };
        out.push(entry);
    }
    Ok(out)
}

fn build_static_cff2(
    cff2: &Cff2Table,
    num_glyphs: usize,
    norm: &[f64],
    fds: &[Option<FdPrivate>],
) -> R<(Vec<u8>, Vec<GlyphBounds>)> {
    let mut glyph_bounds: Vec<GlyphBounds> = Vec::with_capacity(num_glyphs);
    let mut charstrings: Vec<Vec<u8>> = Vec::with_capacity(num_glyphs);
    for gid in 0..num_glyphs {
        let path = charstring_path(cff2, fds, gid, norm)?;
        glyph_bounds.push(path_bounds(&path));
        charstrings.push(write_path(&path));
    }
    let charstrings_index = build_index(&charstrings);
    let fd_count = cff2.font_dicts.len().max(1);
    let private_blobs: Vec<Vec<u8>> = (0..fd_count)
        .map(|fd| encode_private_dict(fds.get(fd).and_then(|x| x.as_ref()).map(|p| &p.private)))
        .collect();
    let fd_select = build_fd_select(cff2, num_glyphs, fd_count);
    let table = assemble_cff2(
        cff2,
        &charstrings_index,
        &private_blobs,
        fd_select.as_deref(),
    )?;
    Ok((table, glyph_bounds))
}

fn charstring_path(
    cff2: &Cff2Table,
    fds: &[Option<FdPrivate>],
    gid: usize,
    norm: &[f64],
) -> R<Vec<PathCmd>> {
    if gid >= cff2.charstrings.len() {
        return Ok(Vec::new());
    }
    let fd_index = cff2
        .fd_select
        .as_ref()
        .and_then(|s| s.get(gid))
        .copied()
        .unwrap_or(0) as usize;
    let local_subrs = fds
        .get(fd_index)
        .and_then(|x| x.as_ref())
        .and_then(|f| f.local_subrs.as_deref());
    let ctx = CharStringContext {
        global_subrs: &cff2.global_subrs,
        local_subrs,
        var_store: cff2.var_store.as_ref(),
        coords: norm,
    };
    interpret(&cff2.charstrings[gid], &ctx)
}

fn build_fd_select(cff2: &Cff2Table, num_glyphs: usize, fd_count: usize) -> Option<Vec<u8>> {
    if fd_count <= 1 {
        return None;
    }
    let mut assignments: Vec<u16> = match &cff2.fd_select {
        Some(s) => s.iter().copied().take(num_glyphs).collect(),
        None => vec![0u16; num_glyphs],
    };
    if assignments.len() < num_glyphs {
        assignments.resize(num_glyphs, 0);
    }
    let mut out = vec![0u8];
    for a in assignments {
        out.push(a as u8);
    }
    Some(out)
}

fn assemble_cff2(
    cff2: &Cff2Table,
    charstrings_index: &[u8],
    private_blobs: &[Vec<u8>],
    fd_select: Option<&[u8]>,
) -> R<Vec<u8>> {
    let header_size = 5usize;
    let global_subrs = vec![0u8; 4];
    let fd_placeholders: Vec<Vec<u8>> = private_blobs
        .iter()
        .map(|blob| encode_font_dict(blob, 0))
        .collect();
    let mut fd_array = build_index(&fd_placeholders);
    let other_top = encode_other_top_dict(&cff2.top_dict);
    let offset_entry_size = |code: u32| -> usize { 5 + if code >= 1200 { 2 } else { 1 } };
    let top_dict_size = other_top.len()
        + offset_entry_size(17)
        + offset_entry_size(1236)
        + if fd_select.is_some() {
            offset_entry_size(1237)
        } else {
            0
        };
    let charstrings_pos = header_size + top_dict_size + global_subrs.len();
    let fd_array_pos = charstrings_pos + charstrings_index.len();
    let fd_select_pos = fd_array_pos + fd_array.len();
    let privates_start = fd_select_pos + fd_select.map_or(0, <[u8]>::len);
    let mut private_offsets = Vec::with_capacity(private_blobs.len());
    let mut pos = privates_start;
    for blob in private_blobs {
        private_offsets.push(pos);
        pos += blob.len();
    }
    let fd_dicts: Vec<Vec<u8>> = private_blobs
        .iter()
        .enumerate()
        .map(|(i, blob)| encode_font_dict(blob, private_offsets[i] as u32))
        .collect();
    fd_array = build_index(&fd_dicts);

    let mut top_dict = other_top;
    top_dict.extend(offset_operand(charstrings_pos as u32));
    top_dict.push(17);
    top_dict.extend(offset_operand(fd_array_pos as u32));
    top_dict.extend([12u8, 36]);
    if let Some(_fdsel) = fd_select {
        top_dict.extend(offset_operand(fd_select_pos as u32));
        top_dict.extend([12u8, 37]);
    }
    if top_dict.len() != top_dict_size {
        return Err(corrupted("CFF2 Top DICT size mismatch"));
    }
    let mut table = Vec::new();
    table.extend([2u8, 0, 5]);
    table.extend((top_dict.len() as u16).to_be_bytes());
    table.extend(top_dict);
    table.extend(global_subrs);
    table.extend_from_slice(charstrings_index);
    table.extend(fd_array);
    if let Some(fdsel) = fd_select {
        table.extend_from_slice(fdsel);
    }
    for blob in private_blobs {
        table.extend_from_slice(blob);
    }
    Ok(table)
}

fn build_index(items: &[Vec<u8>]) -> Vec<u8> {
    if items.is_empty() {
        return vec![0, 0, 0, 0];
    }
    let data_len: usize = items.iter().map(Vec::len).sum();
    let max_offset = data_len + 1;
    let off_size = if max_offset <= 0xFF {
        1usize
    } else if max_offset <= 0xFFFF {
        2
    } else if max_offset <= 0xFF_FFFF {
        3
    } else {
        4
    };
    let mut out = Vec::new();
    out.extend((items.len() as u32).to_be_bytes());
    out.push(off_size as u8);
    let mut offset = 1usize;
    write_offset(&mut out, offset, off_size);
    for item in items {
        offset += item.len();
        write_offset(&mut out, offset, off_size);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

fn write_offset(out: &mut Vec<u8>, value: usize, off_size: usize) {
    match off_size {
        1 => out.push(value as u8),
        2 => out.extend((value as u16).to_be_bytes()),
        3 => out.extend([(value >> 16) as u8, (value >> 8) as u8, value as u8]),
        _ => out.extend((value as u32).to_be_bytes()),
    }
}

struct Metrics {
    advances: Vec<i64>,
    lsbs: Vec<i64>,
    hvar: Option<ItemVariationStore>,
}

fn read_metrics(tables: &Tables, num_glyphs: usize) -> R<Metrics> {
    let hhea = get(tables, b"hhea").expect("required");
    let hmtx = get(tables, b"hmtx").expect("required");
    let nhm = usize::from(bu16(hhea, 34)?);
    let mut advances: Vec<i64> = Vec::with_capacity(num_glyphs);
    let mut lsbs: Vec<i64> = Vec::with_capacity(num_glyphs);
    for gid in 0..num_glyphs {
        if gid < nhm {
            advances.push(i64::from(bu16(hmtx, gid * 4)?));
            lsbs.push(i64::from(bi16(hmtx, gid * 4 + 2)?));
        } else {
            advances.push(*advances.last().ok_or_else(bad)?);
            lsbs.push(i64::from(bi16(hmtx, nhm * 4 + (gid - nhm) * 2)?));
        }
    }
    let hvar = get(tables, b"HVAR")
        .map(|h| ItemVariationStore::new_hvar(h))
        .transpose()?;
    Ok(Metrics {
        advances,
        lsbs,
        hvar,
    })
}

fn write_hmtx(out: &mut Tables, metrics: &Metrics, norm: &[f64]) -> R<()> {
    let mut hmtx = Vec::with_capacity(metrics.advances.len() * 4);
    for (gid, &advance) in metrics.advances.iter().enumerate() {
        let updated = match &metrics.hvar {
            Some(hvar) => advance + round(hvar.advance_delta(gid, norm)?),
            None => advance,
        };
        hmtx.extend((updated.max(0) as u16).to_be_bytes());
        hmtx.extend((metrics.lsbs[gid] as i16).to_be_bytes());
    }
    put(out, b"hmtx", hmtx);
    let mut hhea = get(out, b"hhea").expect("required").clone();
    let at = 34;
    if hhea.len() >= at + 2 {
        hhea[at..at + 2].copy_from_slice(&(metrics.advances.len() as u16).to_be_bytes());
    }
    put(out, b"hhea", hhea);
    Ok(())
}

fn update_head_hhea(out: &mut Tables, metrics: &Metrics, glyph_bounds: &[GlyphBounds]) {
    let mut drawn: Vec<(i64, i64, [f64; 4])> = Vec::new();
    for (gid, &advance) in metrics.advances.iter().enumerate() {
        let bounds = glyph_bounds.get(gid).copied().flatten();
        if let Some(b) = bounds {
            drawn.push((advance, metrics.lsbs[gid], b));
        }
    }
    if drawn.is_empty() {
        return;
    }
    if let Some(mut head) = get(out, b"head").cloned() {
        let vals = [
            drawn
                .iter()
                .map(|(_, _, b)| floor_bound_i64(b[0]))
                .min()
                .unwrap_or(0),
            drawn
                .iter()
                .map(|(_, _, b)| floor_bound_i64(b[1]))
                .min()
                .unwrap_or(0),
            drawn
                .iter()
                .map(|(_, _, b)| ceil_bound_i64(b[2]))
                .max()
                .unwrap_or(0),
            drawn
                .iter()
                .map(|(_, _, b)| ceil_bound_i64(b[3]))
                .max()
                .unwrap_or(0),
        ];
        for (i, v) in vals.iter().enumerate() {
            let at = 36 + i * 2;
            if head.len() >= at + 2 {
                head[at..at + 2].copy_from_slice(&(*v as i16).to_be_bytes());
            }
        }
        put(out, b"head", head);
    }
    if let Some(mut hhea) = get(out, b"hhea").cloned() {
        let widths: Vec<i64> = drawn
            .iter()
            .map(|(_, _, b)| ceil_bound_i64(b[2]) - floor_bound_i64(b[0]))
            .collect();
        let min_lsb = drawn.iter().map(|(_, lsb, _)| *lsb).min().unwrap_or(0);
        let min_rsb = drawn
            .iter()
            .enumerate()
            .map(|(i, (advance, lsb, _))| advance - lsb - widths[i])
            .min()
            .unwrap_or(0);
        let max_ext = drawn
            .iter()
            .enumerate()
            .map(|(i, (_, lsb, _))| lsb + widths[i])
            .max()
            .unwrap_or(0);
        let max_adv = metrics.advances.iter().copied().max().unwrap_or(0);
        let values = [
            (max_adv as u16).to_be_bytes(),
            (min_lsb as i16).to_be_bytes(),
            (min_rsb as i16).to_be_bytes(),
            (max_ext as i16).to_be_bytes(),
        ];
        let mut at = 10usize;
        for v in values {
            if hhea.len() >= at + 2 {
                hhea[at..at + 2].copy_from_slice(&v);
            }
            at += 2;
        }
        put(out, b"hhea", hhea);
    }
}

fn floor_bound_i64(v: f64) -> i64 {
    super::charstring::floor_bound(v)
}

fn ceil_bound_i64(v: f64) -> i64 {
    super::charstring::ceil_bound(v)
}
