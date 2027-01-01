//! Engine parity for the remaining #192 surfaces: single font -> collection
//! target errors, dfont source errors and collection -> dfont output.
mod common;

use common::corpus;
use fontisan::convert::{SourceType, Target, convert};
use sha2::{Digest, Sha256};

const STAMP: i64 = 1_735_689_600;

fn sha_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn err_of(input: &[u8], target: Target) -> (&'static str, String) {
    let e = convert(input, target, SourceType::Ttc, STAMP).expect_err("must fail");
    (e.class, e.message)
}

fn transform(msg: &str) -> String {
    format!("Conversion failed: Transformation failed: {msg}")
}

fn not_supported(source: &str, target: &str, available: &str) -> String {
    format!(
        "Conversion from {source} to {target} is not supported. Available targets for {source}: {available}"
    )
}

#[test]
fn single_font_to_collection_target_matches_rubys_error() {
    let Some(dir) = corpus() else {
        return;
    };
    let ttf_avail = "ttf, otf, type1, woff2, woff, svg";
    let otf_avail = "otf, ttf, type1, woff2, woff, svg";
    let t1_avail = "otf, ttf, woff, woff2, svg";

    type Want = (Target, &'static str, String);
    let cases: Vec<(&str, &str, Vec<Want>)> = vec![
        (
            "TestTTF.ttf",
            "glyf",
            vec![
                (
                    Target::Ttc,
                    "Fontisan::Error",
                    transform("Unsupported output format: ttc"),
                ),
                (
                    Target::Otc,
                    "Fontisan::Error",
                    transform(&not_supported("ttf", "otc", ttf_avail)),
                ),
                (
                    Target::Dfont,
                    "Fontisan::Error",
                    transform("Unsupported output format: dfont"),
                ),
            ],
        ),
        (
            "TestOTF.otf",
            "CFF",
            vec![
                (
                    Target::Ttc,
                    "Fontisan::Error",
                    transform(&not_supported("otf", "ttc", otf_avail)),
                ),
                (
                    Target::Otc,
                    "Fontisan::Error",
                    transform("Unsupported output format: otc"),
                ),
                (
                    Target::Dfont,
                    "Fontisan::Error",
                    transform("Unsupported output format: dfont"),
                ),
            ],
        ),
        (
            "TestWOFF.woff",
            "CFF in woff",
            vec![
                (
                    Target::Ttc,
                    "Fontisan::Error",
                    transform(&not_supported("otf", "ttc", otf_avail)),
                ),
                (
                    Target::Otc,
                    "Fontisan::Error",
                    transform("Unsupported output format: otc"),
                ),
                (
                    Target::Dfont,
                    "Fontisan::Error",
                    transform("Unsupported output format: dfont"),
                ),
            ],
        ),
        (
            "TestWOFF2.woff2",
            "glyf in woff2",
            vec![
                (
                    Target::Ttc,
                    "Fontisan::Error",
                    transform("Unsupported output format: ttc"),
                ),
                (
                    Target::Otc,
                    "Fontisan::Error",
                    transform(&not_supported("ttf", "otc", ttf_avail)),
                ),
                (
                    Target::Dfont,
                    "Fontisan::Error",
                    transform("Unsupported output format: dfont"),
                ),
            ],
        ),
        (
            "TestT1-Regular.pfb",
            "type1",
            vec![
                (
                    Target::Ttc,
                    "Fontisan::Error",
                    transform(&format!(
                        "Transformation failed: {}",
                        not_supported("type1", "ttc", t1_avail)
                    )),
                ),
                (
                    Target::Otc,
                    "Fontisan::Error",
                    transform(&format!(
                        "Transformation failed: {}",
                        not_supported("type1", "otc", t1_avail)
                    )),
                ),
                (
                    Target::Dfont,
                    "Fontisan::Error",
                    transform(&format!(
                        "Transformation failed: {}",
                        not_supported("type1", "dfont", t1_avail)
                    )),
                ),
            ],
        ),
    ];
    for (input, what, wants) in cases {
        let Some(bytes) = std::fs::read(dir.join("fonts").join(input)).ok() else {
            eprintln!("SKIPPED: {input} not in the corpus");
            continue;
        };
        for (target, class, message) in wants {
            let got = err_of(&bytes, target);
            assert_eq!(got.0, class, "{input} ({what}) -> {target:?}");
            assert_eq!(got.1, message, "{input} ({what}) -> {target:?}");
        }
    }
}

#[test]
fn dfont_source_matches_rubys_errors() {
    let Some(dir) = corpus() else {
        return;
    };
    let Some(dfont) = std::fs::read(dir.join("fonts").join("TestDFONT.dfont")).ok() else {
        eprintln!("SKIPPED: TestDFONT.dfont not in the corpus");
        return;
    };
    for (target, name) in [
        (Target::Ttf, "ttf"),
        (Target::Otf, "otf"),
        (Target::Woff, "woff"),
        (Target::Svg, "svg"),
        (Target::Type1, "type1"),
    ] {
        let (class, message) = err_of(&dfont, target);
        assert_eq!(class, "ArgumentError", "dfont -> {name}");
        assert_eq!(
            message,
            format!(
                "Target format {name} is not a collection format. Use ttc, otc, or dfont for collection conversion."
            ),
            "dfont -> {name}"
        );
    }
    for (target, name) in [
        (Target::Woff2, "woff2"),
        (Target::Ttc, "ttc"),
        (Target::Otc, "otc"),
        (Target::Dfont, "dfont"),
    ] {
        let (class, message) = err_of(&dfont, target);
        assert_eq!(class, "Fontisan::Error", "dfont -> {name}");
        assert_eq!(
            message,
            "Conversion failed: undefined method 'load_from_binary' for class Fontisan::FontLoader",
            "dfont -> {name}"
        );
    }
}

#[test]
fn collection_to_dfont_matches_ruby_bytes() {
    let Some(dir) = corpus() else {
        return;
    };
    let cases: &[(&str, &str, usize, &str)] = &[
        (
            "fonts/TestTTC.ttc",
            "ttc",
            4998,
            "21dd1b7eb047aaa0551ab6fbc5685d603e54784402be5e413361ba122fb1e134",
        ),
        (
            "fonts/TestTTCv2.ttc",
            "ttc2",
            4998,
            "1f92d990798c491ff3805c40dd5ff209921d5ac9891e2fb61dfcc83d158bedab",
        ),
        (
            "derived/ttc-4members-shared.ttc",
            "ttc4",
            7758,
            "b3b20805848cb7fd2a023bdf4f4430f0d876f2a27ba3b1258f05c4cf47f2083f",
        ),
        (
            "derived/woff2-collection-4members.woff2",
            "woff2 collection",
            7662,
            "3898a41b5b11f4bdbc6a16c303f090a2771af5d25b9f8007d26949e2a14ab53b",
        ),
    ];
    for (rel, what, size, sha) in cases {
        let Some(input) = std::fs::read(dir.join(rel)).ok() else {
            eprintln!("SKIPPED: {rel} not in the corpus");
            continue;
        };
        let out = convert(&input, Target::Dfont, SourceType::Ttc, STAMP)
            .unwrap_or_else(|e| panic!("{what}: {}", e.message));
        assert_eq!(out.len(), *size, "{what}: size");
        assert_eq!(sha_hex(&out), *sha, "{what}: sha256");
    }
    // The `.otc` extension decision (source hint) does not change the repack.
    let Some(ttc) = std::fs::read(dir.join("fonts/TestTTC.ttc")).ok() else {
        return;
    };
    let otc = convert(&ttc, Target::Dfont, SourceType::Otc, STAMP).expect("otc -> dfont");
    assert_eq!(sha_hex(&otc), cases[0].3, "otc -> dfont bytes");
}
