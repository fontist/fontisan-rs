//! Post strategy, mirroring `Subset::TableStrategy::Post`.
//!
//! Version 2 glyph names are re-encoded for the subset's glyph order (and
//! version 1 is converted to version 2); the `drop_names` option (and
//! layout-aware web subsetting) rewrites the table as version 3 with no glyph
//! names.

use super::SubsetError;
use super::raw_bytes::{fail, p16, u16, u32};
use crate::sfnt::standard_names::STANDARD_NAMES;

const TAG: &str = "post";
const VERSION_1: u32 = 0x0001_0000;
const VERSION_2: u32 = 0x0002_0000;
const VERSION_25: u32 = 0x0002_5000;
const VERSION_3: u32 = 0x0003_0000;
const VERSION_4: u32 = 0x0004_0000;

pub(super) fn subset(
    mapping: &super::Mapping,
    num_glyphs: u32,
    data: &[u8],
    drop_names: bool,
) -> Result<Vec<u8>, SubsetError> {
    if data.is_empty() {
        return Err(fail(TAG, "table data is missing"));
    }
    if data.len() < 32 {
        return Err(fail(TAG, "table too short"));
    }
    if drop_names {
        return Ok(build_v3(data));
    }
    let version = u32(data, 0, TAG)?;
    match version {
        VERSION_3 => Ok(data.to_vec()),
        VERSION_2 => rebuild_v2(mapping, num_glyphs, data),
        VERSION_1 => rebuild_from_v1(mapping, num_glyphs, data),
        VERSION_25 => Err(fail(TAG, "version 2.5 is not supported")),
        VERSION_4 => Err(fail(TAG, "version 4.0 is not supported")),
        other => Err(fail(TAG, format!("unsupported version 0x{other:x}"))),
    }
}

pub(crate) struct ParsedV2 {
    pub(crate) indices: Vec<u16>,
    pub(crate) custom_names: Vec<Vec<u8>>,
}

/// Parse version 2 name storage: header(32) + numGlyphs + indices + Pascal
/// strings. Public so the output validator can reuse it.
pub(crate) fn parse_v2_table(raw: &[u8]) -> Result<ParsedV2, SubsetError> {
    if raw.len() < 34 {
        return Err(fail(TAG, "table too short"));
    }
    let count = usize::from(u16(raw, 32, TAG)?);
    let need = 34 + count * 2;
    if need > raw.len() {
        return Err(fail(TAG, "glyph name index runs past table"));
    }
    let mut indices = Vec::with_capacity(count);
    for i in 0..count {
        indices.push(u16(raw, 34 + i * 2, TAG)?);
    }
    let mut custom_names: Vec<Vec<u8>> = Vec::new();
    let mut pos = need;
    while pos < raw.len() {
        let length = usize::from(raw[pos]);
        if length == 0 {
            if raw[pos..].iter().all(|&b| b == 0) {
                break;
            }
            custom_names.push(Vec::new());
            pos += 1;
            continue;
        }
        if pos + 1 + length > raw.len() {
            return Err(fail(TAG, "Pascal string runs past table"));
        }
        custom_names.push(raw[pos + 1..pos + 1 + length].to_vec());
        pos += 1 + length;
    }
    Ok(ParsedV2 {
        indices,
        custom_names,
    })
}

fn build_v3(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(&VERSION_3.to_be_bytes());
    if raw.len() >= 32 {
        out.extend_from_slice(&raw[4..32]);
    } else {
        out.extend_from_slice(&[0u8; 28]);
    }
    out
}

fn rebuild_from_v1(
    mapping: &super::Mapping,
    num_glyphs: u32,
    raw: &[u8],
) -> Result<Vec<u8>, SubsetError> {
    let count = num_glyphs as usize;
    if count > 258 {
        return Err(fail(
            TAG,
            format!("version 1 table cannot describe {count} glyphs"),
        ));
    }
    let names: Vec<Vec<u8>> = (0..count)
        .map(|gid| {
            STANDARD_NAMES
                .get(gid)
                .copied()
                .unwrap_or(".notdef")
                .as_bytes()
                .to_vec()
        })
        .collect();
    build_v2(mapping, raw, &names)
}

fn rebuild_v2(
    mapping: &super::Mapping,
    num_glyphs: u32,
    raw: &[u8],
) -> Result<Vec<u8>, SubsetError> {
    let parsed = parse_v2_table(raw)?;
    let count = num_glyphs as usize;
    if parsed.indices.len() < count {
        return Err(fail(
            TAG,
            format!(
                "post has {} names, maxp has {count} glyphs",
                parsed.indices.len()
            ),
        ));
    }
    let mut names = Vec::with_capacity(count);
    for gid in 0..count {
        let index = parsed.indices[gid];
        let name = if index < 258 {
            STANDARD_NAMES
                .get(usize::from(index))
                .copied()
                .unwrap_or(".notdef")
                .as_bytes()
                .to_vec()
        } else {
            parsed
                .custom_names
                .get(usize::from(index - 258))
                .cloned()
                .ok_or_else(|| {
                    fail(
                        TAG,
                        format!("glyph {gid} references missing custom name {index}"),
                    )
                })?
        };
        names.push(name);
    }
    build_v2(mapping, raw, &names)
}

fn build_v2(
    mapping: &super::Mapping,
    raw: &[u8],
    source_names: &[Vec<u8>],
) -> Result<Vec<u8>, SubsetError> {
    let mut indices: Vec<u16> = Vec::with_capacity(mapping.size());
    let mut custom_names: Vec<Vec<u8>> = Vec::new();
    for new_gid in 0..mapping.size() {
        let old_gid = mapping.old_id(new_gid as u32);
        let mut name = match old_gid {
            None => b".notdef".to_vec(),
            Some(old) => source_names
                .get(old as usize)
                .cloned()
                .ok_or_else(|| fail(TAG, format!("glyph {old} has no name")))?,
        };
        if name.len() > 255 {
            return Err(fail(
                TAG,
                format!("glyph name too long ({} bytes)", name.len()),
            ));
        }
        if let Some(std) = STANDARD_NAMES
            .iter()
            .position(|n| n.as_bytes() == name.as_slice())
        {
            indices.push(std as u16);
        } else if let Some(pos) = custom_names.iter().position(|n| *n == name) {
            indices.push((258 + pos) as u16);
        } else {
            let index = 258 + custom_names.len();
            custom_names.push(std::mem::take(&mut name));
            indices.push(index as u16);
        }
    }
    let mut out = Vec::new();
    let mut header = raw[..32].to_vec();
    header[0..4].copy_from_slice(&VERSION_2.to_be_bytes());
    out.extend_from_slice(&header);
    p16(&mut out, mapping.size() as i64, TAG)?;
    for index in indices {
        p16(&mut out, i64::from(index), TAG)?;
    }
    for name in custom_names {
        out.push(name.len() as u8);
        out.extend_from_slice(&name);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subset::Mapping;

    fn v2_table(names: &[&str]) -> Vec<u8> {
        let mut header = vec![0u8; 32];
        header[0..4].copy_from_slice(&VERSION_2.to_be_bytes());
        let mut out = header;
        out.extend_from_slice(&(names.len() as u16).to_be_bytes());
        // name 0 standard .notdef; the rest custom ("foo", "bar").
        out.extend_from_slice(&0u16.to_be_bytes());
        for i in 0..(names.len() - 1) {
            out.extend_from_slice(&(258u16 + i as u16).to_be_bytes());
        }
        for name in &names[1..] {
            out.push(name.len() as u8);
            out.extend_from_slice(name.as_bytes());
        }
        out
    }

    #[test]
    fn rebuilds_version2_names_for_the_subset() {
        let raw = v2_table(&[".notdef", "foo", "qux"]);
        let mapping = Mapping {
            old_ids: vec![0, 2],
        };
        let out = subset(&mapping, 3, &raw, false).expect("subset");
        assert_eq!(u32(&out, 0, TAG).unwrap(), VERSION_2);
        assert_eq!(u16(&out, 32, TAG).unwrap(), 2);
        assert_eq!(u16(&out, 34, TAG).unwrap(), 0); // .notdef
        assert_eq!(u16(&out, 36, TAG).unwrap(), 258); // custom "qux"
        assert_eq!(&out[38..], &[3, b'q', b'u', b'x']);
    }

    #[test]
    fn layout_path_builds_v3_and_unsupported_versions_fail() {
        let raw = v2_table(&[".notdef", "foo"]);
        let mapping = Mapping {
            old_ids: vec![0, 1],
        };
        let out = subset(&mapping, 2, &raw, true).expect("v3");
        assert_eq!(u32(&out, 0, TAG).unwrap(), VERSION_3);
        assert_eq!(out.len(), 32);
        let mut v25 = raw.clone();
        v25[0..4].copy_from_slice(&VERSION_25.to_be_bytes());
        let err = subset(&mapping, 2, &v25, false).expect_err("2.5");
        assert_eq!(err.message, "post: version 2.5 is not supported");
        let err = subset(&mapping, 2, &[], false).expect_err("empty");
        assert_eq!(err.message, "post: table data is missing");
    }
}
