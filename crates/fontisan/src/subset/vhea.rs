//! `vhea` strategy: patch numberOfVMetrics (offset 34) and advanceHeightMax
//! (offset 10) to match the subset's vmtx, mirroring
//! `Subset::TableStrategy::Vhea`.

use super::Mapping;
use super::raw_bytes::{fail, fetch, u16};
use crate::convert::Tables;

const TAG: &str = "vhea";

pub(super) fn subset(
    tables: &Tables,
    mapping: &Mapping,
    data: &[u8],
    num_glyphs: u32,
) -> Result<Vec<u8>, SubsetErrorVhea> {
    let source = fetch(TAG, data)?;
    if source.len() < 36 {
        return Err(fail(
            TAG,
            format!("table is {} bytes, need 36", source.len()),
        ));
    }
    let vmtx = super::find(tables, "vmtx").filter(|d| !d.is_empty());
    let Some(vmtx) = vmtx else {
        return Err(fail(TAG, "vmtx table is missing"));
    };
    let mut out = source.to_vec();
    let new_num = mapping.size() as i64;
    if new_num > 0xFFFF {
        return Err(fail(TAG, "numGlyphs exceeds uint16"));
    }
    out[34..36].copy_from_slice(&(new_num as u16).to_be_bytes());
    let max_advance = compute_max_advance(tables, mapping, num_glyphs, vmtx)?;
    out[10..12].copy_from_slice(&max_advance.to_be_bytes());
    Ok(out)
}

type SubsetErrorVhea = super::SubsetError;

fn compute_max_advance(
    tables: &Tables,
    mapping: &Mapping,
    num_glyphs: u32,
    vmtx: &[u8],
) -> Result<u16, super::SubsetError> {
    let num_long = u32::from(u16(super::find(tables, "vhea").unwrap_or(&[]), 34, "vhea")?);
    if num_long == 0 {
        return Err(fail("vhea", "numberOfVMetrics must be >= 1"));
    }
    let num_src_glyphs = num_glyphs;
    let required = (num_long as usize) * 4 + ((num_src_glyphs - num_long) as usize * 2);
    if vmtx.len() < required {
        return Err(fail(
            TAG,
            format!("vmtx table is {} bytes, need {required}", vmtx.len()),
        ));
    }
    let mut max = 0u16;
    for &gid in &mapping.old_ids {
        if gid >= num_src_glyphs {
            continue;
        }
        let advance = if gid < num_long {
            u16(vmtx, gid as usize * 4, TAG)?
        } else {
            u16(vmtx, (num_long as usize - 1) * 4, TAG)?
        };
        if advance > max {
            max = advance;
        }
    }
    Ok(max)
}
