//! The canonical per-face facts document (`Reference.facts` per-face schema):
//! names, traits, kind/PANOSE, menu group, line and vertical metrics, feature
//! inventory, variation axes and character coverage. Font units are integers
//! rounded half away from zero; `fvar` axes carry raw 16.16 values.
//!
//! Shared by the C ABI `OP_FACE_FACTS` and the native bindings (the magnus ext
//! calls [`Font::face_facts_json`] directly instead of rebuilding JSON).

use super::font::Font;
use super::kind::FaceKind;
use super::metrics::{EmBoxSource, LineMetrics};
use super::names::FaceNames;
use crate::json::Json;

fn names_json(names: &FaceNames) -> Json {
    Json::Obj(vec![
        ("family", Json::Str(names.family.clone())),
        ("style", Json::Str(names.style.clone())),
        ("legacy_family", Json::from(names.legacy_family.clone())),
        ("legacy_style", Json::from(names.legacy_style.clone())),
        ("legacy_family_split", Json::Bool(names.legacy_family_split)),
        (
            "wws",
            names.wws.as_ref().map_or(Json::Null, |(f, s)| {
                Json::Arr(vec![Json::Str(f.clone()), Json::Str(s.clone())])
            }),
        ),
        (
            "family_aliases",
            Json::Arr(
                names
                    .family_aliases
                    .iter()
                    .cloned()
                    .map(Json::Str)
                    .collect(),
            ),
        ),
        (
            "style_aliases",
            Json::Arr(names.style_aliases.iter().cloned().map(Json::Str).collect()),
        ),
        ("full_name", Json::from(names.full_name.clone())),
        ("postscript_name", Json::from(names.postscript_name.clone())),
    ])
}

fn kind_json(kind: &FaceKind) -> Json {
    Json::Obj(vec![
        ("format", Json::Str(kind.format.as_str().into())),
        ("class", Json::Str(kind.class.as_str().into())),
        (
            "panose",
            Json::Arr(kind.panose.iter().map(|b| Json::from(*b)).collect()),
        ),
    ])
}

fn features_json(font: &Font<'_>) -> Json {
    let features = font.features();
    Json::Obj(vec![
        (
            "tags",
            Json::Arr(features.tags.iter().cloned().map(Json::Str).collect()),
        ),
        (
            "stylistic_sets",
            Json::Map(
                features
                    .stylistic_sets
                    .iter()
                    .map(|(set, name)| (set.to_string(), Json::Str(name.clone())))
                    .collect(),
            ),
        ),
    ])
}

/// Most coverage ranges emitted in the canonical document. Every real
/// Unicode coverage decomposes into fewer ranges (Noto Sans JP is 4,845, Songti
/// SC 1,546); the cap bounds the document for hostile cmaps that alternate
/// mapped and unmapped codepoints.
pub const MAX_COVERAGE_RANGES: usize = 8_192;

/// Font units in canonical documents are integers, rounded half away from zero.
fn units(v: f64) -> i64 {
    v.round() as i64
}

fn line_metrics_json(metrics: Option<&LineMetrics>) -> Json {
    metrics.map_or(Json::Null, |m| {
        Json::Obj(vec![
            ("units_per_em", Json::Int(units(m.units_per_em))),
            ("ascent", Json::Int(units(m.ascent))),
            ("descent", Json::Int(units(m.descent))),
            ("leading", Json::Int(units(m.leading))),
            ("typo_ascent", Json::Int(units(m.typo_ascent))),
            ("cap_height", Json::Int(units(m.cap_height))),
            ("x_height", Json::Int(units(m.x_height))),
        ])
    })
}

fn box_json(pair: Option<(f64, f64)>) -> Json {
    pair.map_or(Json::Null, |(top, bottom)| {
        Json::Arr(vec![Json::Int(units(top)), Json::Int(units(bottom))])
    })
}

fn vertical_json(font: &Font<'_>, em_box: (f64, f64), source: EmBoxSource) -> Json {
    Json::Obj(vec![
        ("em_box", box_json(Some(em_box))),
        ("em_box_source", Json::Str(source.as_str().into())),
        ("declared_em_box", box_json(font.declared_em_box())),
        ("ideographic_em_box", box_json(font.ideographic_em_box())),
        ("icf_box", box_json(Some(font.icf_box()))),
    ])
}

impl Font<'_> {
    /// The canonical per-face facts document: the Ruby `Reference.facts`
    /// per-face schema (names, traits, kind, group, line metrics, vertical
    /// em/ICF boxes, features, variable/axes with raw 16.16 values,
    /// named instance count and coverage). Font units are integers rounded
    /// half away from zero.
    pub fn face_facts_json(&self) -> Json {
        let names = self.face_names();
        let family = names.as_ref().map(|n| n.family.as_str()).unwrap_or("");
        let group = self.group(family);
        let traits = self.traits();
        let (em_box, source) = self.em_box();
        let fvar = self.fvar().ok().flatten();
        let axes: Vec<Json> = fvar
            .as_ref()
            .map(|f| {
                f.axes
                    .iter()
                    .map(|a| {
                        Json::Obj(vec![
                            ("tag", Json::Str(a.tag.clone())),
                            ("min_raw", Json::from(a.min_value_raw)),
                            ("default_raw", Json::from(a.default_value_raw)),
                            ("max_raw", Json::from(a.max_value_raw)),
                            ("name_id", Json::from(a.name_id)),
                        ])
                    })
                    .collect::<Vec<Json>>()
            })
            .unwrap_or_default();
        let instance_count = fvar.as_ref().map_or(0, |f| f.instances.len());
        let ranges = self.coverage_ranges();
        let mut coverage = vec![
            ("codepoints", Json::from(self.codepoint_count())),
            (
                "ranges",
                Json::Arr(
                    ranges
                        .iter()
                        .take(MAX_COVERAGE_RANGES)
                        .map(|&(start, end)| Json::Arr(vec![Json::from(start), Json::from(end)]))
                        .collect(),
                ),
            ),
        ];
        if ranges.len() > MAX_COVERAGE_RANGES {
            coverage.push(("ranges_truncated", Json::Bool(true)));
        }
        Json::Obj(vec![
            ("index", Json::from(self.face_index())),
            ("format", Json::Str(self.format().as_str().into())),
            ("names", names.as_ref().map_or(Json::Null, names_json)),
            (
                "traits",
                Json::Obj(vec![
                    ("weight", Json::from(traits.weight)),
                    ("italic", Json::Bool(traits.italic)),
                ]),
            ),
            ("kind", kind_json(&self.kind())),
            (
                "group",
                Json::Obj(vec![
                    ("group", Json::Str(group.group.as_str().into())),
                    ("native", Json::from(group.native)),
                ]),
            ),
            (
                "line_metrics",
                line_metrics_json(self.line_metrics().as_ref()),
            ),
            ("vertical", vertical_json(self, em_box, source)),
            ("features", features_json(self)),
            ("variable", Json::Bool(fvar.is_some())),
            ("axes", Json::Arr(axes)),
            ("named_instance_count", Json::from(instance_count)),
            ("coverage", Json::Obj(coverage)),
        ])
    }
}

/// The canonical per-face facts document of `font` (see
/// [`Font::face_facts_json`]).
pub fn face_facts_json(font: &Font<'_>) -> Json {
    font.face_facts_json()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj_get<'a>(j: &'a Json, key: &str) -> Option<&'a Json> {
        match j {
            Json::Obj(fields) => fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// A cmap with a single format 12 `(0,4)` subtable of one-codepoint groups.
    fn spaced_cmap(groups: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut cmap = vec![0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0, 12];
        let len = 16 + 12 * groups.len() as u32;
        cmap.extend_from_slice(&[0, 12, 0, 0]);
        cmap.extend_from_slice(&len.to_be_bytes());
        cmap.extend_from_slice(&0u32.to_be_bytes());
        cmap.extend_from_slice(&(groups.len() as u32).to_be_bytes());
        for &(start, end, gid) in groups {
            for v in [start, end, gid] {
                cmap.extend_from_slice(&v.to_be_bytes());
            }
        }
        cmap
    }

    #[test]
    fn coverage_ranges_are_bounded_and_flag_truncation() {
        let groups: Vec<(u32, u32, u32)> = (0..8_200u32)
            .map(|i| {
                let cp = 0x2000 + i * 2;
                (cp, cp, 1)
            })
            .collect();
        let base = crate::sfnt::testing::test_base();
        let bytes =
            crate::sfnt::testing::with_table(&base, *b"cmap", spaced_cmap(&groups)).unwrap();
        let font = Font::from_bytes(&bytes).unwrap();
        assert_eq!(font.codepoint_count(), 8_200);
        assert_eq!(font.coverage_ranges().len(), 8_200);
        let facts = font.face_facts_json();
        let coverage = obj_get(&facts, "coverage").unwrap();
        let Json::Int(codepoints) = obj_get(coverage, "codepoints").unwrap() else {
            panic!("codepoints is an integer");
        };
        assert_eq!(*codepoints, 8_200);
        let Json::Arr(ranges) = obj_get(coverage, "ranges").unwrap() else {
            panic!("ranges is an array");
        };
        assert_eq!(ranges.len(), MAX_COVERAGE_RANGES);
        let Json::Arr(first) = &ranges[0] else {
            panic!("range is a pair");
        };
        assert_eq!(first.as_slice(), [Json::Int(0x2000), Json::Int(0x2000)]);
        assert_eq!(
            obj_get(coverage, "ranges_truncated"),
            Some(&Json::Bool(true))
        );

        // A font under the cap omits the truncation flag.
        let facts = Font::from_bytes(&base).unwrap().face_facts_json();
        let coverage = obj_get(&facts, "coverage").unwrap();
        assert_eq!(obj_get(coverage, "ranges_truncated"), None);
    }
}
