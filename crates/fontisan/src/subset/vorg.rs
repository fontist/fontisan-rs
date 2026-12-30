//! `VORG` strategy: filter vertical-origin records to the subset, remap
//! glyph IDs, and keep them sorted by glyph index, mirroring
//! `Subset::TableStrategy::Vorg`.

use super::raw_bytes::{fail, fetch, i16, u16};
use super::{Mapping, SubsetError};

const TAG: &str = "VORG";

struct Parsed {
    major: u16,
    minor: u16,
    default_y: i16,
    records: Vec<(u16, i16)>,
}

fn parse(data: &[u8], tag: &str) -> Result<Parsed, SubsetError> {
    if data.len() < 8 {
        return Err(fail(tag, "table too short"));
    }
    let major = u16(data, 0, tag)?;
    let minor = u16(data, 2, tag)?;
    if major != 1 || minor != 0 {
        return Err(fail(
            tag,
            format!("unsupported VORG version {major}.{minor}"),
        ));
    }
    let default_y = i16(data, 4, tag)?;
    let count = usize::from(u16(data, 6, tag)?);
    if 8 + count * 4 > data.len() {
        return Err(fail(tag, "record array runs past table"));
    }
    let mut records = Vec::with_capacity(count);
    for i in 0..count {
        let off = 8 + i * 4;
        records.push((u16(data, off, tag)?, i16(data, off + 2, tag)?));
    }
    Ok(Parsed {
        major,
        minor,
        default_y,
        records,
    })
}

pub(super) fn subset(mapping: &Mapping, data: &[u8]) -> Result<Vec<u8>, SubsetError> {
    let raw = fetch(TAG, data)?;
    let parsed = parse(raw, TAG)?;
    let mut records: Vec<(u16, i16)> = parsed
        .records
        .iter()
        .filter_map(|&(gid, y)| {
            mapping
                .new_id(u32::from(gid))
                .map(|new_gid| (new_gid as u16, y))
        })
        .collect();
    records.sort_by_key(|r| r.0);

    let mut out = Vec::with_capacity(8 + records.len() * 4);
    out.extend_from_slice(&parsed.major.to_be_bytes());
    out.extend_from_slice(&parsed.minor.to_be_bytes());
    out.extend_from_slice(&parsed.default_y.to_be_bytes());
    out.extend_from_slice(&(records.len() as u16).to_be_bytes());
    for (gid, y) in records {
        out.extend_from_slice(&gid.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
    }
    Ok(out)
}

pub(crate) fn validate(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let parsed = parse(data, TAG)?;
    let mut prev: Option<u16> = None;
    for &(gid, _) in &parsed.records {
        if u32::from(gid) >= num_glyphs {
            return Err(fail(TAG, format!("glyph {gid} >= numGlyphs")));
        }
        if prev.is_some_and(|p| gid <= p) {
            return Err(fail(TAG, "records are not sorted by glyph index"));
        }
        prev = Some(gid);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subset::Mapping;

    fn mapping(ids: &[u32]) -> Mapping {
        Mapping {
            old_ids: ids.to_vec(),
        }
    }

    fn vorg(records: &[(u16, i16)]) -> Vec<u8> {
        let mut out = vec![0, 1, 0, 0, 0, 0];
        out.extend_from_slice(&(records.len() as u16).to_be_bytes());
        for &(gid, y) in records {
            out.extend_from_slice(&gid.to_be_bytes());
            out.extend_from_slice(&y.to_be_bytes());
        }
        out
    }

    #[test]
    fn validates_sorted_records_and_range() {
        let good = vorg(&[(0, 5), (2, -3)]);
        validate(&good, 5).expect("valid");
        let unsorted = vorg(&[(2, 0), (1, 0)]);
        let err = validate(&unsorted, 5).expect_err("unsorted");
        assert_eq!(err.message, "VORG: records are not sorted by glyph index");
        let out_of_range = vorg(&[(7, 0)]);
        let err = validate(&out_of_range, 5).expect_err("range");
        assert_eq!(err.message, "VORG: glyph 7 >= numGlyphs");
        let bad_version = [0, 2, 0, 0, 0, 0, 0, 0];
        let err = validate(&bad_version, 5).expect_err("version");
        assert_eq!(err.message, "VORG: unsupported VORG version 2.0");
    }

    #[test]
    fn filters_and_remaps_records() {
        let raw = vorg(&[(0, 10), (1, 20), (3, 30)]);
        let out = subset(&mapping(&[0, 3]), &raw).expect("subset");
        assert_eq!(out, vorg(&[(0, 10), (1, 30)]));
    }
}
