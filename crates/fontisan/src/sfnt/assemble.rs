//! Assembly of a plain sfnt from its tables: a sorted table directory and the
//! tables, each 4-byte aligned. Shared by the light table-directory scan and
//! the synthetic test-font builders.

/// Assemble a single sfnt file of `tables` (`(tag, data)` pairs) with the given
/// four-byte sfnt version (`0x00010000` for TrueType, `OTTO` for CFF).
/// `None` if there are too many or they are too large to address.
pub(crate) fn assemble(version: [u8; 4], mut tables: Vec<([u8; 4], Vec<u8>)>) -> Option<Vec<u8>> {
    tables.sort_by_key(|t| t.0);
    let n = u16::try_from(tables.len()).ok()?;
    let pow = 1u16 << (15 - n.max(1).leading_zeros().min(15));
    let search_range = pow.saturating_mul(16);
    let entry_selector = pow.trailing_zeros() as u16;
    let range_shift = n.saturating_mul(16).saturating_sub(search_range);
    let mut out = version.to_vec();
    for v in [n, search_range, entry_selector, range_shift] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&u32::try_from(offset).ok()?.to_be_bytes());
        out.extend_from_slice(&u32::try_from(data.len()).ok()?.to_be_bytes());
        offset = offset.checked_add(data.len().next_multiple_of(4))?;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Some(out)
}
