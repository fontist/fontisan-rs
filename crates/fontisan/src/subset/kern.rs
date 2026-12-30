//! `kern` strategy: filters Format 0 kerning pairs to the subset and remaps
//! both glyph IDs. Both the Windows/OpenType version 0 layout (uint16
//! fields) and Apple version 1.0 (uint32 fields) are handled. Any other
//! subtable format fails closed with SubsettingError, mirroring
//! `Subset::TableStrategy::Kern`.

use super::raw_bytes::{fail, fetch, i16, u16, u32};
use super::{Mapping, SubsetError};

const TAG: &str = "kern";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ms,
    Apple,
}

struct Subtable {
    kind: Kind,
    header: [u16; 3],
    pairs: Vec<(u16, u16, i16)>,
}

pub(super) fn subset(mapping: &Mapping, data: &[u8]) -> Result<Option<Vec<u8>>, SubsetError> {
    let raw = fetch(TAG, data)?;
    let subtables = parse_subtables(raw, TAG)?;
    let mut rebuilt = Vec::new();
    for subtable in &subtables {
        let pairs = remap_pairs(&subtable.pairs, mapping);
        if pairs.is_empty() {
            continue;
        }
        rebuilt.push(encode_subtable(subtable, &pairs)?);
    }
    if rebuilt.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::new();
    if subtables[0].kind == Kind::Apple {
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&(rebuilt.len() as u32).to_be_bytes());
    } else {
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&(rebuilt.len() as u16).to_be_bytes());
    }
    for r in rebuilt {
        out.extend_from_slice(&r);
    }
    Ok(Some(out))
}

pub(crate) fn validate(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let subtables = parse_subtables(data, TAG)?;
    for subtable in &subtables {
        let mut prev: Option<(u16, u16)> = None;
        for &(left, right, _) in &subtable.pairs {
            if u32::from(left) >= num_glyphs {
                return Err(fail(TAG, format!("pair glyph {left} >= numGlyphs")));
            }
            if u32::from(right) >= num_glyphs {
                return Err(fail(TAG, format!("pair glyph {right} >= numGlyphs")));
            }
            if prev.is_some_and(|p| (left, right) <= p) {
                return Err(fail(TAG, "kerning pairs are not strictly sorted"));
            }
            prev = Some((left, right));
        }
    }
    Ok(())
}

fn parse_subtables(data: &[u8], tag: &str) -> Result<Vec<Subtable>, SubsetError> {
    if data.len() < 4 {
        return Err(fail(tag, "table too short"));
    }
    let first = u32(data, 0, tag)?;
    if first == 0x0001_0000 {
        parse_apple(data, tag)
    } else {
        parse_ms(data, tag)
    }
}

fn parse_ms(data: &[u8], tag: &str) -> Result<Vec<Subtable>, SubsetError> {
    if data.len() < 4 {
        return Err(fail(tag, "table too short"));
    }
    let version = u16(data, 0, tag)?;
    if version != 0 {
        return Err(fail(tag, format!("unsupported kern version {version}")));
    }
    let count = usize::from(u16(data, 2, tag)?);
    let mut pos = 4usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let sub_start = pos;
        let sub_version = u16(data, pos, tag)?;
        let length = u16(data, pos + 2, tag)?;
        let coverage = u16(data, pos + 4, tag)?;
        if sub_version != 0 {
            return Err(fail(
                tag,
                format!("unsupported kern subtable version {sub_version}"),
            ));
        }
        if length < 14 {
            return Err(fail(tag, format!("subtable length {length} too short")));
        }
        if sub_start + usize::from(length) > data.len() {
            return Err(fail(tag, "subtable runs past table"));
        }
        let format = coverage >> 8;
        if format != 0 {
            return Err(fail(
                tag,
                format!("unsupported kern subtable format {format}"),
            ));
        }
        let body_start = pos + 6;
        let body_len = usize::from(length) - 6;
        let pairs = parse_format0_pairs(data, body_start, body_len, tag)?;
        pos = sub_start + usize::from(length);
        out.push(Subtable {
            kind: Kind::Ms,
            header: [0, 0, coverage],
            pairs,
        });
    }
    Ok(out)
}

fn parse_apple(data: &[u8], tag: &str) -> Result<Vec<Subtable>, SubsetError> {
    let count = u32(data, 4, tag)? as usize;
    let mut pos = 8usize;
    let mut out = Vec::new();
    for _ in 0..count {
        let sub_start = pos;
        let length = u32(data, pos, tag)?;
        let coverage = u16(data, pos + 4, tag)?;
        let tuple_index = u16(data, pos + 6, tag)?;
        if length < 16 {
            return Err(fail(tag, format!("subtable length {length} too short")));
        }
        if sub_start + length as usize > data.len() {
            return Err(fail(tag, "subtable runs past table"));
        }
        let format = coverage & 0xFF;
        if format != 0 {
            return Err(fail(
                tag,
                format!("unsupported kern subtable format {format}"),
            ));
        }
        let body_start = pos + 8;
        let body_len = length as usize - 8;
        let pairs = parse_format0_pairs(data, body_start, body_len, tag)?;
        pos = sub_start + length as usize;
        out.push(Subtable {
            kind: Kind::Apple,
            header: [length as u16, coverage, tuple_index],
            pairs,
        });
    }
    Ok(out)
}

fn parse_format0_pairs(
    data: &[u8],
    body_start: usize,
    body_len: usize,
    tag: &str,
) -> Result<Vec<(u16, u16, i16)>, SubsetError> {
    if body_len < 8 {
        return Err(fail(tag, "format 0 body too short"));
    }
    let n_pairs = usize::from(u16(data, body_start, tag)?);
    if 8 + n_pairs * 6 > body_len {
        return Err(fail(tag, "pair array runs past subtable"));
    }
    let mut pairs = Vec::with_capacity(n_pairs);
    for i in 0..n_pairs {
        let off = body_start + 8 + i * 6;
        pairs.push((
            u16(data, off, tag)?,
            u16(data, off + 2, tag)?,
            i16(data, off + 4, tag)?,
        ));
    }
    Ok(pairs)
}

fn remap_pairs(pairs: &[(u16, u16, i16)], mapping: &Mapping) -> Vec<(u16, u16, i16)> {
    let mut out: Vec<(u16, u16, i16)> = pairs
        .iter()
        .filter_map(|&(left, right, value)| {
            let nl = mapping.new_id(u32::from(left))?;
            let nr = mapping.new_id(u32::from(right))?;
            Some((nl as u16, nr as u16, value))
        })
        .collect();
    out.sort_by_key(|&(l, r, _)| (l, r));
    out
}

fn encode_subtable(subtable: &Subtable, pairs: &[(u16, u16, i16)]) -> Result<Vec<u8>, SubsetError> {
    let n = pairs.len();
    let (search_range, entry_selector, range_shift) = if n == 0 {
        (0usize, 0usize, 0usize)
    } else {
        let es = (usize::BITS - 1 - n.leading_zeros()) as usize;
        let sr = 6usize << es;
        (sr, es, n * 6 - sr)
    };
    let mut body = Vec::new();
    body.extend_from_slice(&(n as u16).to_be_bytes());
    body.extend_from_slice(&(search_range as u16).to_be_bytes());
    body.extend_from_slice(&(entry_selector as u16).to_be_bytes());
    body.extend_from_slice(&(range_shift as u16).to_be_bytes());
    for &(left, right, value) in pairs {
        body.extend_from_slice(&left.to_be_bytes());
        body.extend_from_slice(&right.to_be_bytes());
        body.extend_from_slice(&value.to_be_bytes());
    }
    let mut out = Vec::new();
    match subtable.kind {
        Kind::Apple => {
            let length = 8 + body.len() as u32;
            out.extend_from_slice(&length.to_be_bytes());
            out.extend_from_slice(&subtable.header[1].to_be_bytes());
            out.extend_from_slice(&subtable.header[2].to_be_bytes());
        }
        Kind::Ms => {
            let length = 6 + body.len() as u16;
            out.extend_from_slice(&subtable.header[0].to_be_bytes());
            out.extend_from_slice(&length.to_be_bytes());
            out.extend_from_slice(&subtable.header[2].to_be_bytes());
        }
    }
    out.extend_from_slice(&body);
    Ok(out)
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

    fn ms_kern(pairs: &[(u16, u16, i16)], coverage: u16) -> Vec<u8> {
        let n = pairs.len();
        let es = if n == 0 {
            0
        } else {
            (usize::BITS - 1 - n.leading_zeros()) as usize
        };
        let search_range = if n == 0 { 0 } else { 6usize << es };
        let mut body = Vec::new();
        for &(left, right, value) in pairs {
            body.extend_from_slice(&left.to_be_bytes());
            body.extend_from_slice(&right.to_be_bytes());
            body.extend_from_slice(&value.to_be_bytes());
        }
        let mut sub = Vec::new();
        sub.extend_from_slice(&0u16.to_be_bytes()); // version
        sub.extend_from_slice(&((6 + 8 + body.len()) as u16).to_be_bytes());
        sub.extend_from_slice(&coverage.to_be_bytes());
        sub.extend_from_slice(&(n as u16).to_be_bytes());
        sub.extend_from_slice(&(search_range as u16).to_be_bytes());
        sub.extend_from_slice(&(es as u16).to_be_bytes());
        sub.extend_from_slice(&((n * 6 - search_range) as u16).to_be_bytes());
        sub.extend_from_slice(&body);
        let mut out = Vec::new();
        out.extend_from_slice(&0u16.to_be_bytes()); // version
        out.extend_from_slice(&1u16.to_be_bytes()); // nTables
        out.extend_from_slice(&sub);
        out
    }

    #[test]
    fn rejects_unsupported_subtable_format() {
        let data = ms_kern(&[(0, 1, 10)], 0x0200);
        let err = subset(&mapping(&[0]), &data).expect_err("format 2");
        assert_eq!(err.class, "Fontisan::SubsettingError");
        assert_eq!(err.message, "kern: unsupported kern subtable format 2");
    }

    #[test]
    fn validate_checks_pair_order_and_glyph_range() {
        let unsorted = ms_kern(&[(1, 0, 0), (0, 1, 0)], 0);
        let err = validate(&unsorted, 5).expect_err("unsorted pairs");
        assert_eq!(err.message, "kern: kerning pairs are not strictly sorted");
        let out_of_range = ms_kern(&[(0, 9, 0)], 0);
        let err = validate(&out_of_range, 5).expect_err("glyph 9 out of range");
        assert!(err.message.contains("pair glyph 9 >= numGlyphs"));
        let good = ms_kern(&[(0, 1, -20)], 0);
        validate(&good, 5).expect("valid");
    }

    #[test]
    fn drops_table_when_no_pairs_survive() {
        let data = ms_kern(&[(0, 2, 10)], 0);
        assert_eq!(subset(&mapping(&[0]), &data).unwrap(), None);
    }
}
