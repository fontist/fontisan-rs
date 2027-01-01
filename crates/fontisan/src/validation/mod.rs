//! Unified validation: profiles, requirements and checks. See
//! `docs/validation.md` (canonical) — the Ruby mirror lives in fontisan's
//! `lib/fontisan/validation/` over byte-equal profile YAML.
//!
//! * A **profile** is YAML data: `name`, `description`, `import`,
//!   `loading_mode`, `severity_threshold`, `requirements`.
//! * A **requirement** is a generic model evaluator (`table.field` paths on the
//!   typed model), a semantic evaluator over one table model, or a spot check
//!   (`type: check`, a registered check code).
//! * [`validate`] resolves a profile and evaluates its requirements in order,
//!   returning the same [`Issue`] list the audit runner produces.
pub mod evaluate;
pub mod model;
pub mod profile;

pub use profile::{Profile, RelOp, Requirement, RequirementKind};

use crate::audit::Issue;
use crate::sfnt::Font;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// Every profile source, embedded at compile time: `(file name, YAML text)`.
/// Byte-identical to `lib/fontisan/validation/profiles/*.yml` in fontisan.
pub const SOURCES: &[(&str, &str)] = &[
    ("basic.yml", include_str!("profiles/basic.yml")),
    ("font_book.yml", include_str!("profiles/font_book.yml")),
    ("opentype.yml", include_str!("profiles/opentype.yml")),
    ("web_font.yml", include_str!("profiles/web_font.yml")),
    (
        "audit_default.yml",
        include_str!("profiles/audit_default.yml"),
    ),
    ("fontspector.yml", include_str!("profiles/fontspector.yml")),
    ("structural.yml", include_str!("profiles/structural.yml")),
    ("ots.yml", include_str!("profiles/ots.yml")),
    ("layout.yml", include_str!("profiles/layout.yml")),
    ("variable.yml", include_str!("profiles/variable.yml")),
    ("hinting.yml", include_str!("profiles/hinting.yml")),
    (
        "hint_bytecode.yml",
        include_str!("profiles/hint_bytecode.yml"),
    ),
    ("spec.yml", include_str!("profiles/spec.yml")),
    ("per_table.yml", include_str!("profiles/per_table.yml")),
    (
        "indexability.yml",
        include_str!("profiles/indexability.yml"),
    ),
    ("usability.yml", include_str!("profiles/usability.yml")),
    ("production.yml", include_str!("profiles/production.yml")),
    (
        "spec_compliance.yml",
        include_str!("profiles/spec_compliance.yml"),
    ),
    ("web.yml", include_str!("profiles/web.yml")),
    ("default.yml", include_str!("profiles/default.yml")),
    ("strict.yml", include_str!("profiles/strict.yml")),
];

/// Why a profile could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    /// No profile is registered under this name.
    UnknownProfile(String),
    /// An embedded profile is malformed (a build bug) or imports break.
    Profile(String),
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownProfile(name) => write!(f, "Unknown profile: {name}"),
            Self::Profile(msg) => write!(f, "invalid validation profile: {msg}"),
        }
    }
}

impl std::error::Error for ValidationError {}

static PROFILES: LazyLock<Result<BTreeMap<String, Profile>, String>> = LazyLock::new(|| {
    let mut map = BTreeMap::new();
    for (file, src) in SOURCES {
        let p = profile::parse(src, file)?;
        map.insert(p.name.clone(), p);
    }
    Ok(map)
});

fn registry() -> Result<&'static BTreeMap<String, Profile>, ValidationError> {
    PROFILES
        .as_ref()
        .map_err(|e| ValidationError::Profile(e.clone()))
}

/// The names of every registered profile.
pub fn profile_names() -> Result<Vec<&'static str>, ValidationError> {
    Ok(registry()?.keys().map(String::as_str).collect())
}

/// A profile by name with its `import`s composed: imported requirements come
/// first (depth-first), and the first requirement wins by `id`.
pub fn profile(name: &str) -> Result<Profile, ValidationError> {
    let map = registry()?;
    let source = map
        .get(name)
        .ok_or_else(|| ValidationError::UnknownProfile(name.to_string()))?;
    let mut out = source.clone();
    out.requirements = resolve_requirements(name, map, &mut Vec::new())?;
    Ok(out)
}

fn resolve_requirements(
    name: &str,
    map: &BTreeMap<String, Profile>,
    stack: &mut Vec<String>,
) -> Result<Vec<Requirement>, ValidationError> {
    let p = map
        .get(name)
        .ok_or_else(|| ValidationError::UnknownProfile(name.to_string()))?;
    if stack.iter().any(|s| s == name) {
        return Err(ValidationError::Profile(format!(
            "profile import cycle: {} -> {name}",
            stack.join(" -> ")
        )));
    }
    stack.push(name.to_string());
    let mut out: Vec<Requirement> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for imp in &p.import {
        if !map.contains_key(imp) {
            return Err(ValidationError::Profile(format!(
                "profile `{name}` imports unknown profile `{imp}`"
            )));
        }
        for r in resolve_requirements(imp, map, stack)? {
            if seen.insert(r.id.clone()) {
                out.push(r);
            }
        }
    }
    stack.pop();
    for r in &p.requirements {
        if seen.insert(r.id.clone()) {
            out.push(r.clone());
        }
    }
    Ok(out)
}

/// Run `name`'s resolved requirements against `font`, in order. A requirement
/// that errors becomes the fatal issue `Check <id> failed to execute: <class>:
/// <message>` (the audit runner's wrap).
pub fn validate(font: &Font<'_>, name: &str) -> Result<Vec<Issue>, ValidationError> {
    let p = profile(name)?;
    let mut issues = Vec::new();
    for req in &p.requirements {
        match evaluate::evaluate(font, req) {
            Ok(v) => issues.extend(v),
            Err(e) => issues.push(e.into_issue(&req.id)),
        }
    }
    Ok(issues)
}

/// Whether `name` is a registered profile.
pub fn is_profile(name: &str) -> bool {
    registry().is_ok_and(|m| m.contains_key(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_parses_and_imports_resolve() {
        let names = profile_names().unwrap();
        assert_eq!(names.len(), 21);
        assert!(names.contains(&"default"));
        assert!(names.contains(&"fontspector"));
        for name in names {
            let p = profile(name).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(p.name, name);
            assert!(!p.requirements.is_empty(), "{name} has no requirements");
            let mut seen = BTreeSet::new();
            for r in &p.requirements {
                assert!(seen.insert(r.id.clone()), "{name}: duplicate id {}", r.id);
            }
        }
    }

    #[test]
    fn model_paths_named_by_requirements_are_known() {
        for name in profile_names().unwrap() {
            for r in profile(name).unwrap().requirements {
                let check = |table: &str, field: &str| {
                    assert!(
                        model::is_known_field(table, field),
                        "{name}: {} names unknown model field {table}.{field}",
                        r.id
                    );
                };
                match &r.kind {
                    RequirementKind::FieldOneOf { table, field, .. }
                    | RequirementKind::FieldRange { table, field, .. }
                    | RequirementKind::FieldNonempty { table, field } => check(table, field),
                    RequirementKind::FieldRelation { left, right, .. } => {
                        for p in [left, right] {
                            let (t, f) = p.split_once('.').unwrap();
                            check(t, f);
                        }
                    }
                    RequirementKind::FieldAnyNonzero { table, fields }
                    | RequirementKind::FieldAllNonzero { table, fields } => {
                        for f in fields {
                            check(table, f);
                        }
                    }
                    RequirementKind::Check { check } => {
                        assert!(
                            crate::audit::check_by_code(check).is_some(),
                            "{name}: {} names unknown check `{check}`",
                            r.id
                        );
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn imports_compose_depth_first_and_first_id_wins() {
        let d = profile("default").unwrap();
        let basic = profile("basic").unwrap();
        let audit = profile("audit_default").unwrap();
        assert_eq!(
            d.requirements.len(),
            basic.requirements.len() + audit.requirements.len()
        );
        for (i, r) in basic.requirements.iter().enumerate() {
            assert_eq!(d.requirements[i].id, r.id);
        }
        assert!(d.requirements.iter().any(|r| r.id == "table_directory"));
        // basic is metadata-mode; its requirements only name metadata tables.
        let w = profile("web").unwrap();
        assert!(w.requirements.iter().any(|r| r.id == "ots_compatibility"));
        assert!(w.requirements.iter().any(|r| r.id == "character_coverage"));
    }

    #[test]
    fn unknown_profile_is_an_error() {
        assert_eq!(
            validate(&Font::from_bytes(&minimal_sfnt()).unwrap(), "nope").unwrap_err(),
            ValidationError::UnknownProfile("nope".into())
        );
    }

    #[test]
    fn fontspector_profile_is_the_229_checks() {
        let p = profile("fontspector").unwrap();
        assert_eq!(p.requirements.len(), 229);
        assert!(
            p.requirements
                .iter()
                .all(|r| matches!(r.kind, RequirementKind::Check { .. }))
        );
        assert_eq!(
            p.requirements
                .iter()
                .filter(|r| r.id == "name/repeating_characters")
                .count(),
            1
        );
    }

    #[test]
    fn audit_default_profile_is_the_21_checks() {
        let p = profile("audit_default").unwrap();
        assert_eq!(p.requirements.len(), 21);
    }

    /// A minimal sfnt: four empty metadata tables (all-zero 0-length bodies do
    /// not parse, so give each a plausible header). Only used for the
    /// unknown-profile check, which never reads a table.
    fn minimal_sfnt() -> Vec<u8> {
        let mut out = vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        out[4..6].copy_from_slice(&0u16.to_be_bytes());
        out
    }

    fn sfnt(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![0, 1, 0, 0];
        out.extend((tables.len() as u16).to_be_bytes());
        out.extend([0u8; 6]);
        let mut off = 12 + 16 * tables.len();
        for (tag, d) in tables {
            out.extend(*tag);
            out.extend(0u32.to_be_bytes());
            out.extend((off as u32).to_be_bytes());
            out.extend((d.len() as u32).to_be_bytes());
            off += d.len();
        }
        for (_, d) in tables {
            out.extend(d);
        }
        out
    }

    fn head(magic: u32, upm: u16, x_min: i16, x_max: i16) -> Vec<u8> {
        let mut d = Vec::new();
        d.extend(0x0001_0000i32.to_be_bytes());
        d.extend(0i32.to_be_bytes());
        d.extend(0u32.to_be_bytes());
        d.extend(magic.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend(upm.to_be_bytes());
        d.extend(0i64.to_be_bytes());
        d.extend(0i64.to_be_bytes());
        d.extend(x_min.to_be_bytes());
        d.extend(0i16.to_be_bytes());
        d.extend(x_max.to_be_bytes());
        d.extend(0i16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        d.extend(0i16.to_be_bytes());
        d.extend(0i16.to_be_bytes());
        d.extend(0i16.to_be_bytes());
        d
    }

    fn hhea(ascent: i16, descent: i16, line_gap: i16, number_of_h_metrics: u16) -> Vec<u8> {
        let mut d = Vec::new();
        d.extend(0x0001_0000i32.to_be_bytes());
        d.extend(ascent.to_be_bytes());
        d.extend(descent.to_be_bytes());
        d.extend(line_gap.to_be_bytes());
        d.extend(0u16.to_be_bytes());
        for _ in 0..3 {
            d.extend(0i16.to_be_bytes());
        }
        for _ in 0..3 {
            d.extend(0i16.to_be_bytes());
        }
        d.extend([0u8; 8]);
        d.extend(0i16.to_be_bytes());
        d.extend(number_of_h_metrics.to_be_bytes());
        d
    }

    fn maxp(num_glyphs: u16, max_points: u16, max_contours: u16) -> Vec<u8> {
        let mut d = Vec::new();
        d.extend(0x0001_0000i32.to_be_bytes());
        d.extend(num_glyphs.to_be_bytes());
        let mut v = [0u16; 13];
        v[0] = max_points;
        v[1] = max_contours;
        v[4] = 2; // max_zones
        v[9] = 10; // max_stack_elements
        for x in v {
            d.extend(x.to_be_bytes());
        }
        d
    }

    fn os2() -> Vec<u8> {
        let mut d = vec![0u8; 78];
        d[4..6].copy_from_slice(&400u16.to_be_bytes());
        d[6..8].copy_from_slice(&5u16.to_be_bytes());
        d[32..42].copy_from_slice(&[1; 10]);
        d[42..46].copy_from_slice(&1u32.to_be_bytes());
        d[58..62].copy_from_slice(b"TEST");
        d[68..70].copy_from_slice(&800i16.to_be_bytes());
        d[70..72].copy_from_slice(&(-200i16).to_be_bytes());
        d[74..76].copy_from_slice(&900u16.to_be_bytes());
        d[76..78].copy_from_slice(&200u16.to_be_bytes());
        d
    }

    fn post() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend(0x0002_0000i32.to_be_bytes());
        d.extend(0i32.to_be_bytes());
        d.extend((-100i16).to_be_bytes());
        d.extend(100i16.to_be_bytes());
        d.extend(0u32.to_be_bytes());
        d.extend([0u8; 16]);
        d.extend(0u16.to_be_bytes());
        d
    }

    fn name(records: &[(u16, u16, u16, u16, &str)]) -> Vec<u8> {
        let mut d = Vec::new();
        let mut storage: Vec<u8> = Vec::new();
        d.extend(0u16.to_be_bytes());
        d.extend((records.len() as u16).to_be_bytes());
        d.extend(6u16.to_be_bytes());
        for (p, e, l, id, s) in records {
            let bytes: Vec<u8> = if *p == 1 {
                s.chars().map(|c| c as u8).collect()
            } else {
                s.encode_utf16().flat_map(|u| u.to_be_bytes()).collect()
            };
            d.extend(p.to_be_bytes());
            d.extend(e.to_be_bytes());
            d.extend(l.to_be_bytes());
            d.extend(id.to_be_bytes());
            d.extend((bytes.len() as u16).to_be_bytes());
            d.extend((storage.len() as u16).to_be_bytes());
            storage.extend(bytes);
        }
        d.extend(storage);
        d
    }

    fn issues_of(
        profile_name: &str,
        tables: &[(&[u8; 4], Vec<u8>)],
    ) -> Vec<(String, String, String)> {
        let bytes = sfnt(tables);
        let f = Font::from_bytes(&bytes).unwrap();
        validate(&f, profile_name)
            .unwrap()
            .into_iter()
            .map(|i| (i.category, i.severity.as_str().to_string(), i.message))
            .collect()
    }

    fn good_basic_tables() -> Vec<(&'static [u8; 4], Vec<u8>)> {
        vec![
            (b"head", head(0x5F0F_3CF5, 1000, 0, 500)),
            (b"hhea", hhea(800, -200, 0, 1)),
            (b"maxp", maxp(3, 100, 20)),
            (
                b"name",
                name(&[
                    (3, 1, 0x0409, 1, "Test Family"),
                    (3, 1, 0x0409, 6, "TestFamily-Regular"),
                    (1, 0, 0, 1, "Test Family"),
                ]),
            ),
            (b"OS/2", os2()),
            (b"post", post()),
        ]
    }

    #[test]
    fn basic_profile_accepts_a_clean_font() {
        assert_eq!(issues_of("basic", &good_basic_tables()), Vec::new());
    }

    #[test]
    fn basic_profile_reports_each_violation() {
        let mut tables = good_basic_tables();
        tables[0].1 = head(0xDEAD_BEEF, 8, 0, 0);
        tables[2].1 = maxp(0, 60000, 20000);
        tables[3].1 = name(&[(3, 1, 0x0409, 1, "Test"), (3, 1, 0x0409, 6, "Bad Name")]);
        let got = issues_of("basic", &tables);
        let msg = |cat: &str| {
            got.iter()
                .find(|i| i.0 == cat)
                .unwrap_or_else(|| panic!("no {cat} issue in {got:?}"))
                .2
                .clone()
        };
        assert_eq!(
            msg("head_magic"),
            "head.magic_number is 3735928559 but must be one of: 1594834165"
        );
        assert_eq!(
            msg("units_per_em"),
            "head.units_per_em is 8 but must be between 16 and 16384"
        );
        assert_eq!(msg("num_glyphs"), "maxp.num_glyphs is 0 but must be >= 1");
        assert_eq!(
            msg("maxp_max_points"),
            "maxp.max_points is 60000 but must be <= 50000"
        );
        assert_eq!(
            msg("maxp_max_contours"),
            "maxp.max_contours is 20000 but must be <= 10000"
        );
        assert_eq!(
            msg("postscript_name"),
            "name record 6 \"Bad Name\" does not match ^[A-Za-z0-9-]+$"
        );
    }

    #[test]
    fn a_missing_table_is_reported_once_by_required_tables() {
        let tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"head", head(0x5F0F_3CF5, 1000, 0, 500)),
            (b"hhea", hhea(800, -200, 0, 1)),
            (b"maxp", maxp(3, 100, 20)),
        ];
        let got = issues_of("basic", &tables);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, "required_tables");
        assert_eq!(got[0].2, "Required table 'name' is missing");
    }

    #[test]
    fn font_book_profile_checks_os2_relations_and_name_records() {
        let mut tables = good_basic_tables();
        tables[0].1 = head(0x5F0F_3CF5, 1000, 0, 0);
        let mut bad_os2 = os2();
        bad_os2[4..6].copy_from_slice(&0u16.to_be_bytes());
        bad_os2[42..58].fill(0);
        tables[4].1 = bad_os2;
        let got = issues_of("font_book", &tables);
        let msg = |cat: &str| {
            got.iter()
                .find(|i| i.0 == cat)
                .unwrap_or_else(|| panic!("no {cat} issue in {got:?}"))
                .2
                .clone()
        };
        assert_eq!(
            msg("os2_weight_class"),
            "OS/2.us_weight_class is 0 but must be between 1 and 1000"
        );
        assert_eq!(
            msg("os2_unicode_ranges"),
            "At least one of OS/2.ul_unicode_range1, OS/2.ul_unicode_range2, OS/2.ul_unicode_range3, OS/2.ul_unicode_range4 must be non-zero"
        );
        assert_eq!(
            msg("head_x_range"),
            "head.x_min (0) must be < head.x_max (0)"
        );
    }

    #[test]
    fn name_record_requirement_reports_a_missing_platform() {
        let mut tables = good_basic_tables();
        tables[3].1 = name(&[
            (3, 1, 0x0409, 1, "Test Family"),
            (3, 1, 0x0409, 6, "TestFamily-Regular"),
        ]);
        let got = issues_of("font_book", &tables);
        let rec = got.iter().find(|i| i.0 == "name_mac_encoding").unwrap();
        assert_eq!(
            rec.2,
            "name table has no record with platform 1, encoding 0, language 0"
        );
        assert_eq!(rec.1, "warning");
    }

    #[test]
    fn a_field_absent_for_the_table_version_is_skipped() {
        // maxp version 0.5 (CFF): max_zones does not exist, so the opentype
        // requirement that names it is skipped rather than failing.
        let mut tables = good_basic_tables();
        let mut v05 = vec![0, 0, 0x50, 0];
        v05.extend(3u16.to_be_bytes());
        tables[2].1 = v05;
        let got = issues_of("opentype", &tables);
        assert!(!got.iter().any(|i| i.0 == "maxp_zones"), "{got:?}");
    }

    #[test]
    fn default_profile_is_basic_plus_the_default_audit_checks() {
        let mut tables = good_basic_tables();
        tables[0].1 = head(0xDEAD_BEEF, 8, 0, 0);
        let got = issues_of("default", &tables);
        assert!(got.iter().any(|i| i.0 == "head_magic"));
        assert!(
            got.iter()
                .any(|i| i.0 == "table_directory" || i.0 == "ot_head")
        );
    }

    #[test]
    fn fontspector_profile_runs_the_registered_checks() {
        let tables = good_basic_tables();
        let got = issues_of("fontspector", &tables);
        // Every issue a check raises carries the check code as its category.
        for (cat, _, _) in &got {
            let p = profile("fontspector").unwrap();
            assert!(
                p.requirements.iter().any(|r| r.id == *cat),
                "unexpected category {cat}"
            );
        }
    }

    #[test]
    fn check_requirement_runs_the_registered_check() {
        let tables = good_basic_tables();
        let bytes = sfnt(&tables);
        let f = Font::from_bytes(&bytes).unwrap();
        let req = Requirement {
            id: "ot_head".to_string(),
            description: None,
            severity: crate::audit::Severity::Error,
            kind: RequirementKind::Check {
                check: "ot_head".to_string(),
            },
        };
        let via_req = evaluate::evaluate(&f, &req).unwrap();
        let direct = crate::audit::check_by_code("ot_head").unwrap()(&f).unwrap();
        assert_eq!(via_req, direct);
    }
}
