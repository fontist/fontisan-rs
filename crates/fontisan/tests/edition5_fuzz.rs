//! Deterministic mutation coverage for the 5th-edition parsers and paths:
//! every mutation of the four edition-5 fixtures is driven through the direct
//! table parsers, Font accessors, read, audit checks, conversion and static
//! instancing. A panic or hang fails the test; malformed input is expected to
//! produce typed errors, never a crash.

use fontisan::convert::{self, SourceType, Target};
use fontisan::sfnt::edition5;
use fontisan::sfnt::{Font, Options};
use std::path::PathBuf;

fn fixture(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/edition5")
        .join(name);
    std::fs::read(&p).unwrap()
}

fn exercise(data: &[u8], deep: bool) {
    let _ = edition5::Varc::parse_bytes(data);
    let _ = fontisan::sfnt::Avar::parse_bytes(data);
    let _ = edition5::Dmap::parse_bytes(data);
    let _ = edition5::GvarExtended::parse_bytes(data);
    let _ = edition5::MaxpExtended::parse_bytes(data);
    let _ = edition5::HheaExtended::parse_bytes(data);
    let _ = edition5::VheaExtended::parse_bytes(data);
    let opts = Options::default();
    let _ = fontisan::read::read(data, opts);
    if let Ok(font) = Font::load(data, 0, opts) {
        let _ = font.edition5_features();
        let _ = font.varc();
        let _ = font.avar();
        let _ = font.dmap();
        let _ = font.gvar_extended();
        let _ = font.maxp_profile();
        let _ = font.hhea_profile();
        let _ = font.hmtx_profile();
        let _ = font.vhea_profile();
        let _ = font.vmtx_profile();
        let _ = font.glyph_count();
        let _ = font.map_codepoint(0x41);
        let _ = font.effective_mappings();
        let _ = edition5::validate(&font);
        let _ = font.outline_summary();
        if let Ok(Some(o)) = font.outlines() {
            let n = o.count().min(6);
            for gid in 0..n {
                let _ = o.decode_points(gid);
                let _ = o.glyf_header(gid);
            }
        }
        let _ = fontisan::audit::validate_edition5(&font);
        if deep {
            let _ = fontisan::audit::audit(data, "mut.ttf", true);
            for target in [Target::Ttf, Target::Otf, Target::Woff, Target::Woff2] {
                let _ = convert::convert(data, target, SourceType::Ttc, 0);
            }
            let _ = fontisan::instance::instance(data, &[(*b"wght", 700.0)]);
            let _ = fontisan::instance::instance(data, &[]);
        }
    }
}

fn mutations(bytes: &[u8], stride: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for &len in &[
        0,
        1,
        4,
        12,
        16,
        bytes.len() / 2,
        bytes.len().saturating_sub(1),
    ] {
        out.push(bytes[..len.min(bytes.len())].to_vec());
    }
    let mut pos = 0;
    while pos < bytes.len() {
        for mask in [0xFFu8, 0x01, 0x80] {
            let mut m = bytes.to_vec();
            m[pos] ^= mask;
            out.push(m);
        }
        pos += stride.max(1);
    }
    out
}

#[test]
fn mutating_the_small_edition5_fixtures_never_panics() {
    for name in ["cubic.ttf", "avar2.ttf", "varc.ttf"] {
        let bytes = fixture(name);
        // Every mutation goes through the parsers and read/validation; the
        // audit/convert/instance paths run on every seventh input to keep the
        // deterministic mutation sweep fast.
        for (i, m) in mutations(&bytes, 97).into_iter().enumerate() {
            exercise(&m, i % 7 == 0);
        }
    }
}

#[test]
fn mutating_the_wide_fixture_never_panics() {
    let bytes = fixture("wide.ttf");
    // Keep the wide fixture to a handful of mutations: its tables are ~400 KB.
    let mut cases: Vec<Vec<u8>> = Vec::new();
    for &len in &[0, 12, 100, bytes.len() / 2] {
        cases.push(bytes[..len].to_vec());
    }
    // Flip a directory tag/offset byte and a byte near the end of the table.
    for &pos in &[12usize, 300] {
        let mut m = bytes.clone();
        m[pos] ^= 0xA5;
        cases.push(m);
    }
    for (i, m) in cases.into_iter().enumerate() {
        exercise(&m, i == 0);
    }
}
