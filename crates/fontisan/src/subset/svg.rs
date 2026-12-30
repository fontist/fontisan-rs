//! SVG ("SVG ") strategy: filters glyph ranges to the subset and remaps them
//! to the new glyph IDs, splitting a source range into contiguous runs when
//! only some of its glyphs are retained. SVG document payloads are carried
//! verbatim (compressed or plain), mirroring `Subset::TableStrategy::Svg`.

use std::collections::HashMap;

use super::raw_bytes::{fail, fetch, p16, p32, u16, u32};
use super::{Mapping, SubsetError};

const TAG: &str = "SVG ";

struct Record {
    start_glyph: u16,
    end_glyph: u16,
    doc_offset: u32,
    doc_length: u32,
    doc_bytes: Vec<u8>,
}

struct Parsed {
    records: Vec<Record>,
}

fn parse(data: &[u8], tag: &str) -> Result<Parsed, SubsetError> {
    if data.len() < 10 {
        return Err(fail(tag, "table too short"));
    }
    let version = u16(data, 0, tag)?;
    if version != 0 {
        return Err(fail(tag, format!("unsupported SVG version {version}")));
    }
    let list_off = u32(data, 2, tag)? as usize;
    if list_off + 2 > data.len() {
        return Err(fail(tag, "document list offset outside table"));
    }
    let count = usize::from(u16(data, list_off, tag)?);
    let entries_start = list_off + 2;
    let entries_end = entries_start + count * 12;
    if entries_end > data.len() {
        return Err(fail(tag, "document index runs past table"));
    }
    let mut records = Vec::with_capacity(count);
    for i in 0..count {
        let off = entries_start + i * 12;
        let start_glyph = u16(data, off, tag)?;
        let end_glyph = u16(data, off + 2, tag)?;
        let doc_rel = u32(data, off + 4, tag)?;
        let doc_len = u32(data, off + 8, tag)?;
        if start_glyph > end_glyph {
            return Err(fail(tag, "range start exceeds end"));
        }
        if (doc_rel as usize) < 2 + count * 12 {
            return Err(fail(tag, "document offset overlaps document index"));
        }
        let abs = list_off + doc_rel as usize;
        if abs.saturating_add(doc_len as usize) > data.len() {
            return Err(fail(tag, "SVG document runs past table"));
        }
        records.push(Record {
            start_glyph,
            end_glyph,
            doc_offset: doc_rel,
            doc_length: doc_len,
            doc_bytes: data[abs..abs + doc_len as usize].to_vec(),
        });
    }
    Ok(Parsed { records })
}

struct OutRecord {
    start: u16,
    end: u16,
    doc: (u32, u32),
}

pub(super) fn subset(mapping: &Mapping, data: &[u8]) -> Result<Option<Vec<u8>>, SubsetError> {
    let raw = fetch(TAG, data)?;
    let parsed = parse(raw, TAG)?;
    let mut docs: HashMap<(u32, u32), Vec<u8>> = HashMap::new();
    let mut order: Vec<(u32, u32)> = Vec::new();
    let mut records: Vec<OutRecord> = Vec::new();
    for record in &parsed.records {
        let key = (record.doc_offset, record.doc_length);
        if let std::collections::hash_map::Entry::Vacant(slot) = docs.entry(key) {
            slot.insert(record.doc_bytes.clone());
            order.push(key);
        }
        let mut new_gids: Vec<u16> = Vec::new();
        for old_gid in record.start_glyph..=record.end_glyph {
            if let Some(new_gid) = mapping.new_id(u32::from(old_gid)) {
                new_gids.push(new_gid as u16);
            }
            if old_gid == u16::MAX {
                break;
            }
        }
        if new_gids.is_empty() {
            continue;
        }
        new_gids.sort_unstable();
        let mut run_start = new_gids[0];
        let mut run_end = new_gids[0];
        for &gid in &new_gids[1..] {
            if run_end.checked_add(1) == Some(gid) {
                run_end = gid;
            } else {
                records.push(OutRecord {
                    start: run_start,
                    end: run_end,
                    doc: key,
                });
                run_start = gid;
                run_end = gid;
            }
        }
        records.push(OutRecord {
            start: run_start,
            end: run_end,
            doc: key,
        });
    }
    if records.is_empty() {
        return Ok(None);
    }
    records.sort_by_key(|r| r.start);
    for pair in records.windows(2) {
        if pair[1].start <= pair[0].end {
            return Err(fail(TAG, "overlapping SVG glyph ranges after remapping"));
        }
    }
    let list_offset: i64 = 10;
    let header_size = 2 + records.len() * 12;
    let mut doc_offsets: HashMap<(u32, u32), usize> = HashMap::new();
    let mut pos = header_size;
    for key in &order {
        doc_offsets.insert(*key, pos);
        pos += docs[key].len();
    }
    let mut out = Vec::new();
    p16(&mut out, 0, TAG)?;
    p32(&mut out, list_offset, TAG)?;
    p32(&mut out, 0, TAG)?;
    p16(&mut out, records.len() as i64, TAG)?;
    for record in &records {
        p16(&mut out, i64::from(record.start), TAG)?;
        p16(&mut out, i64::from(record.end), TAG)?;
        p32(&mut out, doc_offsets[&record.doc] as i64, TAG)?;
        p32(&mut out, docs[&record.doc].len() as i64, TAG)?;
    }
    for key in &order {
        out.extend_from_slice(&docs[key]);
    }
    Ok(Some(out))
}

pub(crate) fn validate(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let parsed = parse(data, TAG)?;
    let mut prev: Option<u16> = None;
    for record in &parsed.records {
        if record.start_glyph > record.end_glyph {
            return Err(fail(TAG, "SVG range start exceeds end"));
        }
        if u32::from(record.end_glyph) >= num_glyphs {
            return Err(fail(
                TAG,
                format!("SVG glyph {} >= numGlyphs", record.end_glyph),
            ));
        }
        if prev.is_some_and(|p| record.start_glyph <= p) {
            return Err(fail(TAG, "SVG glyph ranges overlap or are unsorted"));
        }
        prev = Some(record.end_glyph);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subset::Mapping;

    fn svg(records: &[(u16, u16)], docs: &[&[u8]]) -> Vec<u8> {
        let list_off = 10usize;
        let header_size = 2 + records.len() * 12;
        let mut out = Vec::new();
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&(list_off as u32).to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(records.len() as u16).to_be_bytes());
        let mut doc_rel = header_size;
        for (i, &(start, end)) in records.iter().enumerate() {
            out.extend_from_slice(&start.to_be_bytes());
            out.extend_from_slice(&end.to_be_bytes());
            out.extend_from_slice(&(doc_rel as u32).to_be_bytes());
            out.extend_from_slice(&(docs[i].len() as u32).to_be_bytes());
            doc_rel += docs[i].len();
        }
        for doc in docs {
            out.extend_from_slice(doc);
        }
        out
    }

    #[test]
    fn remaps_ranges_on_remapped_glyphs() {
        let source = svg(&[(0, 3)], &[b"x"]);
        let mapping = Mapping {
            old_ids: vec![0, 1, 3],
        };
        let out = subset(&mapping, &source).expect("subset").expect("records");
        assert_eq!(be16(&out, 10), 1);
        assert_eq!((be16(&out, 12), be16(&out, 14)), (0, 2));
        assert_eq!(&out[out.len() - 1..], b"x");
        validate(&out, 3).expect("valid output");
    }

    #[test]
    fn validate_rejects_overlap_and_out_of_range() {
        let overlapping = svg(&[(0, 2), (1, 3)], &[b"a", b"b"]);
        let err = validate(&overlapping, 5).expect_err("overlap");
        assert_eq!(
            err.message,
            "SVG : SVG glyph ranges overlap or are unsorted"
        );
        let out_of_range = svg(&[(0, 5)], &[b"a"]);
        let err = validate(&out_of_range, 4).expect_err("range");
        assert_eq!(err.message, "SVG : SVG glyph 5 >= numGlyphs");
        let err = validate(&[0u8; 4], 4).expect_err("short");
        assert_eq!(err.message, "SVG : table too short");
    }

    fn be16(d: &[u8], off: usize) -> u16 {
        u16::from_be_bytes([d[off], d[off + 1]])
    }
}
