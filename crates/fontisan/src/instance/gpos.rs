//! Port of `Variation::Instancing::GposVariationResolver`.

use super::bytes::*;
use super::hvar::ItemVariationStore;

pub(crate) fn resolve_gpos_variations(
    data: &[u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
) -> R<Vec<u8>> {
    if data.len() < 10 {
        return Ok(data.to_vec());
    }
    let mut out = data.to_vec();
    let lookup_list = usize::from(bu16(&out, 8)?);
    let count = usize::from(bu16(&out, lookup_list)?);
    for i in 0..count {
        let offset = usize::from(bu16(&out, lookup_list + 2 + i * 2)?);
        if offset != 0 {
            resolve_lookup(&mut out, store, norm, lookup_list + offset)?;
        }
    }
    Ok(out)
}

fn resolve_lookup(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    let lookup_type = bu16(out, offset)?;
    let sub_count = usize::from(bu16(out, offset + 4)?);
    for i in 0..sub_count {
        let sub_offset = usize::from(bu16(out, offset + 6 + i * 2)?);
        if sub_offset == 0 {
            continue;
        }
        let sub = offset
            .checked_add(sub_offset)
            .ok_or_else(|| table_end(offset))?;
        resolve_subtable(out, store, norm, lookup_type, sub, 0)?;
    }
    Ok(())
}

fn resolve_subtable(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    lookup_type: u16,
    offset: usize,
    depth: usize,
) -> R<()> {
    if lookup_type == 9 {
        return resolve_extension(out, store, norm, offset, depth);
    }
    match lookup_type {
        1 => resolve_single_pos(out, store, norm, offset),
        2 => resolve_pair_pos(out, store, norm, offset),
        3 => resolve_cursive_pos(out, store, norm, offset),
        4 => resolve_mark_base(out, store, norm, offset),
        5 => resolve_mark_lig(out, store, norm, offset),
        6 => resolve_mark_mark(out, store, norm, offset),
        _ => Ok(()),
    }
}

fn resolve_extension(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
    depth: usize,
) -> R<()> {
    if depth >= 4 {
        return Ok(());
    }
    if bu16(out, offset)? != 1 {
        return Ok(());
    }
    let inner_type = bu16(out, offset + 2)?;
    let inner_offset = bu32(out, offset + 4)? as usize;
    let inner = offset
        .checked_add(inner_offset)
        .ok_or_else(|| table_end(offset))?;
    resolve_subtable(out, store, norm, inner_type, inner, depth + 1)
}

fn resolve_single_pos(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    let format = bu16(out, offset)?;
    let value_format = bu16(out, offset + 4)?;
    if format == 1 {
        resolve_value_record(out, store, norm, offset + 6, value_format, offset)?;
    } else if format == 2 {
        let count = usize::from(bu16(out, offset + 6)?);
        let size = value_record_size(value_format);
        for i in 0..count {
            resolve_value_record(
                out,
                store,
                norm,
                offset + 8 + i * size,
                value_format,
                offset,
            )?;
        }
    }
    Ok(())
}

fn resolve_pair_pos(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    match bu16(out, offset)? {
        1 => resolve_pair_pos_format1(out, store, norm, offset),
        2 => resolve_pair_pos_format2(out, store, norm, offset),
        _ => Ok(()),
    }
}

fn resolve_pair_pos_format1(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    let value_format1 = bu16(out, offset + 4)?;
    let value_format2 = bu16(out, offset + 6)?;
    let count = usize::from(bu16(out, offset + 8)?);
    let size1 = value_record_size(value_format1);
    let size2 = value_record_size(value_format2);
    for i in 0..count {
        let set_offset = usize::from(bu16(out, offset + 10 + i * 2)?);
        let set_abs = offset
            .checked_add(set_offset)
            .ok_or_else(|| table_end(offset))?;
        let records = usize::from(bu16(out, set_abs)?);
        let mut pos = set_abs + 2;
        for _ in 0..records {
            resolve_value_record(out, store, norm, pos + 2, value_format1, set_abs)?;
            resolve_value_record(out, store, norm, pos + 2 + size1, value_format2, set_abs)?;
            pos += 2 + size1 + size2;
        }
    }
    Ok(())
}

fn resolve_pair_pos_format2(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    let value_format1 = bu16(out, offset + 4)?;
    let value_format2 = bu16(out, offset + 6)?;
    let class1_count = usize::from(bu16(out, offset + 12)?);
    let class2_count = usize::from(bu16(out, offset + 14)?);
    let size1 = value_record_size(value_format1);
    let size2 = value_record_size(value_format2);
    if size1 + size2 == 0 {
        return Ok(());
    }
    let mut pos = offset + 16;
    for _ in 0..class1_count.saturating_mul(class2_count) {
        resolve_value_record(out, store, norm, pos, value_format1, offset)?;
        resolve_value_record(out, store, norm, pos + size1, value_format2, offset)?;
        pos += size1 + size2;
    }
    Ok(())
}

fn resolve_cursive_pos(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    if bu16(out, offset)? != 1 {
        return Ok(());
    }
    let count = usize::from(bu16(out, offset + 4)?);
    for i in 0..count {
        let record = offset + 6 + i * 4;
        let offsets = [bu16(out, record)?, bu16(out, record + 2)?];
        for anchor_offset in offsets {
            if anchor_offset != 0 {
                let at = offset
                    .checked_add(usize::from(anchor_offset))
                    .ok_or_else(|| table_end(offset))?;
                resolve_anchor(out, store, norm, at)?;
            }
        }
    }
    Ok(())
}

fn resolve_mark_base(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    if bu16(out, offset)? != 1 {
        return Ok(());
    }
    // Ruby GposVariationResolver reads these at +6/+8/+10.
    let class_count = usize::from(bu16(out, offset + 6)?);
    let mark_at = offset + usize::from(bu16(out, offset + 8)?);
    resolve_mark_array(out, store, norm, mark_at)?;
    let base_at = offset + usize::from(bu16(out, offset + 10)?);
    resolve_base_array(out, store, norm, base_at, class_count)
}

fn resolve_mark_lig(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    if bu16(out, offset)? != 1 {
        return Ok(());
    }
    let class_count = usize::from(bu16(out, offset + 6)?);
    let mark_at = offset + usize::from(bu16(out, offset + 8)?);
    resolve_mark_array(out, store, norm, mark_at)?;
    let lig_at = offset + usize::from(bu16(out, offset + 10)?);
    resolve_ligature_array(out, store, norm, lig_at, class_count)
}

fn resolve_mark_mark(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    if bu16(out, offset)? != 1 {
        return Ok(());
    }
    let class_count = usize::from(bu16(out, offset + 6)?);
    let mark_at = offset + usize::from(bu16(out, offset + 8)?);
    resolve_mark_array(out, store, norm, mark_at)?;
    let mark2_at = offset + usize::from(bu16(out, offset + 10)?);
    resolve_mark2_array(out, store, norm, mark2_at, class_count)
}

fn resolve_mark_array(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    let count = usize::from(bu16(out, offset)?);
    for i in 0..count {
        let anchor_offset = usize::from(bu16(out, offset + 2 + i * 4 + 2)?);
        if anchor_offset != 0 {
            let at = offset
                .checked_add(anchor_offset)
                .ok_or_else(|| table_end(offset))?;
            resolve_anchor(out, store, norm, at)?;
        }
    }
    Ok(())
}

fn resolve_base_array(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
    class_count: usize,
) -> R<()> {
    let count = usize::from(bu16(out, offset)?);
    for i in 0..count {
        for k in 0..class_count {
            let anchor_offset = usize::from(bu16(out, offset + 2 + ((i * class_count) + k) * 2)?);
            if anchor_offset != 0 {
                let at = offset
                    .checked_add(anchor_offset)
                    .ok_or_else(|| table_end(offset))?;
                resolve_anchor(out, store, norm, at)?;
            }
        }
    }
    Ok(())
}

fn resolve_ligature_array(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
    class_count: usize,
) -> R<()> {
    let count = usize::from(bu16(out, offset)?);
    for i in 0..count {
        let attach_offset = usize::from(bu16(out, offset + 2 + i * 2)?);
        let attach_abs = offset
            .checked_add(attach_offset)
            .ok_or_else(|| table_end(offset))?;
        let components = usize::from(bu16(out, attach_abs)?);
        for c in 0..components {
            for k in 0..class_count {
                let anchor_offset =
                    usize::from(bu16(out, attach_abs + 2 + ((c * class_count) + k) * 2)?);
                if anchor_offset != 0 {
                    let at = attach_abs
                        .checked_add(anchor_offset)
                        .ok_or_else(|| table_end(attach_abs))?;
                    resolve_anchor(out, store, norm, at)?;
                }
            }
        }
    }
    Ok(())
}

fn resolve_mark2_array(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
    class_count: usize,
) -> R<()> {
    let count = usize::from(bu16(out, offset)?);
    for i in 0..count {
        for k in 0..class_count {
            let anchor_offset = usize::from(bu16(out, offset + 2 + ((i * class_count) + k) * 2)?);
            if anchor_offset != 0 {
                let at = offset
                    .checked_add(anchor_offset)
                    .ok_or_else(|| table_end(offset))?;
                resolve_anchor(out, store, norm, at)?;
            }
        }
    }
    Ok(())
}

fn resolve_anchor(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset: usize,
) -> R<()> {
    if bu16(out, offset)? != 3 {
        return Ok(());
    }
    let x_device = bu16(out, offset + 6)?;
    let y_device = bu16(out, offset + 8)?;
    for (device_offset, coord_pos, device_pos) in [(x_device, 2usize, 6usize), (y_device, 4, 8)] {
        if device_offset == 0 {
            continue;
        }
        let device_abs = offset
            .checked_add(usize::from(device_offset))
            .ok_or_else(|| table_end(offset))?;
        if !variation_index_at(out, device_abs) {
            continue;
        }
        let delta = variation_delta(out, store, norm, device_abs)?;
        add_delta(out, Some(offset + coord_pos), delta)?;
        set_u16(out, offset + device_pos, 0)?;
    }
    Ok(())
}

fn resolve_value_record(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    position: usize,
    format: u16,
    device_base: usize,
) -> R<()> {
    let mut cursor = position;
    let mut value_positions: [Option<usize>; 4] = [None; 4];
    for bit in 0..8 {
        if format & (1 << bit) == 0 {
            continue;
        }
        if bit < 4 {
            value_positions[bit] = Some(cursor);
        } else {
            resolve_value_device(
                out,
                store,
                norm,
                cursor,
                device_base,
                value_positions[bit - 4],
            )?;
        }
        cursor += 2;
    }
    Ok(())
}

fn resolve_value_device(
    out: &mut [u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    offset_pos: usize,
    device_base: usize,
    value_pos: Option<usize>,
) -> R<()> {
    let device_offset = bu16(out, offset_pos)?;
    if device_offset == 0 {
        return Ok(());
    }
    let device_abs = device_base
        .checked_add(usize::from(device_offset))
        .ok_or_else(|| table_end(device_base))?;
    if !variation_index_at(out, device_abs) {
        return Ok(());
    }
    if let Some(vp) = value_pos {
        let delta = variation_delta(out, store, norm, device_abs)?;
        add_delta(out, Some(vp), delta)?;
    }
    set_u16(out, offset_pos, 0)
}

fn add_delta(out: &mut [u8], position: Option<usize>, delta: i64) -> R<()> {
    let Some(position) = position else {
        return Ok(());
    };
    if delta == 0 {
        return Ok(());
    }
    let current = i64::from(bi16(out, position)?);
    set_i16(out, position, clamp_i16(current + delta) as i16)
}

fn variation_index_at(out: &[u8], abs: usize) -> bool {
    let Some(at) = abs.checked_add(6) else {
        return false;
    };
    if at > out.len() {
        return false;
    }
    bu16(out, abs + 4).is_ok_and(|v| v == 0x8000)
}

fn variation_delta(
    out: &[u8],
    store: Option<&ItemVariationStore>,
    norm: &[f64],
    device_abs: usize,
) -> R<i64> {
    let Some(store) = store else {
        return Ok(0);
    };
    let outer = usize::from(bu16(out, device_abs)?);
    let inner = usize::from(bu16(out, device_abs + 2)?);
    Ok(ot_round(store.delta(outer, inner, norm)?))
}

fn value_record_size(format: u16) -> usize {
    (format & 0x00FF).count_ones() as usize * 2
}

fn set_u16(out: &mut [u8], pos: usize, value: u16) -> R<()> {
    let slot = pos
        .checked_add(2)
        .and_then(|e| out.get_mut(pos..e))
        .ok_or_else(|| table_end(pos))?;
    slot.copy_from_slice(&value.to_be_bytes());
    Ok(())
}

fn set_i16(out: &mut [u8], pos: usize, value: i16) -> R<()> {
    let slot = pos
        .checked_add(2)
        .and_then(|e| out.get_mut(pos..e))
        .ok_or_else(|| table_end(pos))?;
    slot.copy_from_slice(&value.to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16b(v: u16) -> [u8; 2] {
        v.to_be_bytes()
    }

    fn i16b(v: i16) -> [u8; 2] {
        v.to_be_bytes()
    }

    /// The shared fixture store from the Ruby layout_instancer_spec: one
    /// axis, one region peaking at 1.0, three deltas [25, -25, 15].
    fn store_bytes(deltas: &[i16]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(u16b(1)); // format
        bytes.extend(12u32.to_be_bytes()); // regionListOffset
        bytes.extend(u16b(1)); // dataCount
        bytes.extend(22u32.to_be_bytes()); // data offset: 12 + 10
        bytes.extend(u16b(1)); // axisCount
        bytes.extend(u16b(1)); // regionCount
        bytes.extend(i16b(0));
        bytes.extend(i16b(16_384));
        bytes.extend(i16b(16_384));
        bytes.extend(u16b(deltas.len() as u16)); // itemCount
        bytes.extend(u16b(1)); // wordCount
        bytes.extend(u16b(1)); // regionIndexCount
        bytes.extend(u16b(0)); // region index 0
        for d in deltas {
            bytes.extend(i16b(*d));
        }
        bytes
    }

    fn store() -> ItemVariationStore {
        let bytes = store_bytes(&[25, -25, 15]);
        ItemVariationStore::read(&bytes, 0).unwrap()
    }

    fn wrap_gpos(lookup_type: u16, subtable: &[u8]) -> Vec<u8> {
        let mut lookup = Vec::new();
        lookup.extend(u16b(lookup_type));
        lookup.extend(u16b(0));
        lookup.extend(u16b(1));
        lookup.extend(u16b(8));
        lookup.extend(subtable);
        let mut lookup_list = Vec::new();
        lookup_list.extend(u16b(1));
        lookup_list.extend(u16b(4));
        lookup_list.extend(lookup);
        let mut gpos = Vec::new();
        for v in [1u16, 0, 0, 0, 10] {
            gpos.extend(u16b(v));
        }
        gpos.extend(lookup_list);
        gpos
    }

    #[test]
    fn resolves_single_pos_variation_index_value_record() {
        let mut subtable = Vec::new();
        for v in [1u16, 0, 0x0044] {
            subtable.extend(u16b(v));
        }
        subtable.extend(i16b(100));
        subtable.extend(u16b(10));
        for v in [0u16, 0, 0x8000] {
            subtable.extend(u16b(v));
        }
        let data = wrap_gpos(1, &subtable);
        let out = resolve_gpos_variations(&data, Some(&store()), &[1.0]).unwrap();

        assert_eq!(i16::from_be_bytes([out[28], out[29]]), 125);
        assert_eq!(u16::from_be_bytes([out[30], out[31]]), 0);
    }

    #[test]
    fn resolves_pair_pos_format_1_value_record_relative_to_pair_set() {
        let mut pair_set = Vec::new();
        pair_set.extend(u16b(1));
        pair_set.extend(u16b(5));
        pair_set.extend(i16b(40));
        pair_set.extend(u16b(8));
        for v in [0u16, 1, 0x8000] {
            pair_set.extend(u16b(v));
        }
        let mut subtable = Vec::new();
        for v in [1u16, 0, 0x0044, 0, 1, 12] {
            subtable.extend(u16b(v));
        }
        subtable.extend(pair_set);
        let data = wrap_gpos(2, &subtable);
        let out = resolve_gpos_variations(&data, Some(&store()), &[1.0]).unwrap();

        let pair_set_abs = 14 + 8 + 12;
        assert_eq!(
            i16::from_be_bytes([out[pair_set_abs + 4], out[pair_set_abs + 5]]),
            15
        );
        assert_eq!(
            u16::from_be_bytes([out[pair_set_abs + 6], out[pair_set_abs + 7]]),
            0
        );
    }

    #[test]
    fn resolves_cursive_pos_anchor_format_3_device() {
        let mut anchor = Vec::new();
        for v in [3u16, 10, 20, 0, 10] {
            anchor.extend(u16b(v));
        }
        for v in [0u16, 2, 0x8000] {
            anchor.extend(u16b(v));
        }
        let mut subtable = Vec::new();
        for v in [1u16, 0, 1, 10, 0] {
            subtable.extend(u16b(v));
        }
        subtable.extend(anchor);
        let data = wrap_gpos(3, &subtable);
        let out = resolve_gpos_variations(&data, Some(&store()), &[1.0]).unwrap();

        let anchor_abs = 14 + 8 + 10;
        assert_eq!(
            i16::from_be_bytes([out[anchor_abs + 4], out[anchor_abs + 5]]),
            35
        );
        assert_eq!(
            u16::from_be_bytes([out[anchor_abs + 8], out[anchor_abs + 9]]),
            0
        );
    }

    #[test]
    fn resolves_single_pos_through_extension_lookup() {
        let mut inner = Vec::new();
        for v in [1u16, 0, 0x0044] {
            inner.extend(u16b(v));
        }
        inner.extend(i16b(100));
        inner.extend(u16b(10));
        for v in [0u16, 0, 0x8000] {
            inner.extend(u16b(v));
        }
        let mut subtable = Vec::new();
        subtable.extend(u16b(1)); // ExtensionPos format 1
        subtable.extend(u16b(1)); // extensionLookupType = SinglePos
        subtable.extend(8u32.to_be_bytes()); // extensionOffset
        subtable.extend(&inner);
        let data = wrap_gpos(9, &subtable);
        let out = resolve_gpos_variations(&data, Some(&store()), &[1.0]).unwrap();

        // 14 lookup start + 8 header = 22 subtable start; extension header 8
        // then inner SinglePos header 6 -> value record at 36.
        assert_eq!(i16::from_be_bytes([out[36], out[37]]), 125);
        assert_eq!(u16::from_be_bytes([out[38], out[39]]), 0);
    }
}
