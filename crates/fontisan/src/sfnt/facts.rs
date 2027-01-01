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
            (
                "coverage",
                Json::Obj(vec![("codepoints", Json::from(self.codepoint_count()))]),
            ),
        ])
    }
}

/// The canonical per-face facts document of `font` (see
/// [`Font::face_facts_json`]).
pub fn face_facts_json(font: &Font<'_>) -> Json {
    font.face_facts_json()
}
