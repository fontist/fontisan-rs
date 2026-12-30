//! `BASE` strategy: BASE is glyph-indexed through BaseCoord format 2
//! (referenceGlyph). Every structure has fixed-size records, so the table is
//! rewritten by patching BaseCoord tables in place without moving any
//! offsets. A BaseCoord whose reference glyph was dropped is downgraded to
//! format 1 (coordinate only) so no stale glyph ID survives, mirroring
//! `Subset::TableStrategy::Base`.

use std::collections::HashSet;

use super::raw_bytes::{fail, fetch, u16};
use super::{Mapping, SubsetError};

const TAG: &str = "BASE";

pub(super) fn subset(mapping: &Mapping, data: &[u8]) -> Result<Vec<u8>, SubsetError> {
    let raw = fetch(TAG, data)?;
    let mut out = raw.to_vec();
    let mut ctx = Ctx {
        mapping: Some(mapping),
        num_glyphs: None,
        tag: TAG,
        coords: HashSet::new(),
        base_values: HashSet::new(),
        min_max: HashSet::new(),
        scripts: HashSet::new(),
    };
    walk_table(&mut out, &mut ctx)?;
    Ok(out)
}

pub(crate) fn validate(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let mut copy = data.to_vec();
    let mut ctx = Ctx {
        mapping: None,
        num_glyphs: Some(num_glyphs),
        tag: TAG,
        coords: HashSet::new(),
        base_values: HashSet::new(),
        min_max: HashSet::new(),
        scripts: HashSet::new(),
    };
    walk_table(&mut copy, &mut ctx)
}

struct Ctx<'a> {
    mapping: Option<&'a Mapping>,
    num_glyphs: Option<u32>,
    tag: &'a str,
    coords: HashSet<usize>,
    base_values: HashSet<usize>,
    min_max: HashSet<usize>,
    scripts: HashSet<usize>,
}

fn check_offset(
    data: &[u8],
    offset: usize,
    min_bytes: usize,
    tag: &str,
) -> Result<usize, SubsetError> {
    if offset.saturating_add(min_bytes) > data.len() {
        return Err(fail(tag, format!("offset {offset} outside table")));
    }
    Ok(offset)
}

fn require_bytes(data: &[u8], abs: usize, len: usize, tag: &str) -> Result<(), SubsetError> {
    if abs.saturating_add(len) > data.len() {
        return Err(fail(
            tag,
            format!("range [{abs}, {}) outside table", abs.saturating_add(len)),
        ));
    }
    Ok(())
}

fn walk_table(data: &mut [u8], ctx: &mut Ctx<'_>) -> Result<(), SubsetError> {
    let tag = ctx.tag;
    if data.len() < 8 {
        return Err(fail(tag, "table too short"));
    }
    let major = u16(data, 0, tag)?;
    let minor = u16(data, 2, tag)?;
    if !(major == 1 && (minor == 0 || minor == 1)) {
        return Err(fail(
            tag,
            format!("unsupported BASE version {major}.{minor}"),
        ));
    }
    if minor == 1 && data.len() < 12 {
        return Err(fail(tag, "v1.1 header truncated"));
    }
    let horizons = [u16(data, 4, tag)?, u16(data, 6, tag)?];
    for axis_off in horizons {
        if axis_off == 0 {
            continue;
        }
        walk_axis(data, ctx, usize::from(axis_off))?;
    }
    Ok(())
}

fn walk_axis(data: &mut [u8], ctx: &mut Ctx<'_>, axis_off: usize) -> Result<(), SubsetError> {
    let tag = ctx.tag;
    check_offset(data, axis_off, 4, tag)?;
    let tag_list_off = usize::from(u16(data, axis_off, tag)?);
    let script_list_off = usize::from(u16(data, axis_off + 2, tag)?);
    if tag_list_off > 0 {
        let abs = check_offset(data, axis_off + tag_list_off, 2, tag)?;
        let count = usize::from(u16(data, abs, tag)?);
        require_bytes(data, abs, 2 + count * 4, tag)?;
    }
    if script_list_off == 0 {
        return Ok(());
    }
    let list_abs = check_offset(data, axis_off + script_list_off, 2, tag)?;
    let count = usize::from(u16(data, list_abs, tag)?);
    require_bytes(data, list_abs, 2 + count * 6, tag)?;
    for i in 0..count {
        let rec = list_abs + 2 + i * 6;
        let script_off = usize::from(u16(data, rec + 4, tag)?);
        let script_abs = check_offset(data, list_abs + script_off, 6, tag)?;
        walk_script(data, ctx, script_abs)?;
    }
    Ok(())
}

fn walk_script(data: &mut [u8], ctx: &mut Ctx<'_>, abs: usize) -> Result<(), SubsetError> {
    if !ctx.scripts.insert(abs) {
        return Ok(());
    }
    let tag = ctx.tag;
    let base_values_off = usize::from(u16(data, abs, tag)?);
    let min_max_off = usize::from(u16(data, abs + 2, tag)?);
    require_bytes(data, abs, 6, tag)?;
    let lang_count = usize::from(u16(data, abs + 4, tag)?);
    require_bytes(data, abs, 6 + lang_count * 6, tag)?;
    if base_values_off > 0 {
        walk_base_values(data, ctx, abs + base_values_off)?;
    }
    if min_max_off > 0 {
        walk_min_max(data, ctx, abs + min_max_off)?;
    }
    for i in 0..lang_count {
        let rec = abs + 6 + i * 6;
        let off = usize::from(u16(data, rec + 4, tag)?);
        if off > 0 {
            walk_min_max(data, ctx, abs + off)?;
        }
    }
    Ok(())
}

fn walk_base_values(data: &mut [u8], ctx: &mut Ctx<'_>, abs: usize) -> Result<(), SubsetError> {
    if !ctx.base_values.insert(abs) {
        return Ok(());
    }
    let tag = ctx.tag;
    require_bytes(data, abs, 4, tag)?;
    let _default_index = u16(data, abs, tag)?;
    let count = usize::from(u16(data, abs + 2, tag)?);
    require_bytes(data, abs, 4 + count * 2, tag)?;
    for i in 0..count {
        let off = usize::from(u16(data, abs + 4 + i * 2, tag)?);
        if off > 0 {
            walk_base_coord(data, ctx, abs + off)?;
        }
    }
    Ok(())
}

fn walk_min_max(data: &mut [u8], ctx: &mut Ctx<'_>, abs: usize) -> Result<(), SubsetError> {
    if !ctx.min_max.insert(abs) {
        return Ok(());
    }
    let tag = ctx.tag;
    require_bytes(data, abs, 6, tag)?;
    let min_off = usize::from(u16(data, abs, tag)?);
    let max_off = usize::from(u16(data, abs + 2, tag)?);
    let count = usize::from(u16(data, abs + 4, tag)?);
    require_bytes(data, abs, 6 + count * 8, tag)?;
    if min_off > 0 {
        walk_base_coord(data, ctx, abs + min_off)?;
    }
    if max_off > 0 {
        walk_base_coord(data, ctx, abs + max_off)?;
    }
    for i in 0..count {
        let rec = abs + 6 + i * 8;
        let lo = usize::from(u16(data, rec + 4, tag)?);
        let hi = usize::from(u16(data, rec + 6, tag)?);
        if lo > 0 {
            walk_base_coord(data, ctx, abs + lo)?;
        }
        if hi > 0 {
            walk_base_coord(data, ctx, abs + hi)?;
        }
    }
    Ok(())
}

fn walk_base_coord(data: &mut [u8], ctx: &mut Ctx<'_>, abs: usize) -> Result<(), SubsetError> {
    if !ctx.coords.insert(abs) {
        return Ok(());
    }
    let tag = ctx.tag;
    let format = u16(data, abs, tag)?;
    match format {
        1 => {
            check_offset(data, abs, 4, tag)?;
        }
        2 => {
            check_offset(data, abs, 8, tag)?;
            let ref_gid = u16(data, abs + 4, tag)?;
            if let Some(mapping) = ctx.mapping {
                match mapping.new_id(u32::from(ref_gid)) {
                    Some(new_gid) => {
                        data[abs + 4..abs + 6].copy_from_slice(&(new_gid as u16).to_be_bytes());
                    }
                    None => {
                        data[abs..abs + 2].copy_from_slice(&1u16.to_be_bytes());
                    }
                }
            } else if let Some(num_glyphs) = ctx.num_glyphs {
                if u32::from(ref_gid) >= num_glyphs {
                    return Err(fail(tag, format!("BaseCoord glyph {ref_gid} >= numGlyphs")));
                }
            }
        }
        3 => {
            check_offset(data, abs, 6, tag)?;
            let device_off = usize::from(u16(data, abs + 4, tag)?);
            if device_off > 0 {
                let dev_abs = abs + device_off;
                check_offset(data, dev_abs, 6, tag)?;
            }
        }
        other => {
            return Err(fail(tag, format!("unsupported BaseCoord format {other}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axis_only_base() -> Vec<u8> {
        // major 1, minor 0, horizontal axis at 8, no vertical axis; the axis
        // has no tag list and no script list.
        vec![0, 1, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0]
    }

    #[test]
    fn accepts_minimal_base_and_rejects_bad_version() {
        let good = axis_only_base();
        validate(&good, 3).expect("minimal BASE validates");
        let mut bad = good.clone();
        bad[0..2].copy_from_slice(&2u16.to_be_bytes());
        let err = validate(&bad, 3).expect_err("version");
        assert_eq!(err.message, "BASE: unsupported BASE version 2.0");
        let short = [0, 1, 0, 0];
        let err = validate(&short, 3).expect_err("short");
        assert_eq!(err.message, "BASE: table too short");
    }

    #[test]
    fn base_coord_format2_reference_is_remapped_or_downgraded() {
        // Build a BASE with one script whose BaseValues has a format 2
        // BaseCoord referencing glyph 2.
        let mut table = Vec::new();
        table.extend_from_slice(&1u16.to_be_bytes()); // major
        table.extend_from_slice(&0u16.to_be_bytes()); // minor
        table.extend_from_slice(&8u16.to_be_bytes()); // horizAxis at 8
        table.extend_from_slice(&0u16.to_be_bytes()); // vertAxis
        // Axis at 8: tagList 0, scriptList 4 (absolute from axis).
        table.extend_from_slice(&0u16.to_be_bytes());
        table.extend_from_slice(&4u16.to_be_bytes());
        // ScriptList at 12: count 1, record tag 'latn' + offset 8 (from list).
        let list = table.len();
        table.extend_from_slice(&1u16.to_be_bytes());
        table.extend_from_slice(b"latn");
        table.extend_from_slice(&8u16.to_be_bytes());
        // Script at list+8: baseValues offset 6, minMax 0, langCount 0.
        let script = table.len();
        table.extend_from_slice(&6u16.to_be_bytes());
        table.extend_from_slice(&0u16.to_be_bytes());
        table.extend_from_slice(&0u16.to_be_bytes());
        // BaseValues: defaultIndex 0, count 1, offset 6 (from baseValues).
        let bv = table.len();
        table.extend_from_slice(&0u16.to_be_bytes());
        table.extend_from_slice(&1u16.to_be_bytes());
        table.extend_from_slice(&6u16.to_be_bytes());
        // BaseCoord format 2: format 2, coordinate 100, referenceGlyph 2.
        let coord_at = table.len();
        assert_eq!(coord_at, bv + 6);
        table.extend_from_slice(&2u16.to_be_bytes());
        table.extend_from_slice(&100u16.to_be_bytes());
        table.extend_from_slice(&2u16.to_be_bytes());
        table.extend_from_slice(&0u16.to_be_bytes()); // Ruby checks 8 bytes
        assert_eq!(script, list + 8);

        let mapping = Mapping {
            old_ids: vec![0, 1],
        };
        let out = subset(&mapping, &table).expect("subset");
        let coord = &out[coord_at..coord_at + 8];
        assert_eq!(
            coord[0..2],
            1u16.to_be_bytes(),
            "dropped glyph downgraded to format 1"
        );
        // When the reference glyph survives, it is remapped (old 2 -> new 1).
        let mapping = Mapping {
            old_ids: vec![0, 2],
        };
        let out = subset(&mapping, &table).expect("subset");
        let coord = &out[coord_at..coord_at + 8];
        assert_eq!(coord[0..2], 2u16.to_be_bytes());
        assert_eq!(coord[4..6], 1u16.to_be_bytes());
    }
}
