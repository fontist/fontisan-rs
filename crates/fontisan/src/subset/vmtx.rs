//! `vmtx` strategy: emit one vertical metric per new glyph ID, in new-GID
//! order, mirroring `Subset::TableStrategy::Vmtx`.

use super::Mapping;
use super::SubsetError;
use super::raw_bytes::{fail, fetch, u16};
use crate::convert::Tables;

const TAG: &str = "vmtx";

pub(super) fn subset(
    tables: &Tables,
    mapping: &Mapping,
    data: &[u8],
    num_glyphs: u32,
) -> Result<Vec<u8>, SubsetError> {
    let vhea = super::find(tables, "vhea").filter(|d| !d.is_empty());
    let Some(vhea) = vhea else {
        return Err(fail(TAG, "vhea table is missing"));
    };
    let source = fetch(TAG, data)?;
    let num_src_glyphs = num_glyphs;
    let num_long = u32::from(u16(vhea, 34, "vhea")?);
    if num_long == 0 {
        return Err(fail("vhea", "numberOfVMetrics must be >= 1"));
    }
    if num_long > num_src_glyphs {
        return Err(fail(TAG, "numberOfVMetrics exceeds numGlyphs"));
    }
    let required = (num_long as usize) * 4 + ((num_src_glyphs - num_long) as usize * 2);
    if source.len() < required {
        return Err(fail(
            TAG,
            format!("table is {} bytes, need {required}", source.len()),
        ));
    }
    let mut out = Vec::with_capacity(mapping.size() * 4);
    for new_gid in 0..mapping.size() {
        let old_gid = mapping.old_id(new_gid as u32);
        let Some(old_gid) = old_gid.filter(|g| *g < num_src_glyphs) else {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        };
        out.extend_from_slice(&read_metric(source, old_gid, num_long));
    }
    Ok(out)
}

fn read_metric(source: &[u8], gid: u32, num_long: u32) -> [u8; 4] {
    if gid < num_long {
        let p = gid as usize * 4;
        [source[p], source[p + 1], source[p + 2], source[p + 3]]
    } else {
        let adv = (num_long as usize - 1) * 4;
        let tsb = (num_long as usize * 4) + (gid as usize - num_long as usize) * 2;
        [source[adv], source[adv + 1], source[tsb], source[tsb + 1]]
    }
}
