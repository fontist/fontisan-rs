//! Port of `Variation::Instancing::LayoutInstancer`.

use super::bytes::*;
use super::feature_variations::resolve_feature_variations;
use super::gdef::resolve_gdef;
use super::gpos::resolve_gpos_variations;
use crate::convert::Tables;

pub(crate) fn resolve_layout(tables: &mut Tables, norm: &[f64]) -> R<()> {
    let store = resolve_gdef(tables, norm)?;
    if let Some(idx) = tables.iter().position(|(t, _)| t == b"GPOS") {
        let data = tables[idx].1.clone();
        let patched = resolve_gpos_variations(&data, store.as_ref(), norm)?;
        let resolved = resolve_feature_variations(&patched, norm)?;
        tables[idx].1 = resolved;
    }
    if let Some(idx) = tables.iter().position(|(t, _)| t == b"GSUB") {
        let data = tables[idx].1.clone();
        let resolved = resolve_feature_variations(&data, norm)?;
        tables[idx].1 = resolved;
    }
    Ok(())
}
