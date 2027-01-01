//! Fontspector validation profile audit (fontist/fontisan#569).
//!
//! Pins the `fontspector` profile surface audited against upstream
//! Fontspector 1.10.x: 229 check ids (the union of upstream opentype 52,
//! universal-only 78 and googlefonts-only 99), all registered in
//! `audit::fontspector::REGISTRY`, of which 153 are implemented and 76 are
//! deliberate per-font context skips (`CONTEXT_SKIPPED`).

use fontisan::audit;
use fontisan::audit::fontspector::{CONTEXT_SKIPPED, REGISTRY, context_skipped};
use fontisan::sfnt::Font;
use fontisan::validation::{RequirementKind, profile};

fn profile_codes() -> Vec<String> {
    let p = profile("fontspector").unwrap();
    p.requirements
        .iter()
        .map(|r| match &r.kind {
            RequirementKind::Check { check } => check.clone(),
            other => panic!("fontspector requirement {} is not a check: {other:?}", r.id),
        })
        .collect()
}

#[test]
fn fontspector_profile_is_the_229_upstream_checks() {
    let codes = profile_codes();
    assert_eq!(codes.len(), 229);
    let unique: std::collections::BTreeSet<&str> = codes.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), 229);

    // Upstream composition: opentype 52 + universal-only 78 +
    // googlefonts-only 99 (87 googlefonts/* + 12 other).
    assert_eq!(
        codes.iter().filter(|c| c.starts_with("opentype/")).count(),
        52
    );
    assert_eq!(
        codes
            .iter()
            .filter(|c| c.starts_with("googlefonts/"))
            .count(),
        87
    );
    assert_eq!(
        codes.iter().filter(|c| c.starts_with("shaping/")).count(),
        2
    );
    assert_eq!(
        codes
            .iter()
            .filter(|c| !c.starts_with("opentype/")
                && !c.starts_with("googlefonts/")
                && !c.starts_with("shaping/"))
            .count(),
        88
    );

    // The profile is the full upstream union: it also keeps the six checks
    // upstream's googlefonts profile excludes, plus the generic STAT_strings
    // beside adobefonts/STAT_strings.
    for id in [
        "adobefonts/STAT_strings",
        "STAT_strings",
        "cmap/format_12",
        "empty_letters",
        "no_mac_entries",
        "typographic_family_name",
        "vtt_volt_data",
    ] {
        assert!(unique.contains(id), "missing {id}");
    }
}

#[test]
fn fontspector_registry_matches_the_profile_and_resolves_every_check() {
    let codes = profile_codes();
    let registry: Vec<&str> = REGISTRY.iter().map(|(code, _)| *code).collect();
    assert_eq!(registry.len(), 229);
    assert_eq!(
        registry,
        codes.iter().map(String::as_str).collect::<Vec<_>>()
    );
    for code in &codes {
        assert!(audit::check_by_code(code).is_some(), "unresolved {code}");
    }
}

#[test]
fn context_skipped_checks_are_the_76_deliberate_no_ops() {
    assert_eq!(CONTEXT_SKIPPED.len(), 76);
    let unique: std::collections::BTreeSet<&str> = CONTEXT_SKIPPED.iter().copied().collect();
    assert_eq!(unique.len(), 76);
    assert!(
        CONTEXT_SKIPPED.windows(2).all(|w| w[0] < w[1]),
        "CONTEXT_SKIPPED must stay sorted for binary_search"
    );

    let registry: Vec<&str> = REGISTRY.iter().map(|(code, _)| *code).collect();
    for code in CONTEXT_SKIPPED {
        assert!(registry.contains(code), "not registered: {code}");
        assert!(context_skipped(code));
    }
    let implemented = registry.iter().filter(|c| !context_skipped(c)).count();
    assert_eq!(implemented, 153);
    assert_eq!(REGISTRY.len() - CONTEXT_SKIPPED.len(), 153);
    assert!(!context_skipped("sfnt_version"));

    let bytes = [0u8, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let font = Font::from_bytes(&bytes).unwrap();
    for (code, check) in REGISTRY {
        if context_skipped(code) {
            assert!(check(&font).unwrap().is_empty(), "{code} emitted issues");
        }
    }
}
