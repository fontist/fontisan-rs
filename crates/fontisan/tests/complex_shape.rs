//! Complex-script shaping goldens against the DesignCraft audit reference
//! (harfrust 0.13 / skrifa 0.47 oracle; `complex_shape/expected.json`).
//!
//! The cases use macOS system fonts (SF Arabic, GeezaPro, Devanagari Sangam
//! MN, Arial, Arial Hebrew, Songti). Each case is skipped when its font file
//! is absent, so the test runs on macOS and skips cleanly elsewhere.
use fontisan::sfnt::{Font, Options, ShapeContext, shape_text};
use serde_json::Value;
use sha2::{Digest, Sha256};

fn field(g: &Value, key: &str) -> i64 {
    g[key].as_i64().unwrap_or_else(|| panic!("missing {key}"))
}

#[test]
fn complex_script_shaping_matches_the_reference_goldens() {
    let fixture: Value = serde_json::from_str(include_str!("complex_shape/expected.json")).unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() >= 20);
    let mut checked = 0usize;
    for case in cases {
        let label = case["label"].as_str().unwrap();
        let path = case["font"].as_str().unwrap();
        let Ok(bytes) = std::fs::read(path) else {
            eprintln!("SKIPPED: {label} ({} absent)", path);
            continue;
        };
        if let Some(want) = case["font_sha256"].as_str() {
            let got = format!("{:x}", Sha256::digest(&bytes));
            if got != want {
                eprintln!(
                    "SKIPPED: {label} (installed font {path} differs from the reference macOS font)"
                );
                continue;
            }
        }
        let index = case["index"].as_u64().unwrap() as usize;
        let font = Font::load(&bytes, index, Options::default())
            .unwrap_or_else(|e| panic!("{label}: load {path}: {e}"));
        let text = case["text"].as_str().unwrap();
        let before = case["before"].as_str().unwrap();
        let after = case["after"].as_str().unwrap();
        let context = ShapeContext {
            before,
            after,
            language: None,
            split_marks: case["split_marks"].as_bool().unwrap(),
            unjoined: case["unjoined"].as_bool().unwrap(),
        };
        let glyphs = shape_text(&font, text, &[], |c| c, context)
            .unwrap_or_else(|e| panic!("{label}: shape: {e}"));
        let expected = case["expected"].as_array().unwrap();
        assert_eq!(
            glyphs.len(),
            expected.len(),
            "{label} {text:?}: glyph count"
        );
        for (i, (got, want)) in glyphs.iter().zip(expected).enumerate() {
            assert_eq!(
                i64::from(got.gid),
                field(want, "gid"),
                "{label} glyph {i} gid"
            );
            assert_eq!(
                got.cluster as i64,
                field(want, "cluster"),
                "{label} glyph {i} cluster"
            );
            assert_eq!(
                i64::from(got.x_advance),
                field(want, "x_advance"),
                "{label} glyph {i} x_advance"
            );
            assert_eq!(
                i64::from(got.y_advance),
                field(want, "y_advance"),
                "{label} glyph {i} y_advance"
            );
            assert_eq!(
                i64::from(got.x_offset),
                field(want, "x_offset"),
                "{label} glyph {i} x_offset"
            );
            assert_eq!(
                i64::from(got.y_offset),
                field(want, "y_offset"),
                "{label} glyph {i} y_offset"
            );
            assert_eq!(
                got.rtl,
                want["rtl"].as_bool().unwrap(),
                "{label} glyph {i} rtl"
            );
            assert_eq!(
                got.safe_tatweel_before,
                want["safe_tatweel_before"].as_bool().unwrap(),
                "{label} glyph {i} safe_tatweel_before"
            );
        }
        checked += 1;
    }
    eprintln!("complex shaping goldens checked {checked} cases");
}
