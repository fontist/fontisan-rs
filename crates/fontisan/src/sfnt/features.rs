//! The OpenType features a font offers (its GSUB and GPOS feature lists) and
//! the names it gives its stylistic sets (`ss01`..`ss20`), for a Typography
//! panel to show only what the selected fonts can do.
//!
//! Adapted from DesignCraft `crates/fonts/src/features.rs` (commit f141dd47).
//! Copyright (c) 2026 ArtCraft Team and the DesignCraft contributors, licensed
//! under MIT; see `NOTICE`.

use std::collections::{BTreeMap, BTreeSet};

use super::font::Font;
use super::layout::{FeatureRecord, LayoutTable};
use super::tables::Name;

/// What one font's layout tables offer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FontFeatures {
    /// The feature tags its GSUB and GPOS tables define, such as `liga` or `ss01`.
    pub tags: BTreeSet<String>,
    /// The name each stylistic set (1 to 20) gives itself, from its feature
    /// parameters (FeatureParams format 1, `uiNameID`).
    pub stylistic_sets: BTreeMap<u32, String>,
}

/// The `uiNameID` of a stylistic set FeatureParams table: version u16, then
/// uiNameID u16. `None` when the feature has no parameters or they do not fit.
fn stylistic_set_name_id(table: &LayoutTable, record: &FeatureRecord) -> Option<u16> {
    let feature = table.feature(record)?;
    if feature.feature_params_offset == 0 {
        return None;
    }
    let bytes = table.feature_bytes(record)?;
    let at = usize::from(feature.feature_params_offset);
    let params = bytes.get(at..at.checked_add(4)?)?;
    Some(u16::from_be_bytes([params[2], params[3]]))
}

fn collect(table: &LayoutTable, name: Option<&Name>, out: &mut FontFeatures) {
    let Some(list) = table.feature_list() else {
        return;
    };
    for record in &list.feature_records {
        let tag = String::from_utf8_lossy(&record.feature_tag).into_owned();
        let set = tag
            .strip_prefix("ss")
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| (1..=20).contains(n));
        if let Some(set) = set {
            if let std::collections::btree_map::Entry::Vacant(entry) = out.stylistic_sets.entry(set)
            {
                if let Some(id) = stylistic_set_name_id(table, record) {
                    let value = name.and_then(|n| n.english_or_first(id));
                    if let Some(value) = value.filter(|s| !s.is_empty()) {
                        entry.insert(value);
                    }
                }
            }
        }
        out.tags.insert(tag);
    }
}

/// The features `font` offers. A face without layout tables offers none.
pub fn font_features(font: &Font<'_>) -> FontFeatures {
    let mut out = FontFeatures::default();
    let name = font.name().ok().flatten();
    if let Ok(Some(gsub)) = font.gsub() {
        collect(&gsub, name.as_ref(), &mut out);
    }
    if let Ok(Some(gpos)) = font.gpos() {
        collect(&gpos, name.as_ref(), &mut out);
    }
    out
}

impl Font<'_> {
    /// The features the font's GSUB and GPOS tables define, with the UI names
    /// of its stylistic sets (`ss01`..`ss20`).
    pub fn features(&self) -> FontFeatures {
        font_features(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sfnt::testing::{font_with, with_names, with_table};

    /// A minimal layout table whose FeatureList holds `features`: `(tag,
    /// params name id or None)`. Lookup indices are empty; only the feature
    /// inventory reads this table.
    fn layout_table(features: &[([u8; 4], Option<u16>)]) -> Vec<u8> {
        let feature_list_off = 10u16;
        let mut list = Vec::new();
        list.extend_from_slice(&(features.len() as u16).to_be_bytes());
        let mut body = Vec::new();
        let mut records = Vec::new();
        for (i, (tag, name_id)) in features.iter().enumerate() {
            let off = 2 + 6 * features.len() + body.len();
            records.push((tag, off as u16));
            match name_id {
                Some(id) => {
                    body.extend_from_slice(&4u16.to_be_bytes()); // featureParamsOffset
                    body.extend_from_slice(&0u16.to_be_bytes()); // lookupIndexCount
                    body.extend_from_slice(&0u16.to_be_bytes()); // version
                    body.extend_from_slice(&id.to_be_bytes());
                }
                None => {
                    body.extend_from_slice(&0u16.to_be_bytes());
                    body.extend_from_slice(&0u16.to_be_bytes());
                }
            }
            let _ = i;
        }
        for (tag, off) in records {
            list.extend_from_slice(tag);
            list.extend_from_slice(&off.to_be_bytes());
        }
        list.extend_from_slice(&body);
        let mut table = vec![0u8; 10];
        table[0..2].copy_from_slice(&1u16.to_be_bytes());
        table[4..6].copy_from_slice(&0u16.to_be_bytes()); // ScriptList offset 0
        table[6..8].copy_from_slice(&feature_list_off.to_be_bytes());
        table[8..10].copy_from_slice(&0u16.to_be_bytes()); // LookupList offset 0
        table.extend_from_slice(&list);
        table
    }

    #[test]
    fn features_are_the_union_of_gsub_and_gpos_with_stylistic_set_names() {
        let base = font_with("Features", &['A']).unwrap();
        let base = with_names(
            &base,
            &[
                (3, 1, 0x409, 1, "Features"),
                (3, 1, 0x409, 2, "Regular"),
                (3, 1, 0x409, 300, "Serifed I"),
                (3, 1, 0x411, 300, "セリフ付き I"),
                (3, 1, 0x409, 301, "Simple a"),
            ],
        )
        .unwrap();
        let gsub = layout_table(&[
            (*b"ss01", Some(300)),
            (*b"ss02", Some(301)),
            (*b"liga", None),
        ]);
        let gpos = layout_table(&[(*b"kern", None), (*b"ss01", Some(300))]);
        let font = with_table(&with_table(&base, *b"GSUB", gsub).unwrap(), *b"GPOS", gpos).unwrap();
        let f = Font::from_bytes(&font).unwrap();
        let feats = f.features();
        assert_eq!(
            feats.tags.iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["kern", "liga", "ss01", "ss02"]
        );
        assert_eq!(
            feats.stylistic_sets.get(&1).map(String::as_str),
            Some("Serifed I")
        );
        assert_eq!(
            feats.stylistic_sets.get(&2).map(String::as_str),
            Some("Simple a")
        );
        assert_eq!(feats.stylistic_sets.len(), 2);
        // A feature whose UI name is missing is a tag without a set entry.
        let no_name = layout_table(&[(*b"ss03", Some(999)), (*b"ss21", Some(301))]);
        let font = with_table(&base, *b"GSUB", no_name).unwrap();
        let f = Font::from_bytes(&font).unwrap();
        let feats = f.features();
        assert!(feats.tags.contains("ss03") && feats.tags.contains("ss21"));
        assert!(feats.stylistic_sets.is_empty());
        // No layout tables: no features.
        let bare = with_table(&base, *b"GSUB", Vec::new()).unwrap();
        assert!(Font::from_bytes(&bare).unwrap().features().tags.is_empty());
    }
}
