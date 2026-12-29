//! Port of `Variation::Instancing::GdefRewriter` and `LayoutInstancer`'s GDEF
//! resolution.

use super::bytes::*;
use super::hvar::ItemVariationStore;
use crate::convert::Tables;

enum Rewrite {
    Drop,
    Unchanged,
    Changed(Vec<u8>),
}

pub(crate) fn resolve_gdef(tables: &mut Tables, norm: &[f64]) -> R<Option<ItemVariationStore>> {
    let Some(idx) = tables.iter().position(|(t, _)| t == b"GDEF") else {
        return Ok(None);
    };
    let data = tables[idx].1.clone();
    let store = gdef_variation_store(&data);
    let updated = rewrite_gdef(&data, store.as_ref(), norm)?;
    match updated {
        Rewrite::Drop => {
            tables.remove(idx);
        }
        Rewrite::Changed(bytes) => {
            tables[idx].1 = bytes;
        }
        Rewrite::Unchanged => {}
    }
    Ok(store)
}

fn gdef_variation_store(data: &[u8]) -> Option<ItemVariationStore> {
    if data.len() < 18 {
        return None;
    }
    if bu32(data, 0).ok()? < 0x0001_0003 {
        return None;
    }
    let offset = bu32(data, 14).ok()? as usize;
    if offset == 0 || offset >= data.len() {
        return None;
    }
    ItemVariationStore::read(data, offset).ok()
}

fn rewrite_gdef(data: &[u8], store: Option<&ItemVariationStore>, norm: &[f64]) -> R<Rewrite> {
    let version = bu32(data, 0)?;
    if version < 0x0001_0003 {
        return Ok(Rewrite::Unchanged);
    }
    let mut blobs: Vec<(u16, Vec<u8>)> = Vec::new();
    if let Some(b) = class_def_blob(data, bu16(data, 4)?)? {
        blobs.push((4, b));
    }
    if let Some(b) = attach_list_blob(data, bu16(data, 6)?)? {
        blobs.push((6, b));
    }
    if let Some(b) = lig_caret_blob(data, bu16(data, 8)?, store, norm)? {
        blobs.push((8, b));
    }
    if let Some(b) = class_def_blob(data, bu16(data, 10)?)? {
        blobs.push((10, b));
    }
    if let Some(b) = mark_glyph_sets_blob(data, bu16(data, 12)?)? {
        blobs.push((12, b));
    }
    if blobs.is_empty() {
        return Ok(Rewrite::Drop);
    }
    Ok(Rewrite::Changed(build_gdef(&blobs)?))
}

fn checked_at(base: usize, offset: usize) -> R<usize> {
    base.checked_add(offset).ok_or_else(|| table_end(base))
}

fn class_def_blob(data: &[u8], offset: u16) -> R<Option<Vec<u8>>> {
    if offset == 0 {
        return Ok(None);
    }
    let off = usize::from(offset);
    let len = class_def_length(data, off)?;
    Ok(Some(bbytes(data, off, len)?.to_vec()))
}

fn attach_list_blob(data: &[u8], offset: u16) -> R<Option<Vec<u8>>> {
    if offset == 0 {
        return Ok(None);
    }
    let off = usize::from(offset);
    let coverage_offset = usize::from(bu16(data, off)?);
    let glyph_count = usize::from(bu16(data, off + 2)?);
    let mut max_end = 4 + glyph_count * 2;
    if coverage_offset != 0 {
        let cov_at = checked_at(off, coverage_offset)?;
        let coverage_size = coverage_length(data, cov_at)?;
        max_end = max_end.max(coverage_offset + coverage_size);
    }
    for i in 0..glyph_count {
        let point_offset = usize::from(bu16(data, off + 4 + i * 2)?);
        if point_offset == 0 {
            continue;
        }
        let point_at = checked_at(off, point_offset)?;
        let count = usize::from(bu16(data, point_at)?);
        max_end = max_end.max(point_offset + 2 + count * 2);
    }
    Ok(Some(bbytes(data, off, max_end)?.to_vec()))
}

fn mark_glyph_sets_blob(data: &[u8], offset: u16) -> R<Option<Vec<u8>>> {
    if offset == 0 {
        return Ok(None);
    }
    let off = usize::from(offset);
    let format = bu16(data, off)?;
    if format != 1 {
        return Err(corrupted(format!(
            "Unsupported MarkGlyphSets format {format}"
        )));
    }
    let count = usize::from(bu16(data, off + 2)?);
    let mut max_end = 4 + count * 4;
    for i in 0..count {
        let coverage_offset = bu32(data, off + 4 + i * 4)? as usize;
        if coverage_offset == 0 {
            continue;
        }
        let cov_at = checked_at(off, coverage_offset)?;
        let coverage_size = coverage_length(data, cov_at)?;
        max_end = max_end.max(coverage_offset + coverage_size);
    }
    Ok(Some(bbytes(data, off, max_end)?.to_vec()))
}

fn lig_caret_blob(
    data: &[u8],
    offset: u16,
    store: Option<&ItemVariationStore>,
    norm: &[f64],
) -> R<Option<Vec<u8>>> {
    if offset == 0 {
        return Ok(None);
    }
    let off = usize::from(offset);
    let coverage_offset = usize::from(bu16(data, off)?);
    let ligature_count = usize::from(bu16(data, off + 2)?);
    let coverage = if coverage_offset == 0 {
        None
    } else {
        let cov_at = checked_at(off, coverage_offset)?;
        let len = coverage_length(data, cov_at)?;
        Some(bbytes(data, cov_at, len)?.to_vec())
    };
    let mut ligatures = Vec::with_capacity(ligature_count);
    for i in 0..ligature_count {
        let lig_offset = usize::from(bu16(data, off + 4 + i * 2)?);
        let at = checked_at(off, lig_offset)?;
        ligatures.push(lig_glyph_blob(data, at, store, norm)?);
    }
    let header_size = 4 + ligature_count * 2;
    let cov_pos = if coverage.is_some() { header_size } else { 0 };
    let mut pos = header_size + coverage.as_ref().map_or(0, Vec::len);
    let mut offsets = Vec::with_capacity(ligatures.len());
    for blob in &ligatures {
        let current = pos;
        pos += blob.len();
        if current > 0xFFFF {
            return Err(corrupted("LigCaretList offset overflow"));
        }
        offsets.push(current as u16);
    }
    let mut out = Vec::new();
    out.extend((cov_pos as u16).to_be_bytes());
    out.extend((ligature_count as u16).to_be_bytes());
    for o in offsets {
        out.extend(o.to_be_bytes());
    }
    if let Some(c) = coverage {
        out.extend(c);
    }
    for blob in ligatures {
        out.extend(blob);
    }
    Ok(Some(out))
}

fn lig_glyph_blob(
    data: &[u8],
    offset: usize,
    store: Option<&ItemVariationStore>,
    norm: &[f64],
) -> R<Vec<u8>> {
    let caret_count = usize::from(bu16(data, offset)?);
    let mut carets = Vec::with_capacity(caret_count);
    for i in 0..caret_count {
        let caret_offset = usize::from(bu16(data, offset + 2 + i * 2)?);
        let at = checked_at(offset, caret_offset)?;
        carets.push(caret_blob(data, at, store, norm)?);
    }
    let mut pos = 2 + caret_count * 2;
    let mut offsets = Vec::with_capacity(carets.len());
    for blob in &carets {
        let current = pos;
        pos += blob.len();
        if current > 0xFFFF {
            return Err(corrupted("LigGlyph offset overflow"));
        }
        offsets.push(current as u16);
    }
    let mut out = Vec::new();
    out.extend((caret_count as u16).to_be_bytes());
    for o in offsets {
        out.extend(o.to_be_bytes());
    }
    for blob in carets {
        out.extend(blob);
    }
    Ok(out)
}

fn caret_blob(
    data: &[u8],
    offset: usize,
    store: Option<&ItemVariationStore>,
    norm: &[f64],
) -> R<Vec<u8>> {
    match bu16(data, offset)? {
        1 => Ok(bbytes(data, offset, 4)?.to_vec()),
        2 => Ok(bbytes(data, offset, 6)?.to_vec()),
        3 => resolve_caret_format3(data, offset, store, norm),
        other => Err(corrupted(format!("Unsupported CaretValue format {other}"))),
    }
}

fn resolve_caret_format3(
    data: &[u8],
    offset: usize,
    store: Option<&ItemVariationStore>,
    norm: &[f64],
) -> R<Vec<u8>> {
    let coord = bi16(data, offset + 2)?;
    let device_offset = bu16(data, offset + 4)?;
    let device = if device_offset == 0 {
        None
    } else {
        let at = checked_at(offset, usize::from(device_offset))?;
        Some(read_device(data, at)?)
    };
    if device_offset == 0 {
        let mut out = Vec::new();
        out.extend(1u16.to_be_bytes());
        out.extend(coord.to_be_bytes());
        return Ok(out);
    }
    let device = device.expect("device present");
    if variation_index_device(&device) {
        let delta = match store {
            Some(store) => {
                let outer = usize::from(bu16(&device, 0)?);
                let inner = usize::from(bu16(&device, 2)?);
                ot_round(store.delta(outer, inner, norm)?)
            }
            None => 0,
        };
        let updated = clamp_i16(i64::from(coord) + delta) as i16;
        let mut out = Vec::new();
        out.extend(1u16.to_be_bytes());
        out.extend(updated.to_be_bytes());
        return Ok(out);
    }
    let mut out = Vec::new();
    out.extend(3u16.to_be_bytes());
    out.extend(coord.to_be_bytes());
    out.extend(6u16.to_be_bytes());
    out.extend(device);
    Ok(out)
}

fn variation_index_device(device: &[u8]) -> bool {
    device.len() >= 6 && bu16(device, 4).is_ok_and(|v| v == 0x8000)
}

fn read_device(data: &[u8], offset: usize) -> R<Vec<u8>> {
    let start_size = bu16(data, offset)?;
    let end_size = bu16(data, offset + 2)?;
    let format = bu16(data, offset + 4)?;
    if format == 0x8000 {
        return Ok(bbytes(data, offset, 6)?.to_vec());
    }
    if !matches!(format, 1 | 2 | 3) {
        return Err(corrupted(format!("Unsupported Device format {format}")));
    }
    if end_size < start_size {
        return Err(corrupted("Invalid Device range"));
    }
    let count = usize::from(end_size - start_size) + 1;
    let bits = match format {
        1 => 2usize,
        2 => 4,
        _ => 8,
    };
    let length = 6 + ((((count * bits) + 15) / 16) * 2);
    Ok(bbytes(data, offset, length)?.to_vec())
}

fn build_gdef(blobs: &[(u16, Vec<u8>)]) -> R<Vec<u8>> {
    let minor = if blobs.iter().any(|(f, _)| *f == 12) {
        2u16
    } else {
        0
    };
    let header_size = if minor == 0 { 12 } else { 14 };
    let mut pos = header_size;
    let mut fields: Vec<(u16, usize)> = Vec::new();
    let mut body = Vec::new();
    for field in [4u16, 6, 8, 10, 12] {
        if let Some((_, blob)) = blobs.iter().find(|(f, _)| *f == field) {
            if pos > 0xFFFF {
                return Err(corrupted("GDEF offset overflow"));
            }
            fields.push((field, pos));
            body.extend_from_slice(blob);
            pos += blob.len();
        }
    }
    let field_off = |f: u16| -> u16 {
        fields
            .iter()
            .find(|(k, _)| *k == f)
            .map_or(0, |(_, v)| *v as u16)
    };
    let mut out = Vec::new();
    out.extend(1u16.to_be_bytes());
    out.extend(minor.to_be_bytes());
    for f in [4u16, 6, 8, 10] {
        out.extend(field_off(f).to_be_bytes());
    }
    if minor != 0 {
        out.extend(field_off(12).to_be_bytes());
    }
    out.extend(body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16b(v: u16) -> [u8; 2] {
        v.to_be_bytes()
    }

    fn i16b(v: i16) -> [u8; 2] {
        v.to_be_bytes()
    }

    fn store_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(u16b(1)); // format
        bytes.extend(12u32.to_be_bytes()); // regionListOffset
        bytes.extend(u16b(1)); // dataCount
        bytes.extend(22u32.to_be_bytes()); // data offset
        bytes.extend(u16b(1)); // axisCount
        bytes.extend(u16b(1)); // regionCount
        bytes.extend(i16b(0));
        bytes.extend(i16b(16_384));
        bytes.extend(i16b(16_384));
        bytes.extend(u16b(1)); // itemCount
        bytes.extend(u16b(1)); // wordCount
        bytes.extend(u16b(1)); // regionIndexCount
        bytes.extend(u16b(0)); // region index 0
        bytes.extend(i16b(50)); // delta
        bytes
    }

    #[test]
    fn resolves_variation_indexed_ligature_carets_and_drops_store() {
        let mut coverage = Vec::new();
        coverage.extend(u16b(1));
        coverage.extend(u16b(1));
        coverage.extend(u16b(0));

        let mut caret = Vec::new();
        caret.extend(u16b(3));
        caret.extend(i16b(300));
        caret.extend(u16b(6));
        for v in [0u16, 0, 0x8000] {
            caret.extend(u16b(v));
        }

        let mut lig_glyph = Vec::new();
        lig_glyph.extend(u16b(1));
        lig_glyph.extend(u16b(4));
        lig_glyph.extend(&caret);

        let mut lig_caret = Vec::new();
        lig_caret.extend(u16b(6));
        lig_caret.extend(u16b(1));
        lig_caret.extend(u16b(12));
        lig_caret.extend(&coverage);
        lig_caret.extend(&lig_glyph);

        let store = store_bytes();
        let store_offset = 18 + lig_caret.len() as u32;
        let mut gdef = Vec::new();
        gdef.extend(0x0001_0003u32.to_be_bytes());
        for v in [0u16, 0, 18, 0, 0] {
            gdef.extend(u16b(v));
        }
        gdef.extend(store_offset.to_be_bytes());
        gdef.extend(&lig_caret);
        gdef.extend(&store);

        let mut tables: Tables = vec![(*b"GDEF", gdef.clone())];
        let resolved_store = resolve_gdef(&mut tables, &[1.0]).unwrap().expect("store");
        assert_eq!(resolved_store.delta(0, 0, &[1.0]).unwrap(), 50.0);

        let out = &tables[0].1;
        assert_eq!(u16::from_be_bytes([out[0], out[1]]), 1);
        assert_eq!(u16::from_be_bytes([out[2], out[3]]), 0);
        assert!(out.len() < gdef.len());

        let lig_off = usize::from(u16::from_be_bytes([out[8], out[9]]));
        let lig_glyph_off = usize::from(u16::from_be_bytes([out[lig_off + 4], out[lig_off + 5]]));
        let lig_glyph_abs = lig_off + lig_glyph_off;
        let caret_rel = usize::from(u16::from_be_bytes([
            out[lig_glyph_abs + 2],
            out[lig_glyph_abs + 3],
        ]));
        let caret_abs = lig_glyph_abs + caret_rel;
        assert_eq!(u16::from_be_bytes([out[caret_abs], out[caret_abs + 1]]), 1);
        assert_eq!(
            i16::from_be_bytes([out[caret_abs + 2], out[caret_abs + 3]]),
            350
        );
    }
}
