//! Inspection document for IFT fonts: parsed `IFT `/`IFTX` patch maps, their
//! entries and structural validation issues, rendered as canonical JSON.

use super::patch_map::{IFT_TAG, IFTX_TAG, PatchMap};
use super::{IftError, IftTables, validate_font};
use crate::json::{Json, obj};
use crate::sfnt::Font;
use std::collections::BTreeSet;

fn tag_text(tag: &[u8; 4]) -> String {
    String::from_utf8_lossy(tag).into_owned()
}

fn ranges(set: &BTreeSet<u32>) -> Vec<[u32; 2]> {
    let mut out = Vec::new();
    let mut iter = set.iter().copied().peekable();
    while let Some(start) = iter.next() {
        let mut end = start;
        while let Some(&next) = iter.peek() {
            if next == end + 1 {
                end = next;
                iter.next();
            } else {
                break;
            }
        }
        out.push([start, end]);
    }
    out
}

pub(crate) fn ranges_json(set: &BTreeSet<u32>) -> Json {
    Json::Arr(
        ranges(set)
            .into_iter()
            .map(|[a, b]| Json::Arr(vec![Json::from(a), Json::from(b)]))
            .collect(),
    )
}

fn id_json(id: &super::EntryId) -> Json {
    match id {
        super::EntryId::Numeric(n) => obj! {
            "type" => "numeric",
            "value" => *n,
        },
        super::EntryId::String(bytes) => obj! {
            "type" => "string",
            "value" => String::from_utf8_lossy(bytes).into_owned(),
            "hex" => hex(bytes),
        },
    }
}

fn entry_json(entry: &super::PatchMapEntry) -> Json {
    Json::Obj(vec![
        ("format", Json::from(entry.patch_format.code())),
        ("format_name", Json::from(entry.patch_format.as_str())),
        ("ignored", Json::from(entry.ignored)),
        (
            "urls",
            Json::Arr(entry.urls.iter().map(|u| Json::from(u.as_str())).collect()),
        ),
        (
            "ids",
            Json::Arr(entry.url_ids.iter().map(id_json).collect()),
        ),
        (
            "child_entries",
            Json::Arr(entry.child_entries.iter().map(|&i| Json::from(i)).collect()),
        ),
        (
            "child_match_mode",
            Json::from(if entry.child_match_conjunctive {
                "conjunctive"
            } else {
                "disjunctive"
            }),
        ),
        (
            "codepoint_count",
            Json::from(entry.subset_definition.codepoints.len()),
        ),
        (
            "codepoint_ranges",
            ranges_json(&entry.subset_definition.codepoints),
        ),
        (
            "feature_tags",
            Json::Arr(
                entry
                    .subset_definition
                    .feature_tags
                    .iter()
                    .map(|t| Json::from(tag_text(t)))
                    .collect(),
            ),
        ),
        (
            "design_space",
            Json::Arr(
                entry
                    .subset_definition
                    .design_space
                    .iter()
                    .map(|seg| {
                        obj! {
                            "axis" => tag_text(&seg.axis_tag),
                            "start" => seg.start,
                            "end" => seg.end,
                        }
                    })
                    .collect(),
            ),
        ),
    ])
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn table_json(tag: &'static str, raw: Option<&[u8]>) -> Json {
    let Some(raw) = raw else {
        return obj! {
            "tag" => tag,
            "present" => false,
            "valid" => true,
            "error" => Json::Null,
            "entries" => Json::Arr(vec![]),
        };
    };
    let tag_bytes = if tag == "IFTX" { IFTX_TAG } else { IFT_TAG };
    match PatchMap::parse(tag_bytes, raw) {
        Ok(map) => Json::Obj(vec![
            ("tag", Json::from(tag)),
            ("present", Json::from(true)),
            ("valid", Json::from(true)),
            ("error", Json::Null),
            ("format", Json::from(map.format)),
            ("flags", Json::from(map.flags)),
            (
                "compatibility_id",
                Json::from(map.compatibility_id.to_hex()),
            ),
            (
                "default_patch_format",
                Json::from(map.default_patch_format.code()),
            ),
            (
                "default_patch_format_name",
                Json::from(map.default_patch_format.as_str()),
            ),
            ("url_template_hex", Json::from(hex(&map.url_template))),
            (
                "cff_charstrings_offset",
                Json::from(map.cff_charstrings_offset),
            ),
            (
                "cff2_charstrings_offset",
                Json::from(map.cff2_charstrings_offset),
            ),
            ("entry_count", Json::from(map.entries.len())),
            (
                "entries",
                Json::Arr(map.entries.iter().map(entry_json).collect()),
            ),
        ]),
        Err(e) => obj! {
            "tag" => tag,
            "present" => true,
            "valid" => false,
            "error" => e.message,
            "entries" => Json::Arr(vec![]),
        },
    }
}

/// The inspection JSON for a loaded face.
pub fn inspect_font(font: &Font<'_>) -> Json {
    let raw_ift = font
        .has_table("IFT ")
        .then(|| font.table_data("IFT "))
        .flatten();
    let raw_iftx = font
        .has_table("IFTX")
        .then(|| font.table_data("IFTX"))
        .flatten();
    let issues = validate_font(font);
    let incremental = raw_ift.is_some() || raw_iftx.is_some();
    let tables = vec![table_json("IFT ", raw_ift), table_json("IFTX", raw_iftx)];
    let issues_json = issues
        .iter()
        .map(|i| {
            obj! {
                "table" => i.table,
                "kind" => i.kind,
                "location" => i.strict_location(),
                "message" => i.message.clone(),
            }
        })
        .collect();
    Json::Obj(vec![
        ("incremental", Json::from(incremental)),
        ("valid", Json::from(issues.is_empty())),
        ("tables", Json::Arr(tables)),
        ("issues", Json::Arr(issues_json)),
    ])
}

/// Inspect font bytes (TTF, OTF, WOFF or WOFF2): the parsed IFT/IFTX tables
/// and validation issues as one canonical JSON document.
pub fn inspect_bytes(bytes: &[u8]) -> Result<String, IftError> {
    let font = super::full_font(bytes)?;
    Ok(inspect_font(&font).render())
}

/// Parse the two tables from font bytes without rendering a report.
pub fn tables_from_bytes(bytes: &[u8]) -> Result<IftTables, IftError> {
    IftTables::from_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_merge_contiguous_code_points() {
        let set: BTreeSet<u32> = [0x61, 0x62, 0x63, 0x65, 0x4E00, 0x4E01]
            .into_iter()
            .collect();
        assert_eq!(
            ranges(&set),
            vec![[0x61, 0x63], [0x65, 0x65], [0x4E00, 0x4E01]]
        );
    }
}
