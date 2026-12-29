//! MATH strategy, mirroring `Subset::TableStrategy::MathTable`.
//!
//! MATH stores glyph IDs in MathVariants coverages, MathGlyphConstruction
//! variant glyphs and GlyphAssembly part glyphs, plus MathGlyphInfo
//! coverages (italics correction, top accent, extended shapes, math kern).
//! The table is rebuilt from its parsed structures with remapped glyph IDs;
//! MathValueRecord DeviceTable offsets are cleared. MathVariants
//! variant/assembly glyphs are added to the glyph closure so retained
//! constructions stay complete.

use std::collections::BTreeSet;

use super::raw_bytes::{byteslice, fail, fetch, i16, p16, u16, u32};
use super::{Mapping, SubsetError};

const TAG: &str = "MATH";
const HEADER_SIZE: usize = 10;
const CONSTANTS_SIZE: usize = 214;
const CONSTANTS_RECORD_START: usize = 8;
const CONSTANTS_RECORD_COUNT: usize = 51;

fn require_range(data: &[u8], abs: usize, len: usize, tag: &str) -> Result<(), SubsetError> {
    if abs.saturating_add(len) > data.len() {
        return Err(fail(
            tag,
            format!("range [{abs}, {}) outside table", abs.saturating_add(len)),
        ));
    }
    Ok(())
}

fn parse_header(data: &[u8], tag: &str) -> Result<(u32, usize, usize, usize), SubsetError> {
    if data.len() < HEADER_SIZE {
        return Err(fail(tag, "table too short"));
    }
    let version = u32(data, 0, tag)?;
    if version != 0x0001_0000 {
        return Err(fail(tag, format!("unsupported MATH version 0x{version:x}")));
    }
    Ok((
        version,
        usize::from(u16(data, 4, tag)?),
        usize::from(u16(data, 6, tag)?),
        usize::from(u16(data, 8, tag)?),
    ))
}

pub(super) fn subset(mapping: &Mapping, data: &[u8]) -> Result<Vec<u8>, SubsetError> {
    let raw = fetch(TAG, data)?;
    let (version, constants_off, glyph_info_off, variants_off) = parse_header(raw, TAG)?;
    if constants_off == 0 || glyph_info_off == 0 || variants_off == 0 {
        return Err(fail(TAG, "MATH header has a null offset"));
    }
    let constants = subset_constants(raw, constants_off)?;
    let glyph_info = subset_glyph_info(raw, glyph_info_off, mapping)?;
    let variants = subset_variants(raw, variants_off, mapping)?;
    assemble(version, &constants, &glyph_info, &variants)
}

/// Expand `glyphs` with variant and assembly-part glyphs of the retained
/// MathVariants coverage entries.
pub(super) fn closure_glyphs(
    raw: &[u8],
    glyphs: &mut BTreeSet<u32>,
    num_glyphs: u32,
) -> Result<(), SubsetError> {
    let (_version, _constants_off, _glyph_info_off, variants_off) = parse_header(raw, TAG)?;
    if variants_off == 0 {
        return Ok(());
    }
    let vert_cov_off = usize::from(u16(raw, variants_off + 2, TAG)?);
    let horiz_cov_off = usize::from(u16(raw, variants_off + 4, TAG)?);
    let vert_count = usize::from(u16(raw, variants_off + 6, TAG)?);
    let horiz_count = usize::from(u16(raw, variants_off + 8, TAG)?);
    let mut pairs: Vec<(usize, usize, usize)> = Vec::new();
    if vert_count > 0 {
        pairs.push((vert_cov_off, vert_count, variants_off + 10));
    }
    if horiz_count > 0 {
        pairs.push((
            horiz_cov_off,
            horiz_count,
            variants_off + 10 + vert_count * 2,
        ));
    }
    loop {
        let mut added = false;
        for &(cov_off, count, offsets_abs) in &pairs {
            if cov_off == 0 {
                continue;
            }
            let coverage = read_coverage(raw, variants_off + cov_off, TAG)?;
            if coverage.len() != count {
                return Err(fail(TAG, "MathVariants coverage count mismatch"));
            }
            for (i, &gid16) in coverage.iter().enumerate() {
                let gid = u32::from(gid16);
                if !glyphs.contains(&gid) {
                    continue;
                }
                let construction_off = usize::from(u16(raw, offsets_abs + i * 2, TAG)?);
                if construction_off == 0 {
                    continue;
                }
                let refs = construction_glyph_refs(raw, variants_off + construction_off)?;
                for r in refs {
                    if u32::from(r) >= num_glyphs {
                        return Err(fail(TAG, format!("variant glyph {r} >= numGlyphs")));
                    }
                    if glyphs.insert(u32::from(r)) {
                        added = true;
                    }
                }
            }
        }
        if !added {
            break;
        }
    }
    Ok(())
}

pub(crate) fn validate(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let (_version, constants_off, glyph_info_off, variants_off) = parse_header(data, TAG)?;
    if constants_off != 0 {
        require_range(data, constants_off, CONSTANTS_SIZE, TAG)?;
    }
    if glyph_info_off != 0 {
        validate_glyph_info(data, glyph_info_off, num_glyphs)?;
    }
    if variants_off != 0 {
        validate_variants(data, variants_off, num_glyphs)?;
    }
    Ok(())
}

fn read_coverage(data: &[u8], abs: usize, tag: &str) -> Result<Vec<u16>, SubsetError> {
    require_range(data, abs, 4, tag)?;
    let format = u16(data, abs, tag)?;
    let glyphs = match format {
        1 => {
            let count = usize::from(u16(data, abs + 2, tag)?);
            require_range(data, abs, 4 + count * 2, tag)?;
            let mut glyphs = Vec::with_capacity(count);
            for i in 0..count {
                glyphs.push(u16(data, abs + 4 + i * 2, tag)?);
            }
            glyphs
        }
        2 => {
            let count = usize::from(u16(data, abs + 2, tag)?);
            require_range(data, abs, 4 + count * 6, tag)?;
            let mut glyphs = Vec::new();
            let mut expected_index = 0usize;
            for i in 0..count {
                let rec = abs + 4 + i * 6;
                let start_g = u16(data, rec, tag)?;
                let end_g = u16(data, rec + 2, tag)?;
                let start_index = usize::from(u16(data, rec + 4, tag)?);
                if end_g < start_g {
                    return Err(fail(tag, "Coverage range start exceeds end"));
                }
                if start_index != expected_index {
                    return Err(fail(tag, "Coverage range index mismatch"));
                }
                for g in start_g..=end_g {
                    glyphs.push(g);
                    expected_index += 1;
                    if g == u16::MAX {
                        break;
                    }
                }
            }
            glyphs
        }
        other => {
            return Err(fail(tag, format!("unsupported Coverage format {other}")));
        }
    };
    for pair in glyphs.windows(2) {
        if pair[1] <= pair[0] {
            return Err(fail(tag, "Coverage glyphs are not strictly sorted"));
        }
    }
    Ok(glyphs)
}

fn coverage_bytes(glyphs: &[u16], tag: &str) -> Result<Vec<u8>, SubsetError> {
    if glyphs.len() > 0xFFFF {
        return Err(fail(tag, "too many coverage glyphs"));
    }
    let mut out = Vec::new();
    p16(&mut out, 1, tag)?;
    p16(&mut out, glyphs.len() as i64, tag)?;
    for &g in glyphs {
        p16(&mut out, i64::from(g), tag)?;
    }
    Ok(out)
}

fn subset_coverage(
    data: &[u8],
    abs: usize,
    mapping: &Mapping,
    tag: &str,
) -> Result<Vec<(u16, u16)>, SubsetError> {
    let glyphs = read_coverage(data, abs, tag)?;
    let mut out = Vec::new();
    for old_gid in glyphs {
        if let Some(new_gid) = mapping.new_id(u32::from(old_gid)) {
            out.push((old_gid, new_gid as u16));
        }
    }
    Ok(out)
}

fn read_value_record(data: &[u8], abs: usize, tag: &str) -> Result<i16, SubsetError> {
    require_range(data, abs, 4, tag)?;
    i16(data, abs, tag)
}

fn subset_constants(data: &[u8], abs: usize) -> Result<Vec<u8>, SubsetError> {
    require_range(data, abs, CONSTANTS_SIZE, TAG)?;
    let mut bytes = data[abs..abs + CONSTANTS_SIZE].to_vec();
    for i in 0..CONSTANTS_RECORD_COUNT {
        let off = CONSTANTS_RECORD_START + i * 4 + 2;
        bytes[off..off + 2].copy_from_slice(&0u16.to_be_bytes());
    }
    Ok(bytes)
}

fn subset_glyph_info(data: &[u8], abs: usize, mapping: &Mapping) -> Result<Vec<u8>, SubsetError> {
    require_range(data, abs, 8, TAG)?;
    let italics_off = usize::from(u16(data, abs, TAG)?);
    let accent_off = usize::from(u16(data, abs + 2, TAG)?);
    let extended_off = usize::from(u16(data, abs + 4, TAG)?);
    let kern_off = usize::from(u16(data, abs + 6, TAG)?);

    let italics = if italics_off == 0 {
        None
    } else {
        subset_value_coverage(data, abs + italics_off, mapping)?
    };
    let accent = if accent_off == 0 {
        None
    } else {
        subset_value_coverage(data, abs + accent_off, mapping)?
    };
    let extended = if extended_off == 0 {
        None
    } else {
        subset_coverage_bytes(data, abs + extended_off, mapping)?
    };
    let kern = if kern_off == 0 {
        None
    } else {
        subset_kern_info(data, abs + kern_off, mapping)?
    };

    let mut out = Vec::new();
    let mut pos = 8usize;
    let mut absolute_offsets = Vec::with_capacity(4);
    for bytes in [&italics, &accent, &extended, &kern] {
        match bytes {
            Some(b) => {
                absolute_offsets.push(pos);
                pos += b.len();
            }
            None => absolute_offsets.push(0),
        }
    }
    for off in absolute_offsets {
        p16(&mut out, off as i64, TAG)?;
    }
    for b in [italics, accent, extended, kern].into_iter().flatten() {
        out.extend_from_slice(&b);
    }
    Ok(out)
}

fn subset_value_coverage(
    data: &[u8],
    abs: usize,
    mapping: &Mapping,
) -> Result<Option<Vec<u8>>, SubsetError> {
    require_range(data, abs, 4, TAG)?;
    let coverage_off = usize::from(u16(data, abs, TAG)?);
    let count = usize::from(u16(data, abs + 2, TAG)?);
    if coverage_off == 0 {
        return Err(fail(TAG, "value coverage offset is null"));
    }
    require_range(data, abs, 4 + count * 4, TAG)?;
    let pairs = subset_coverage(data, abs + coverage_off, mapping, TAG)?;
    if pairs.is_empty() {
        return Ok(None);
    }
    let source_coverage = read_coverage(data, abs + coverage_off, TAG)?;
    let mut values = Vec::with_capacity(pairs.len());
    for (old_gid, _new_gid) in &pairs {
        let index = source_coverage
            .iter()
            .position(|g| g == old_gid)
            .ok_or_else(|| fail(TAG, "value coverage mismatch"))?;
        values.push(read_value_record(data, abs + 4 + index * 4, TAG)?);
    }
    let glyphs: Vec<u16> = pairs.iter().map(|p| p.1).collect();
    let cov = coverage_bytes(&glyphs, TAG)?;
    let mut out = Vec::new();
    p16(&mut out, (4 + pairs.len() * 4) as i64, TAG)?;
    p16(&mut out, pairs.len() as i64, TAG)?;
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
    }
    out.extend_from_slice(&cov);
    Ok(Some(out))
}

fn subset_coverage_bytes(
    data: &[u8],
    abs: usize,
    mapping: &Mapping,
) -> Result<Option<Vec<u8>>, SubsetError> {
    let pairs = subset_coverage(data, abs, mapping, TAG)?;
    if pairs.is_empty() {
        return Ok(None);
    }
    let glyphs: Vec<u16> = pairs.iter().map(|p| p.1).collect();
    Ok(Some(coverage_bytes(&glyphs, TAG)?))
}

fn subset_kern_info(
    data: &[u8],
    abs: usize,
    mapping: &Mapping,
) -> Result<Option<Vec<u8>>, SubsetError> {
    require_range(data, abs, 4, TAG)?;
    let coverage_off = usize::from(u16(data, abs, TAG)?);
    let count = usize::from(u16(data, abs + 2, TAG)?);
    if coverage_off == 0 {
        return Err(fail(TAG, "MathKernInfo coverage offset is null"));
    }
    require_range(data, abs, 4 + count * 8, TAG)?;
    let coverage = read_coverage(data, abs + coverage_off, TAG)?;
    if coverage.len() != count {
        return Err(fail(TAG, "MathKernInfo coverage count mismatch"));
    }
    let mut entries: Vec<(u16, [Option<Vec<u8>>; 4])> = Vec::new();
    for (i, &old_gid) in coverage.iter().enumerate() {
        let Some(new_gid) = mapping.new_id(u32::from(old_gid)) else {
            continue;
        };
        let rec = abs + 4 + i * 8;
        let mut slants: [Option<Vec<u8>>; 4] = [None, None, None, None];
        for (s, slot) in slants.iter_mut().enumerate() {
            let off = usize::from(u16(data, rec + s * 2, TAG)?);
            if off != 0 {
                *slot = Some(normalize_math_kern(data, abs + off)?);
            }
        }
        entries.push((new_gid as u16, slants));
    }
    if entries.is_empty() {
        return Ok(None);
    }
    let glyphs: Vec<u16> = entries.iter().map(|e| e.0).collect();
    let cov = coverage_bytes(&glyphs, TAG)?;
    let header_size = 4 + entries.len() * 8;
    let mut pos = header_size + cov.len();
    let mut cache: Vec<(Vec<u8>, usize)> = Vec::new();
    let mut out_offsets: Vec<[usize; 4]> = Vec::new();
    for (_gid, slants) in &entries {
        let mut offsets = [0usize; 4];
        for (s, bytes) in slants.iter().enumerate() {
            let Some(bytes) = bytes else { continue };
            if let Some((_, off)) = cache.iter().find(|(b, _)| b == bytes) {
                offsets[s] = *off;
            } else {
                cache.push((bytes.clone(), pos));
                offsets[s] = pos;
                pos += bytes.len();
            }
        }
        out_offsets.push(offsets);
    }
    let mut header = Vec::new();
    p16(&mut header, header_size as i64, TAG)?;
    p16(&mut header, entries.len() as i64, TAG)?;
    for offsets in &out_offsets {
        for &off in offsets {
            p16(&mut header, off as i64, TAG)?;
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(&header);
    out.extend_from_slice(&cov);
    let mut seen: Vec<usize> = Vec::new();
    for (idx, (_gid, slants)) in entries.iter().enumerate() {
        for (s, bytes) in slants.iter().enumerate() {
            let Some(bytes) = bytes else { continue };
            let off = out_offsets[idx][s];
            if seen.contains(&off) {
                continue;
            }
            seen.push(off);
            out.extend_from_slice(bytes);
        }
    }
    Ok(Some(out))
}

fn normalize_math_kern(data: &[u8], abs: usize) -> Result<Vec<u8>, SubsetError> {
    require_range(data, abs, 2, TAG)?;
    let height_count = usize::from(u16(data, abs, TAG)?);
    require_range(
        data,
        abs,
        2 + height_count * 4 + (height_count + 1) * 4,
        TAG,
    )?;
    let mut out = Vec::new();
    p16(&mut out, height_count as i64, TAG)?;
    let mut heights = Vec::with_capacity(height_count);
    for i in 0..height_count {
        heights.push(i16(data, abs + 2 + i * 4, TAG)?);
    }
    let mut kerns = Vec::with_capacity(height_count + 1);
    for i in 0..(height_count + 1) {
        kerns.push(i16(data, abs + 2 + height_count * 4 + i * 4, TAG)?);
    }
    for v in heights {
        out.extend_from_slice(&v.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
    }
    for v in kerns {
        out.extend_from_slice(&v.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
    }
    Ok(out)
}

struct ConstructionList {
    coverage: Option<Vec<u8>>,
    constructions: Vec<Vec<u8>>,
    count: usize,
}

fn subset_variants(data: &[u8], abs: usize, mapping: &Mapping) -> Result<Vec<u8>, SubsetError> {
    require_range(data, abs, 10, TAG)?;
    let min_overlap = u16(data, abs, TAG)?;
    let vert_cov_off = usize::from(u16(data, abs + 2, TAG)?);
    let horiz_cov_off = usize::from(u16(data, abs + 4, TAG)?);
    let vert_count = usize::from(u16(data, abs + 6, TAG)?);
    let horiz_count = usize::from(u16(data, abs + 8, TAG)?);
    let vert_offsets_abs = abs + 10;
    let horiz_offsets_abs = vert_offsets_abs + vert_count * 2;
    require_range(data, abs, 10 + vert_count * 2 + horiz_count * 2, TAG)?;
    let vert = subset_construction_list(
        data,
        abs,
        vert_cov_off,
        vert_count,
        vert_offsets_abs,
        mapping,
    )?;
    let horiz = subset_construction_list(
        data,
        abs,
        horiz_cov_off,
        horiz_count,
        horiz_offsets_abs,
        mapping,
    )?;
    build_variants(min_overlap, &vert, &horiz)
}

fn subset_construction_list(
    data: &[u8],
    base: usize,
    cov_off: usize,
    count: usize,
    offsets_abs: usize,
    mapping: &Mapping,
) -> Result<ConstructionList, SubsetError> {
    if count == 0 {
        return Ok(ConstructionList {
            coverage: None,
            constructions: Vec::new(),
            count: 0,
        });
    }
    if cov_off == 0 {
        return Err(fail(TAG, "MathVariants coverage offset is null"));
    }
    let coverage = read_coverage(data, base + cov_off, TAG)?;
    if coverage.len() != count {
        return Err(fail(TAG, "MathVariants coverage count mismatch"));
    }
    let mut constructions = Vec::new();
    let mut new_gids: Vec<u16> = Vec::new();
    for (i, &old_gid) in coverage.iter().enumerate() {
        let Some(new_gid) = mapping.new_id(u32::from(old_gid)) else {
            continue;
        };
        let off = usize::from(u16(data, offsets_abs + i * 2, TAG)?);
        if off == 0 {
            return Err(fail(TAG, "null MathGlyphConstruction offset"));
        }
        let Some(bytes) = subset_construction(data, base + off, mapping)? else {
            continue;
        };
        new_gids.push(new_gid as u16);
        constructions.push(bytes);
    }
    if constructions.is_empty() {
        return Ok(ConstructionList {
            coverage: None,
            constructions: Vec::new(),
            count: 0,
        });
    }
    let cov = coverage_bytes(&new_gids, TAG)?;
    Ok(ConstructionList {
        coverage: Some(cov),
        count: constructions.len(),
        constructions,
    })
}

fn subset_construction(
    data: &[u8],
    abs: usize,
    mapping: &Mapping,
) -> Result<Option<Vec<u8>>, SubsetError> {
    require_range(data, abs, 4, TAG)?;
    let assembly_off = usize::from(u16(data, abs, TAG)?);
    let variant_count = usize::from(u16(data, abs + 2, TAG)?);
    require_range(data, abs, 4 + variant_count * 4, TAG)?;
    let mut variants: Vec<(u16, u16)> = Vec::new();
    for i in 0..variant_count {
        let rec = abs + 4 + i * 4;
        let old_gid = u16(data, rec, TAG)?;
        let advance = u16(data, rec + 2, TAG)?;
        if let Some(new_gid) = mapping.new_id(u32::from(old_gid)) {
            variants.push((new_gid as u16, advance));
        }
    }
    let assembly = if assembly_off > 0 {
        subset_assembly(data, abs + assembly_off, mapping)?
    } else {
        None
    };
    if variants.is_empty() && assembly.is_none() {
        return Ok(None);
    }
    let mut out = Vec::new();
    let header_size = 4 + variants.len() * 4;
    p16(
        &mut out,
        if assembly.is_some() {
            header_size as i64
        } else {
            0
        },
        TAG,
    )?;
    p16(&mut out, variants.len() as i64, TAG)?;
    for (gid, adv) in variants {
        p16(&mut out, i64::from(gid), TAG)?;
        p16(&mut out, i64::from(adv), TAG)?;
    }
    if let Some(bytes) = assembly {
        out.extend_from_slice(&bytes);
    }
    Ok(Some(out))
}

fn subset_assembly(
    data: &[u8],
    abs: usize,
    mapping: &Mapping,
) -> Result<Option<Vec<u8>>, SubsetError> {
    require_range(data, abs, 6, TAG)?;
    let value = i16(data, abs, TAG)?;
    let part_count = usize::from(u16(data, abs + 4, TAG)?);
    require_range(data, abs, 6 + part_count * 10, TAG)?;
    if part_count == 0 {
        return Ok(None);
    }
    let mut parts: Vec<(u16, Vec<u8>)> = Vec::with_capacity(part_count);
    for i in 0..part_count {
        let rec = abs + 6 + i * 10;
        let old_gid = u16(data, rec, TAG)?;
        let Some(new_gid) = mapping.new_id(u32::from(old_gid)) else {
            return Ok(None);
        };
        parts.push((new_gid as u16, byteslice(data, rec + 2, 8, TAG)?.to_vec()));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&value.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    p16(&mut out, parts.len() as i64, TAG)?;
    for (gid, rest) in parts {
        p16(&mut out, i64::from(gid), TAG)?;
        out.extend_from_slice(&rest);
    }
    Ok(Some(out))
}

fn build_variants(
    min_overlap: u16,
    vert: &ConstructionList,
    horiz: &ConstructionList,
) -> Result<Vec<u8>, SubsetError> {
    let header_size = 10 + vert.count * 2 + horiz.count * 2;
    let mut pos = header_size;
    let vert_cov_off = if let Some(cov) = &vert.coverage {
        let at = pos;
        pos += cov.len();
        at
    } else {
        0
    };
    let horiz_cov_off = if let Some(cov) = &horiz.coverage {
        let at = pos;
        pos += cov.len();
        at
    } else {
        0
    };
    let mut vert_offsets = Vec::with_capacity(vert.constructions.len());
    for bytes in &vert.constructions {
        vert_offsets.push(pos);
        pos += bytes.len();
    }
    let mut horiz_offsets = Vec::with_capacity(horiz.constructions.len());
    for bytes in &horiz.constructions {
        horiz_offsets.push(pos);
        pos += bytes.len();
    }
    let mut out = Vec::new();
    p16(&mut out, i64::from(min_overlap), TAG)?;
    p16(&mut out, vert_cov_off as i64, TAG)?;
    p16(&mut out, horiz_cov_off as i64, TAG)?;
    p16(&mut out, vert.count as i64, TAG)?;
    p16(&mut out, horiz.count as i64, TAG)?;
    for off in vert_offsets {
        p16(&mut out, off as i64, TAG)?;
    }
    for off in horiz_offsets {
        p16(&mut out, off as i64, TAG)?;
    }
    if let Some(cov) = &vert.coverage {
        out.extend_from_slice(cov);
    }
    if let Some(cov) = &horiz.coverage {
        out.extend_from_slice(cov);
    }
    for bytes in &vert.constructions {
        out.extend_from_slice(bytes);
    }
    for bytes in &horiz.constructions {
        out.extend_from_slice(bytes);
    }
    Ok(out)
}

fn construction_glyph_refs(data: &[u8], abs: usize) -> Result<Vec<u16>, SubsetError> {
    require_range(data, abs, 4, TAG)?;
    let assembly_off = usize::from(u16(data, abs, TAG)?);
    let variant_count = usize::from(u16(data, abs + 2, TAG)?);
    require_range(data, abs, 4 + variant_count * 4, TAG)?;
    let mut refs = Vec::with_capacity(variant_count);
    for i in 0..variant_count {
        refs.push(u16(data, abs + 4 + i * 4, TAG)?);
    }
    if assembly_off == 0 {
        return Ok(refs);
    }
    let asm = abs + assembly_off;
    require_range(data, asm, 6, TAG)?;
    let _value = i16(data, asm, TAG)?;
    let part_count = usize::from(u16(data, asm + 4, TAG)?);
    require_range(data, asm, 6 + part_count * 10, TAG)?;
    for i in 0..part_count {
        refs.push(u16(data, asm + 6 + i * 10, TAG)?);
    }
    Ok(refs)
}

fn assemble(
    version: u32,
    constants: &[u8],
    glyph_info: &[u8],
    variants: &[u8],
) -> Result<Vec<u8>, SubsetError> {
    let mut out = Vec::new();
    out.extend_from_slice(&version.to_be_bytes());
    let constants_off = HEADER_SIZE;
    let glyph_info_off = HEADER_SIZE + constants.len();
    let variants_off = HEADER_SIZE + constants.len() + glyph_info.len();
    p16(&mut out, constants_off as i64, TAG)?;
    p16(&mut out, glyph_info_off as i64, TAG)?;
    p16(&mut out, variants_off as i64, TAG)?;
    out.extend_from_slice(constants);
    out.extend_from_slice(glyph_info);
    out.extend_from_slice(variants);
    Ok(out)
}

fn validate_glyph_info(data: &[u8], abs: usize, num_glyphs: u32) -> Result<(), SubsetError> {
    require_range(data, abs, 8, TAG)?;
    let italics_off = usize::from(u16(data, abs, TAG)?);
    let accent_off = usize::from(u16(data, abs + 2, TAG)?);
    let extended_off = usize::from(u16(data, abs + 4, TAG)?);
    let kern_off = usize::from(u16(data, abs + 6, TAG)?);
    if italics_off > 0 {
        validate_value_coverage(data, abs + italics_off, num_glyphs)?;
    }
    if accent_off > 0 {
        validate_value_coverage(data, abs + accent_off, num_glyphs)?;
    }
    if extended_off > 0 {
        validate_coverage(data, abs + extended_off, num_glyphs)?;
    }
    if kern_off > 0 {
        validate_kern_info(data, abs + kern_off, num_glyphs)?;
    }
    Ok(())
}

fn validate_value_coverage(data: &[u8], abs: usize, num_glyphs: u32) -> Result<(), SubsetError> {
    require_range(data, abs, 4, TAG)?;
    let coverage_off = usize::from(u16(data, abs, TAG)?);
    let count = usize::from(u16(data, abs + 2, TAG)?);
    if coverage_off == 0 {
        return Err(fail(TAG, "null coverage offset"));
    }
    require_range(data, abs, 4 + count * 4, TAG)?;
    let coverage = validate_coverage(data, abs + coverage_off, num_glyphs)?;
    if coverage.len() != count {
        return Err(fail(TAG, "coverage count mismatch"));
    }
    Ok(())
}

fn validate_coverage(data: &[u8], abs: usize, num_glyphs: u32) -> Result<Vec<u16>, SubsetError> {
    let glyphs = read_coverage(data, abs, TAG)?;
    for &gid in &glyphs {
        if u32::from(gid) >= num_glyphs {
            return Err(fail(TAG, format!("coverage glyph {gid} >= numGlyphs")));
        }
    }
    Ok(glyphs)
}

fn validate_kern_info(data: &[u8], abs: usize, num_glyphs: u32) -> Result<(), SubsetError> {
    require_range(data, abs, 4, TAG)?;
    let coverage_off = usize::from(u16(data, abs, TAG)?);
    let count = usize::from(u16(data, abs + 2, TAG)?);
    if coverage_off == 0 {
        return Err(fail(TAG, "null MathKernInfo coverage offset"));
    }
    require_range(data, abs, 4 + count * 8, TAG)?;
    let coverage = validate_coverage(data, abs + coverage_off, num_glyphs)?;
    if coverage.len() != count {
        return Err(fail(TAG, "MathKernInfo count mismatch"));
    }
    for i in 0..count {
        let rec = abs + 4 + i * 8;
        for s in 0..4 {
            let off = usize::from(u16(data, rec + s * 2, TAG)?);
            if off == 0 {
                continue;
            }
            let kern = abs + off;
            require_range(data, kern, 2, TAG)?;
            let height_count = usize::from(u16(data, kern, TAG)?);
            require_range(
                data,
                kern,
                2 + height_count * 4 + (height_count + 1) * 4,
                TAG,
            )?;
        }
    }
    Ok(())
}

fn validate_variants(data: &[u8], abs: usize, num_glyphs: u32) -> Result<(), SubsetError> {
    require_range(data, abs, 10, TAG)?;
    let _min_overlap = u16(data, abs, TAG)?;
    let vert_cov_off = usize::from(u16(data, abs + 2, TAG)?);
    let horiz_cov_off = usize::from(u16(data, abs + 4, TAG)?);
    let vert_count = usize::from(u16(data, abs + 6, TAG)?);
    let horiz_count = usize::from(u16(data, abs + 8, TAG)?);
    require_range(data, abs, 10 + vert_count * 2 + horiz_count * 2, TAG)?;
    validate_construction_list(data, abs, vert_cov_off, vert_count, abs + 10, num_glyphs)?;
    validate_construction_list(
        data,
        abs,
        horiz_cov_off,
        horiz_count,
        abs + 10 + vert_count * 2,
        num_glyphs,
    )?;
    Ok(())
}

fn validate_construction_list(
    data: &[u8],
    base: usize,
    cov_off: usize,
    count: usize,
    offsets_abs: usize,
    num_glyphs: u32,
) -> Result<(), SubsetError> {
    if count == 0 {
        return Ok(());
    }
    if cov_off == 0 {
        return Err(fail(TAG, "null variant coverage offset"));
    }
    let coverage = validate_coverage(data, base + cov_off, num_glyphs)?;
    if coverage.len() != count {
        return Err(fail(TAG, "MathVariants coverage count mismatch"));
    }
    for i in 0..count {
        let off = usize::from(u16(data, offsets_abs + i * 2, TAG)?);
        if off == 0 {
            return Err(fail(TAG, "null MathGlyphConstruction offset"));
        }
        let con = base + off;
        require_range(data, con, 4, TAG)?;
        let assembly_off = usize::from(u16(data, con, TAG)?);
        let variant_count = usize::from(u16(data, con + 2, TAG)?);
        require_range(data, con, 4 + variant_count * 4, TAG)?;
        for v in 0..variant_count {
            let gid = u16(data, con + 4 + v * 4, TAG)?;
            if u32::from(gid) >= num_glyphs {
                return Err(fail(TAG, format!("variant glyph {gid} >= numGlyphs")));
            }
        }
        if assembly_off == 0 {
            continue;
        }
        let asm = con + assembly_off;
        require_range(data, asm, 6, TAG)?;
        let part_count = usize::from(u16(data, asm + 4, TAG)?);
        require_range(data, asm, 6 + part_count * 10, TAG)?;
        for p in 0..part_count {
            let gid = u16(data, asm + 6 + p * 10, TAG)?;
            if u32::from(gid) >= num_glyphs {
                return Err(fail(TAG, format!("assembly part glyph {gid} >= numGlyphs")));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subset::Mapping;

    #[test]
    fn rejects_unsupported_version_and_short_table() {
        let err = validate(&[0, 2, 0, 0, 0, 0, 0, 0, 0, 0], 2).expect_err("version");
        assert_eq!(err.class, "Fontisan::SubsettingError");
        assert_eq!(err.message, "MATH: unsupported MATH version 0x20000");
        let err = validate(&[0, 1], 2).expect_err("short");
        assert_eq!(err.message, "MATH: table too short");
    }

    #[test]
    fn rejects_null_header_offsets_and_empty_payload() {
        let mapping = Mapping { old_ids: vec![0] };
        let err = subset(&mapping, &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0]).expect_err("null offset");
        assert_eq!(err.message, "MATH: MATH header has a null offset");
        let err = subset(&mapping, &[]).expect_err("empty");
        assert_eq!(err.message, "MATH: table data is missing or empty");
    }
}
