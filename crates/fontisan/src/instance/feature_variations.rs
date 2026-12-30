//! Port of `Variation::Instancing::FeatureVariationResolver`.

use std::collections::HashMap;

use super::bytes::*;

pub(crate) fn resolve_feature_variations(data: &[u8], norm: &[f64]) -> R<Vec<u8>> {
    if data.len() < 14 {
        return Ok(data.to_vec());
    }
    if bu16(data, 2)? == 0 {
        return Ok(data.to_vec());
    }
    let fv_offset = bu32(data, 10)? as usize;
    if fv_offset == 0 || fv_offset + 8 > data.len() {
        return Ok(data.to_vec());
    }
    let substitutions = select_substitutions(data, norm, fv_offset)?;
    rebuild_layout(data, &substitutions)
}

fn select_substitutions(data: &[u8], norm: &[f64], fv_offset: usize) -> R<HashMap<usize, usize>> {
    let count = bu32(data, fv_offset + 4)? as usize;
    for i in 0..count {
        let record = fv_offset + 8 + i * 8;
        let condition_offset = bu32(data, record)? as usize;
        let substitution_offset = bu32(data, record + 4)? as usize;
        let matches = condition_offset == 0
            || condition_set_matches(data, norm, fv_offset + condition_offset)?;
        if !matches {
            continue;
        }
        if substitution_offset == 0 {
            return Ok(HashMap::new());
        }
        return parse_substitution(data, fv_offset + substitution_offset);
    }
    Ok(HashMap::new())
}

fn condition_set_matches(data: &[u8], norm: &[f64], offset: usize) -> R<bool> {
    let count = usize::from(bu16(data, offset)?);
    for i in 0..count {
        let condition_offset = bu32(data, offset + 2 + i * 4)? as usize;
        if !condition_matches(data, norm, offset + condition_offset)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn condition_matches(data: &[u8], norm: &[f64], offset: usize) -> R<bool> {
    if bu16(data, offset)? != 1 {
        return Ok(false);
    }
    let axis = usize::from(bu16(data, offset + 2)?);
    let minimum = bf2dot14(data, offset + 4)?;
    let maximum = f64::from(bi16(data, offset + 6)?) / 16384.0;
    let value = norm.get(axis).copied().unwrap_or(0.0);
    Ok(value >= minimum && value <= maximum)
}

fn parse_substitution(data: &[u8], offset: usize) -> R<HashMap<usize, usize>> {
    let substitution_count = usize::from(bu16(data, offset + 4)?);
    let mut substitutions = HashMap::new();
    for i in 0..substitution_count {
        let record = offset + 6 + i * 6;
        let feature_index = usize::from(bu16(data, record)?);
        let alternate_offset = bu32(data, record + 2)? as usize;
        substitutions.insert(feature_index, offset + alternate_offset);
    }
    Ok(substitutions)
}

fn rebuild_layout(data: &[u8], substitutions: &HashMap<usize, usize>) -> R<Vec<u8>> {
    let script_offset = usize::from(bu16(data, 4)?);
    let feature_offset = usize::from(bu16(data, 6)?);
    let lookup_offset = usize::from(bu16(data, 8)?);
    let script_len = script_list_length(data, script_offset)?;
    let script_blob = bbytes(data, script_offset, script_len)?;
    let feature_list = build_feature_list(data, feature_offset, substitutions)?;
    if lookup_offset > data.len() {
        return Err(table_end(lookup_offset));
    }
    let tail = bbytes(data, lookup_offset, data.len() - lookup_offset)?;
    let script_pos = 10usize;
    let feature_pos = script_pos + script_blob.len();
    let lookup_pos = feature_pos + feature_list.len();
    if lookup_pos > 0xFFFF {
        return Err(corrupted("Layout table offset overflow"));
    }
    let mut out = Vec::new();
    for v in [
        bu16(data, 0)?,
        0,
        script_pos as u16,
        feature_pos as u16,
        lookup_pos as u16,
    ] {
        out.extend(v.to_be_bytes());
    }
    out.extend_from_slice(script_blob);
    out.extend_from_slice(&feature_list);
    out.extend_from_slice(tail);
    Ok(out)
}

fn script_list_length(data: &[u8], offset: usize) -> R<usize> {
    let count = usize::from(bu16(data, offset)?);
    let mut max_end = 2 + count * 6;
    for i in 0..count {
        let script_offset = usize::from(bu16(data, offset + 2 + i * 6 + 4)?);
        if script_offset == 0 {
            continue;
        }
        let script_abs = offset + script_offset;
        let default_lang = usize::from(bu16(data, script_abs)?);
        let lang_count = usize::from(bu16(data, script_abs + 2)?);
        max_end = max_end.max(script_offset + 4 + lang_count * 6);
        let mut lang_offsets = Vec::new();
        if default_lang != 0 {
            lang_offsets.push(default_lang);
        }
        for j in 0..lang_count {
            lang_offsets.push(usize::from(bu16(data, script_abs + 4 + j * 6 + 4)?));
        }
        for lang_offset in lang_offsets {
            if lang_offset == 0 {
                continue;
            }
            let lang_abs = script_abs + lang_offset;
            let feature_count = usize::from(bu16(data, lang_abs + 4)?);
            max_end = max_end.max((lang_abs - offset) + 6 + feature_count * 2);
        }
    }
    Ok(max_end)
}

fn build_feature_list(
    data: &[u8],
    offset: usize,
    substitutions: &HashMap<usize, usize>,
) -> R<Vec<u8>> {
    let count = usize::from(bu16(data, offset)?);
    let has_substitutions = !substitutions.is_empty();
    let mut entries: Vec<([u8; 4], usize)> = Vec::new();
    let mut blobs: Vec<Vec<u8>> = Vec::new();
    let mut pos = 2 + count * 6;
    for i in 0..count {
        let record = offset + 2 + i * 6;
        let tag = bbytes(data, record, 4)?;
        let tag4 = [tag[0], tag[1], tag[2], tag[3]];
        let feature_offset = usize::from(bu16(data, record + 4)?);
        let abs = if has_substitutions {
            substitutions
                .get(&i)
                .copied()
                .unwrap_or(offset + feature_offset)
        } else {
            offset + feature_offset
        };
        let blob = feature_table_blob(data, abs, &tag4)?;
        if pos > 0xFFFF {
            return Err(corrupted("FeatureList offset overflow"));
        }
        entries.push((tag4, pos));
        blobs.push(blob);
        pos += blobs.last().map_or(0, Vec::len);
    }
    let mut out = Vec::new();
    out.extend((count as u16).to_be_bytes());
    for (tag, off) in entries {
        out.extend_from_slice(&tag);
        out.extend((off as u16).to_be_bytes());
    }
    for blob in blobs {
        out.extend(blob);
    }
    Ok(out)
}

fn feature_table_blob(data: &[u8], offset: usize, tag: &[u8; 4]) -> R<Vec<u8>> {
    let params_offset = usize::from(bu16(data, offset)?);
    let lookup_count = usize::from(bu16(data, offset + 2)?);
    let basic_size = 4 + lookup_count * 2;
    if params_offset == 0 {
        return Ok(bbytes(data, offset, basic_size)?.to_vec());
    }
    let params_size = feature_params_length(data, tag, offset + params_offset)?;
    let total = basic_size.max(params_offset + params_size);
    Ok(bbytes(data, offset, total)?.to_vec())
}

fn feature_params_length(data: &[u8], tag: &[u8; 4], offset: usize) -> R<usize> {
    if tag == b"size" {
        return Ok(10);
    }
    let digits = |a: u8, b: u8| a.is_ascii_digit() && b.is_ascii_digit();
    if tag[0] == b's' && tag[1] == b's' && digits(tag[2], tag[3]) {
        return Ok(4);
    }
    if tag[0] == b'c' && tag[1] == b'v' && digits(tag[2], tag[3]) {
        let char_count = usize::from(bu16(data, offset + 12)?);
        return Ok(14 + char_count * 3);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feature_variations_table() -> Vec<u8> {
        // ScriptList: one DFLT script at offset 8, Script table with no langsys.
        let mut script_list = Vec::new();
        script_list.extend(1u16.to_be_bytes());
        script_list.extend(*b"DFLT");
        script_list.extend(8u16.to_be_bytes());
        script_list.extend(0u16.to_be_bytes()); // defaultLangSys
        script_list.extend(0u16.to_be_bytes()); // langSysCount
        // FeatureList: one liga feature pointing at lookup 0.
        let mut feature_list = Vec::new();
        feature_list.extend(1u16.to_be_bytes());
        feature_list.extend(*b"liga");
        feature_list.extend(8u16.to_be_bytes());
        feature_list.extend(0u16.to_be_bytes()); // params
        feature_list.extend(1u16.to_be_bytes()); // lookup count
        feature_list.extend(0u16.to_be_bytes()); // lookup index
        let lookup_list = 0u16.to_be_bytes().to_vec();
        let script_off = 14usize;
        let feature_off = script_off + script_list.len();
        let lookup_off = feature_off + feature_list.len();
        let fv_off = lookup_off + lookup_list.len();
        // Condition format 1: axis 0 in [0, 0.5].
        let mut condition = Vec::new();
        condition.extend(1u16.to_be_bytes());
        condition.extend(0u16.to_be_bytes());
        condition.extend(0i16.to_be_bytes());
        condition.extend(8192i16.to_be_bytes());
        let mut condition_set = Vec::new();
        condition_set.extend(1u16.to_be_bytes());
        condition_set.extend(6u32.to_be_bytes());
        condition_set.extend(&condition);
        // Substitute feature 0 with alternate feature using lookup 7.
        let mut alternate = Vec::new();
        alternate.extend(0u16.to_be_bytes()); // params
        alternate.extend(1u16.to_be_bytes());
        alternate.extend(7u16.to_be_bytes());
        let mut substitution = Vec::new();
        substitution.extend(0x0001_0000u32.to_be_bytes());
        substitution.extend(1u16.to_be_bytes());
        substitution.extend(0u16.to_be_bytes());
        substitution.extend(12u32.to_be_bytes());
        substitution.extend(&alternate);
        let mut fv = Vec::new();
        fv.extend(1u16.to_be_bytes());
        fv.extend(0u16.to_be_bytes());
        fv.extend(1u32.to_be_bytes());
        fv.extend(16u32.to_be_bytes());
        fv.extend(30u32.to_be_bytes());
        fv.extend(&condition_set);
        fv.extend(&substitution);
        let mut out = Vec::new();
        out.extend(1u16.to_be_bytes());
        out.extend(1u16.to_be_bytes());
        out.extend((script_off as u16).to_be_bytes());
        out.extend((feature_off as u16).to_be_bytes());
        out.extend((lookup_off as u16).to_be_bytes());
        out.extend((fv_off as u32).to_be_bytes());
        out.extend(&script_list);
        out.extend(&feature_list);
        out.extend(&lookup_list);
        out.extend(&fv);
        out
    }

    fn first_feature_lookup(out: &[u8]) -> u16 {
        let feature_off = usize::from(bu16(out, 6).unwrap());
        let feature_table = feature_off + usize::from(bu16(out, feature_off + 6).unwrap());
        bu16(out, feature_table + 4).unwrap()
    }

    #[test]
    fn applies_first_matching_substitution_and_strips_fv() {
        let table = feature_variations_table();
        let out = resolve_feature_variations(&table, &[0.25]).unwrap();
        assert_eq!(&out[0..4], &[0, 1, 0, 0]);
        assert_eq!(first_feature_lookup(&out), 7);
        let out = resolve_feature_variations(&table, &[0.75]).unwrap();
        assert_eq!(&out[0..4], &[0, 1, 0, 0]);
        assert_eq!(first_feature_lookup(&out), 0);
    }
}
