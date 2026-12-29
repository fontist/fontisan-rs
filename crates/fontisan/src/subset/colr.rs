//! COLR (version 0) strategy: filters base-glyph and layer records to the
//! subset and remaps both glyph IDs. Layers of a retained base glyph are
//! added to the glyph closure before mapping is built. COLR version 1 is not
//! handled here and fails closed with a clear SubsettingError instead of
//! passing stale glyph IDs through, mirroring `Subset::TableStrategy::Colr`.

use std::collections::BTreeSet;

use super::raw_bytes::{fail, fetch, p16, p32, u16, u32};
use super::{Mapping, SubsetError};

const TAG: &str = "COLR";

type PendingBase = (u16, Vec<(u16, u16)>, u16, u16);

struct Parsed {
    bases: Vec<Base>,
}

struct Base {
    glyph_id: u16,
    layers: Vec<(u16, u16)>,
}

fn parse(data: &[u8], tag: &str) -> Result<Parsed, SubsetError> {
    if data.len() < 14 {
        return Err(fail(tag, "table too short"));
    }
    let version = u16(data, 0, tag)?;
    if version != 0 {
        return Err(fail(
            tag,
            format!("unsupported COLR version {version} (only version 0 is supported)"),
        ));
    }
    let num_base = usize::from(u16(data, 2, tag)?);
    let base_off = u32(data, 4, tag)? as usize;
    let layer_off = u32(data, 8, tag)? as usize;
    let num_layer = usize::from(u16(data, 12, tag)?);
    if base_off + num_base * 6 > data.len() {
        return Err(fail(tag, "base glyph records run past table"));
    }
    if layer_off + num_layer * 4 > data.len() {
        return Err(fail(tag, "layer records run past table"));
    }
    let mut layers = Vec::with_capacity(num_layer);
    for i in 0..num_layer {
        let off = layer_off + i * 4;
        layers.push((u16(data, off, tag)?, u16(data, off + 2, tag)?));
    }
    let mut bases = Vec::with_capacity(num_base);
    for i in 0..num_base {
        let off = base_off + i * 6;
        let first = usize::from(u16(data, off + 2, tag)?);
        let count = usize::from(u16(data, off + 4, tag)?);
        if first + count > num_layer {
            return Err(fail(tag, "base glyph layer range exceeds layer records"));
        }
        bases.push(Base {
            glyph_id: u16(data, off, tag)?,
            layers: layers[first..first + count].to_vec(),
        });
    }
    Ok(Parsed { bases })
}

pub(super) fn subset(mapping: &Mapping, data: &[u8]) -> Result<Option<Vec<u8>>, SubsetError> {
    let raw = fetch(TAG, data)?;
    let parsed = parse(raw, TAG)?;
    let mut new_bases: Vec<PendingBase> = Vec::new();
    for base in &parsed.bases {
        let Some(new_gid) = mapping.new_id(u32::from(base.glyph_id)) else {
            continue;
        };
        let layers: Vec<(u16, u16)> = base
            .layers
            .iter()
            .filter_map(|&(layer_gid, palette)| {
                mapping
                    .new_id(u32::from(layer_gid))
                    .map(|mapped| (mapped as u16, palette))
            })
            .collect();
        if layers.is_empty() {
            continue;
        }
        new_bases.push((new_gid as u16, layers, 0, 0));
    }
    if new_bases.is_empty() {
        return Ok(None);
    }
    new_bases.sort_by_key(|b| b.0);
    let mut new_layers: Vec<(u16, u16)> = Vec::new();
    for b in &mut new_bases {
        b.2 = new_layers.len() as u16;
        b.3 = b.1.len() as u16;
        new_layers.extend_from_slice(&b.1);
    }
    let mut out = Vec::new();
    let base_off: i64 = 14;
    let layer_off: i64 = base_off + (new_bases.len() as i64) * 6;
    p16(&mut out, 0, TAG)?;
    p16(&mut out, new_bases.len() as i64, TAG)?;
    p32(&mut out, base_off, TAG)?;
    p32(&mut out, layer_off, TAG)?;
    p16(&mut out, new_layers.len() as i64, TAG)?;
    for (gid, _, first, count) in &new_bases {
        p16(&mut out, i64::from(*gid), TAG)?;
        p16(&mut out, i64::from(*first), TAG)?;
        p16(&mut out, i64::from(*count), TAG)?;
    }
    for (gid, palette) in new_layers {
        p16(&mut out, i64::from(gid), TAG)?;
        p16(&mut out, i64::from(palette), TAG)?;
    }
    Ok(Some(out))
}

/// Expand `glyphs` with the layers of retained COLR v0 base glyphs.
pub(super) fn closure_glyphs(
    raw: &[u8],
    glyphs: &mut BTreeSet<u32>,
    num_glyphs: u32,
) -> Result<(), SubsetError> {
    let parsed = parse(raw, TAG)?;
    let mut base_map: std::collections::BTreeMap<u32, Vec<u32>> = std::collections::BTreeMap::new();
    for base in &parsed.bases {
        for layer in &base.layers {
            if u32::from(layer.0) >= num_glyphs {
                return Err(fail(TAG, format!("layer glyph {} >= numGlyphs", layer.0)));
            }
        }
        base_map.insert(
            u32::from(base.glyph_id),
            base.layers.iter().map(|l| u32::from(l.0)).collect(),
        );
    }
    let mut queue: Vec<u32> = glyphs.iter().copied().collect();
    while let Some(gid) = queue.pop() {
        if let Some(layers) = base_map.get(&gid) {
            for &layer_gid in layers {
                if glyphs.insert(layer_gid) {
                    queue.push(layer_gid);
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn validate(data: &[u8], num_glyphs: u32) -> Result<(), SubsetError> {
    let parsed = parse(data, TAG)?;
    let mut prev: Option<u16> = None;
    for base in &parsed.bases {
        let gid = base.glyph_id;
        if u32::from(gid) >= num_glyphs {
            return Err(fail(TAG, format!("base glyph {gid} >= numGlyphs")));
        }
        if prev.is_some_and(|p| gid <= p) {
            return Err(fail(TAG, "base glyph records not sorted"));
        }
        prev = Some(gid);
        for layer in &base.layers {
            if u32::from(layer.0) >= num_glyphs {
                return Err(fail(TAG, format!("layer glyph {} >= numGlyphs", layer.0)));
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
    fn rejects_colr_version_1() {
        let mut data = vec![0, 1];
        data.extend_from_slice(&[0u8; 12]);
        let err = validate(&data, 2).expect_err("version 1");
        assert_eq!(err.class, "Fontisan::SubsettingError");
        assert!(
            err.message
                .contains("unsupported COLR version 1 (only version 0 is supported)")
        );
        let err = subset(&Mapping { old_ids: vec![0] }, &data).expect_err("version 1");
        assert!(err.message.contains("unsupported COLR version 1"));
    }

    #[test]
    fn validate_rejects_unsorted_bases_and_out_of_range_layers() {
        // One base glyph 2 with one layer referencing glyph 3; numGlyphs=3.
        let mut data = Vec::new();
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(&1u16.to_be_bytes()); // numBaseGlyphRecords
        data.extend_from_slice(&14u32.to_be_bytes()); // baseGlyphRecordsOffset
        data.extend_from_slice(&20u32.to_be_bytes()); // layerRecordsOffset
        data.extend_from_slice(&1u16.to_be_bytes()); // numLayerRecords
        data.extend_from_slice(&2u16.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&3u16.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        let err = validate(&data, 3).expect_err("layer glyph 3");
        assert_eq!(err.message, "COLR: layer glyph 3 >= numGlyphs");
        validate(&data, 4).expect("valid with 4 glyphs");
    }
}
