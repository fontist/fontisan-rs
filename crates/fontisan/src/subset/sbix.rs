//! sbix strategy: rebuilds every bitmap strike so its glyphDataOffsets array
//! covers only the subset's glyph IDs. Glyph records are copied verbatim
//! except "dupe" records, whose referenced glyph ID is remapped (dupe targets
//! are added to the glyph closure), mirroring `Subset::TableStrategy::Sbix`.

use std::collections::{BTreeSet, VecDeque};

use super::raw_bytes::{fail, fetch, u16, u32};
use super::{Mapping, SubsetError};

const TAG: &str = "sbix";

struct Record {
    bytes: Vec<u8>,
    dupe: Option<u16>,
}

struct Strike {
    ppem: u16,
    ppi: u16,
    glyphs: Vec<Option<Record>>,
}

struct Parsed {
    num_strikes: u32,
    strikes: Vec<Strike>,
}

pub(super) fn subset(
    mapping: &Mapping,
    data: &[u8],
    num_glyphs: u32,
) -> Result<Vec<u8>, SubsetError> {
    let raw = fetch(TAG, data)?;
    let parsed = parse(raw, num_glyphs, TAG, true)?;
    let new_count = mapping.size();
    let mut strikes: Vec<Vec<u8>> = Vec::with_capacity(parsed.strikes.len());
    for strike in &parsed.strikes {
        let mut records: Vec<Vec<u8>> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();
        let header_size = 4 + (new_count + 1) * 4;
        let mut running = header_size;
        offsets.push(running as u32);
        for new_gid in 0..new_count {
            let old_gid = mapping.old_id(new_gid as u32);
            let record = old_gid
                .and_then(|g| strike.glyphs.get(g as usize))
                .and_then(|r| r.as_ref());
            if let Some(record) = record {
                let bytes = remap_dupe(record, mapping)?;
                running += bytes.len();
                records.push(bytes);
            }
            offsets.push(running as u32);
        }
        let mut out = Vec::new();
        out.extend_from_slice(&strike.ppem.to_be_bytes());
        out.extend_from_slice(&strike.ppi.to_be_bytes());
        for off in offsets {
            out.extend_from_slice(&off.to_be_bytes());
        }
        for r in records {
            out.extend_from_slice(&r);
        }
        strikes.push(out);
    }
    let header_size = 8 + parsed.num_strikes as usize * 4;
    let mut out = Vec::new();
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&parsed.num_strikes.to_be_bytes());
    let mut pos = header_size;
    for strike in &strikes {
        out.extend_from_slice(&(pos as u32).to_be_bytes());
        pos += strike.len();
    }
    for strike in strikes {
        out.extend_from_slice(&strike);
    }
    Ok(out)
}

/// Expand `glyphs` with the targets of "dupe" records used by the retained
/// glyphs.
pub(super) fn closure_glyphs(
    raw: &[u8],
    glyphs: &mut BTreeSet<u32>,
    num_glyphs: u32,
) -> Result<(), SubsetError> {
    let parsed = parse(raw, num_glyphs, TAG, true)?;
    let mut queue: VecDeque<u32> = glyphs.iter().copied().collect();
    while let Some(gid) = queue.pop_front() {
        for strike in &parsed.strikes {
            let record = strike.glyphs.get(gid as usize).and_then(|r| r.as_ref());
            let Some(record) = record else { continue };
            if let Some(target) = record.dupe {
                if glyphs.insert(u32::from(target)) {
                    queue.push_back(u32::from(target));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn validate(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let parsed = parse(data, num_glyphs, TAG, true)?;
    for strike in &parsed.strikes {
        for record in strike.glyphs.iter().flatten() {
            if let Some(target) = record.dupe {
                if u32::from(target) >= num_glyphs {
                    return Err(fail(
                        TAG,
                        format!("dupe record references glyph {target} >= numGlyphs"),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn remap_dupe(record: &Record, mapping: &Mapping) -> Result<Vec<u8>, SubsetError> {
    let Some(target) = record.dupe else {
        return Ok(record.bytes.clone());
    };
    let Some(new_target) = mapping.new_id(u32::from(target)) else {
        return Err(fail(
            TAG,
            format!("dupe record references glyph {target} not in subset"),
        ));
    };
    let mut remapped = record.bytes.clone();
    remapped[8..10].copy_from_slice(&(new_target as u16).to_be_bytes());
    Ok(remapped)
}

fn parse(
    data: &[u8],
    num_glyphs: u32,
    tag: &str,
    validate_dupe_target: bool,
) -> Result<Parsed, SubsetError> {
    if data.len() < 8 {
        return Err(fail(tag, "table too short"));
    }
    let version = u16(data, 0, tag)?;
    if version != 1 {
        return Err(fail(tag, format!("unsupported sbix version {version}")));
    }
    let num_strikes = u32(data, 4, tag)?;
    if 8 + num_strikes as usize * 4 > data.len() {
        return Err(fail(tag, "strike offset array runs past table"));
    }
    let mut offsets = Vec::with_capacity(num_strikes as usize);
    for i in 0..num_strikes as usize {
        offsets.push(u32(data, 8 + i * 4, tag)?);
    }
    let mut strikes = Vec::with_capacity(num_strikes as usize);
    for (index, &strike_off) in offsets.iter().enumerate() {
        let strike_end = if index + 1 < offsets.len() {
            offsets[index + 1]
        } else {
            data.len() as u32
        };
        if strike_off < (8 + num_strikes * 4)
            || strike_end < strike_off
            || strike_end as usize > data.len()
        {
            return Err(fail(tag, "invalid strike offset"));
        }
        strikes.push(parse_strike(
            data,
            strike_off as usize,
            strike_end as usize,
            num_glyphs,
            tag,
            validate_dupe_target,
        )?);
    }
    Ok(Parsed {
        num_strikes,
        strikes,
    })
}

fn parse_strike(
    data: &[u8],
    strike_off: usize,
    strike_end: usize,
    num_glyphs: u32,
    tag: &str,
    validate_dupe_target: bool,
) -> Result<Strike, SubsetError> {
    let size = strike_end - strike_off;
    let header_size = 4 + (num_glyphs as usize + 1) * 4;
    if size < header_size {
        return Err(fail(tag, "strike too short"));
    }
    let ppem = u16(data, strike_off, tag)?;
    let ppi = u16(data, strike_off + 2, tag)?;
    let mut glyph_offsets = Vec::with_capacity(num_glyphs as usize + 1);
    for i in 0..(num_glyphs as usize + 1) {
        glyph_offsets.push(u32(data, strike_off + 4 + i * 4, tag)?);
    }
    for pair in glyph_offsets.windows(2) {
        if pair[1] < pair[0] {
            return Err(fail(tag, "glyph offsets not ascending"));
        }
    }
    if glyph_offsets[0] < header_size as u32
        || glyph_offsets.last().copied().unwrap_or(0) > size as u32
    {
        return Err(fail(tag, "glyph data offsets outside strike"));
    }
    let mut glyphs = Vec::with_capacity(num_glyphs as usize);
    for gid in 0..num_glyphs as usize {
        let start_off = glyph_offsets[gid] as usize;
        let end_off = glyph_offsets[gid + 1] as usize;
        if end_off == start_off {
            glyphs.push(None);
            continue;
        }
        let length = end_off - start_off;
        if length < 8 {
            return Err(fail(tag, "glyph record too short"));
        }
        let abs = strike_off + start_off;
        let bytes = data[abs..abs + length].to_vec();
        let gtype = &bytes[4..8];
        if gtype == b"dupe" {
            if length != 10 {
                return Err(fail(tag, "dupe record must be 10 bytes"));
            }
            let target = u16::from_be_bytes([bytes[8], bytes[9]]);
            if validate_dupe_target && u32::from(target) >= num_glyphs {
                return Err(fail(tag, format!("dupe target {target} >= numGlyphs")));
            }
            glyphs.push(Some(Record {
                bytes,
                dupe: Some(target),
            }));
        } else {
            glyphs.push(Some(Record { bytes, dupe: None }));
        }
    }
    Ok(Strike { ppem, ppi, glyphs })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsupported_version_and_short_table() {
        let mut data = vec![0, 2];
        data.extend_from_slice(&[0u8; 6]);
        let err = validate(&data, 2).expect_err("version 2");
        assert_eq!(err.class, "Fontisan::SubsettingError");
        assert_eq!(err.message, "sbix: unsupported sbix version 2");
        let err = validate(&[0, 1], 2).expect_err("short");
        assert_eq!(err.message, "sbix: table too short");
    }

    #[test]
    fn rejects_dupe_target_past_num_glyphs() {
        // One strike, one glyph, a 10-byte "dupe" record targeting glyph 5.
        let mut strike = Vec::new();
        strike.extend_from_slice(&10u16.to_be_bytes()); // ppem
        strike.extend_from_slice(&72u16.to_be_bytes()); // ppi
        strike.extend_from_slice(&16u32.to_be_bytes()); // glyph 0 offset
        strike.extend_from_slice(&26u32.to_be_bytes()); // glyph 1 offset (end)
        strike.extend_from_slice(&26u32.to_be_bytes()); // glyph 2 offset (end)
        strike.extend_from_slice(&[0, 0, 0, 0, b'd', b'u', b'p', b'e', 0, 5]);
        let mut data = Vec::new();
        data.extend_from_slice(&1u16.to_be_bytes()); // version
        data.extend_from_slice(&0u16.to_be_bytes()); // flags
        data.extend_from_slice(&1u32.to_be_bytes()); // numStrikes
        data.extend_from_slice(&12u32.to_be_bytes()); // strike offset
        data.extend_from_slice(&strike);
        let err = validate(&data, 2).expect_err("bad dupe target");
        assert_eq!(err.message, "sbix: dupe target 5 >= numGlyphs");
    }
}
