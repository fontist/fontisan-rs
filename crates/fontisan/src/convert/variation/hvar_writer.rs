//! Builds an HVAR table from advance-width deltas in the shared variation
//! region list (`Variation::Conversion::HvarTableWriter`).

use super::VARIATION_CONVERSION;
use super::float::f2dot14;
use super::region::RegionSet;
use crate::convert::ConvertError;

const HEADER_SIZE: usize = 20;

fn variation_error(message: impl Into<String>) -> ConvertError {
    ConvertError::new(VARIATION_CONVERSION, message)
}

/// Direct (unmapped) HVAR: one ItemVariationData with one item per glyph,
/// all regions stored as int16 words. `None` when no advance varies.
pub(crate) fn build(
    regions: &RegionSet,
    advance_deltas: &[Vec<i64>],
) -> Result<Option<Vec<u8>>, ConvertError> {
    if regions.size() == 0 {
        return Ok(None);
    }
    if !advance_deltas.iter().any(|row| row.iter().any(|d| *d != 0)) {
        return Ok(None);
    }
    let glyph_count = advance_deltas.len();
    if glyph_count > 0xFFFF {
        return Err(variation_error(format!(
            "HVAR item count {glyph_count} exceeds uint16"
        )));
    }
    for (glyph_id, row) in advance_deltas.iter().enumerate() {
        for (region_index, delta) in row.iter().enumerate() {
            if *delta < -32_768 || *delta > 32_767 {
                return Err(variation_error(format!(
                    "Advance delta {delta} for glyph {glyph_id} region {region_index} \
                     cannot be stored in HVAR (int16 range)"
                )));
            }
        }
    }

    let region_count = regions.size();
    let mut region_list = Vec::new();
    region_list.extend_from_slice(&(regions.axis_count() as u16).to_be_bytes());
    region_list.extend_from_slice(&(region_count as u16).to_be_bytes());
    for region in regions.regions() {
        for (start, peak, finish) in region.to_axis_triples() {
            region_list.extend_from_slice(&f2dot14(start).to_be_bytes());
            region_list.extend_from_slice(&f2dot14(peak).to_be_bytes());
            region_list.extend_from_slice(&f2dot14(finish).to_be_bytes());
        }
    }

    let mut item_data = Vec::new();
    item_data.extend_from_slice(&(glyph_count as u16).to_be_bytes());
    item_data.extend_from_slice(&(region_count as u16).to_be_bytes());
    item_data.extend_from_slice(&(region_count as u16).to_be_bytes());
    for index in 0..region_count {
        item_data.extend_from_slice(&(index as u16).to_be_bytes());
    }
    for row in advance_deltas {
        for delta in row {
            item_data.extend_from_slice(&(*delta as i16).to_be_bytes());
        }
    }

    let region_list_offset = 12usize;
    let data_offset = region_list_offset + region_list.len();
    let mut store = Vec::new();
    store.extend_from_slice(&1u16.to_be_bytes());
    store.extend_from_slice(&(region_list_offset as u32).to_be_bytes());
    store.extend_from_slice(&1u16.to_be_bytes());
    store.extend_from_slice(&(data_offset as u32).to_be_bytes());
    store.extend_from_slice(&region_list);
    store.extend_from_slice(&item_data);

    let mut out = Vec::new();
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(HEADER_SIZE as u32).to_be_bytes());
    for _ in 0..3 {
        out.extend_from_slice(&0u32.to_be_bytes());
    }
    out.extend_from_slice(&store);
    Ok(Some(out))
}
