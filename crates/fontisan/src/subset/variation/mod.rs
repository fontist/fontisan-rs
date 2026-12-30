//! Port of the Ruby `Fontisan::Variation::Subsetting` readers/writers and the
//! `subset` strategies that drive them (fontisan#534). They rebuild the
//! variation tables for a compacted glyph set and project tuple variation
//! vectors / item variation store regions onto a retained axis subset.

mod avar;
mod axis;
mod cff2;
mod cvar;
mod delta_map;
mod fvar;
mod glyph_order;
mod gvar;
mod metrics;
mod mvar;
mod stat;
mod store;
#[cfg(test)]
mod tests;
mod tuple_header;

pub(crate) use avar::AvarTable;
pub(crate) use axis::AxisSelection;
pub(crate) use cff2::Cff2Table;
pub(crate) use cvar::CvarTable;
#[allow(unused_imports)]
pub(crate) use delta_map::DeltaSetIndexMap;
pub(crate) use fvar::FvarTable;
pub(crate) use glyph_order::GlyphOrder;
pub(crate) use gvar::GvarTable;
pub(crate) use metrics::MetricsTable;
pub(crate) use mvar::MvarTable;
pub(crate) use stat::StatTable;
#[allow(unused_imports)]
pub(crate) use store::{ItemData, ItemVariationStore};
#[allow(unused_imports)]
pub(crate) use tuple_header::TupleVariationHeader;

use super::SubsetError;

/// `Fontisan::CorruptedVariationDataError`: message is the Ruby exception's.
pub(crate) fn corrupted(table: &str, details: impl AsRef<str>) -> SubsetError {
    SubsetError::new(
        "Fontisan::CorruptedVariationDataError",
        format!("Corrupted variation data in {table}: {}", details.as_ref()),
    )
}

/// `Fontisan::SubsettingError` with its bare message (the builder wraps it).
pub(crate) fn subsetting(message: impl Into<String>) -> SubsetError {
    SubsetError::new("Fontisan::SubsettingError", message)
}

/// `Fontisan::CorruptedTableError` with its bare message.
pub(crate) fn corrupted_table(message: impl Into<String>) -> SubsetError {
    SubsetError::new("Fontisan::CorruptedTableError", message)
}

/// Ruby `byteslice(start, len).to_s`: empty when out of range, clamped at the end.
pub(crate) fn slice(data: &[u8], start: usize, len: usize) -> &[u8] {
    if start >= data.len() {
        return &[];
    }
    let end = start.saturating_add(len).min(data.len());
    &data[start..end]
}

pub(crate) fn slice_from(data: &[u8], start: usize) -> &[u8] {
    if start >= data.len() {
        &[]
    } else {
        &data[start..]
    }
}

pub(crate) fn u16_at(d: &[u8], pos: usize) -> Option<u16> {
    let b = d.get(pos..pos.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

pub(crate) fn u32_at(d: &[u8], pos: usize) -> Option<u32> {
    let b = d.get(pos..pos.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

pub(crate) fn i16_vec(d: &[u8]) -> Vec<i16> {
    d.chunks_exact(2)
        .map(|b| i16::from_be_bytes([b[0], b[1]]))
        .collect()
}

pub(crate) fn u16_vec(d: &[u8]) -> Vec<u16> {
    d.chunks_exact(2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .collect()
}

pub(crate) fn u32_vec(d: &[u8]) -> Vec<u32> {
    d.chunks_exact(4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

pub(crate) fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub(crate) fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub(crate) fn push_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub(crate) fn push_i16s(out: &mut Vec<u8>, v: &[i16]) {
    for x in v {
        out.extend_from_slice(&x.to_be_bytes());
    }
}
