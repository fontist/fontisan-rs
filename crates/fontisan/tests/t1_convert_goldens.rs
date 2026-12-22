//! The otf→type1 engine conversion against the fontisan repo's pinned
//! golden: `convert(TestOTF.otf, to: :type1)` must equal the bytes the Ruby
//! tier produced when `corpus/goldens/convert/fonttools-test-otf.json` was
//! regenerated. Runs only where the fontisan checkout sits next to this
//! repo (the maintainer layout); CI has no such checkout and skips.

use sha2::{Digest, Sha256};

fn fontisan_root() -> Option<std::path::PathBuf> {
    let root = std::path::Path::new("../../../fontisan");
    root.exists().then(|| root.to_path_buf())
}

fn golden_sha(goldens: &std::path::Path, font: &str, case: &str) -> Option<(String, usize)> {
    let text =
        std::fs::read_to_string(goldens.join("convert").join(format!("{font}.json"))).ok()?;
    let golden: serde_json::Value = serde_json::from_str(&text).ok()?;
    let output = golden.get("cases")?.get(case)?.get("output")?;
    Some((
        output.get("sha256")?.as_str()?.to_string(),
        usize::try_from(output.get("size")?.as_u64()?).ok()?,
    ))
}

fn corpus_font(fontisan: &std::path::Path, id: &str, file: &str) -> Vec<u8> {
    std::fs::read(fontisan.join("corpus").join("fonts").join(id).join(file)).expect("corpus font")
}

fn sha(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    hex(&h.finalize())
}

fn hex(b: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(b.len() * 2);
    for &byte in b {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xF) as usize] as char);
    }
    out
}

#[test]
fn otf_to_type1_matches_the_ruby_golden() {
    let Some(fontisan) = fontisan_root() else {
        return;
    };
    let goldens = fontisan.join("corpus").join("goldens");
    let Some((want_sha, want_size)) = golden_sha(&goldens, "fonttools-test-otf", "format:type1")
    else {
        return;
    };
    let input = corpus_font(&fontisan, "fonttools-test-otf", "TestOTF.otf");
    let out = fontisan::convert::convert(
        &input,
        fontisan::convert::Target::Type1,
        fontisan::convert::SourceType::Ttc,
        1_735_689_600,
    )
    .expect("converts");
    eprintln!("goldens dir={:?}", goldens.canonicalize());
    eprintln!("golden size={want_size} sha={want_sha}");
    eprintln!("engine size={} sha={}", out.len(), sha(&out));
    assert_eq!(out.len(), want_size, "size");
    assert_eq!(sha(&out), want_sha, "otf→type1 bytes vs the ruby golden");
}

#[test]
fn vf_to_type1_matches_the_ruby_golden() {
    let Some(fontisan) = fontisan_root() else {
        return;
    };
    let goldens = fontisan.join("corpus").join("goldens");
    let Some((want_sha, want_size)) = golden_sha(&goldens, "mona-sans-vf-all-axes", "format:type1")
    else {
        return;
    };
    let input = corpus_font(
        &fontisan,
        "mona-sans-vf-all-axes",
        "MonaSansVF[wdth,wght,opsz,ital].ttf",
    );
    let out = fontisan::convert::convert(
        &input,
        fontisan::convert::Target::Type1,
        fontisan::convert::SourceType::Ttc,
        1_735_689_600,
    )
    .expect("converts");
    assert_eq!(out.len(), want_size, "size");
    assert_eq!(sha(&out), want_sha, "vf→type1 bytes vs the ruby golden");
}

#[test]
fn ttf_to_type1_matches_the_ruby_golden() {
    let Some(fontisan) = fontisan_root() else {
        return;
    };
    let goldens = fontisan.join("corpus").join("goldens");
    let Some((want_sha, want_size)) = golden_sha(&goldens, "fonttools-test-ttf", "format:type1")
    else {
        return;
    };
    let input = corpus_font(&fontisan, "fonttools-test-ttf", "TestTTF.ttf");
    let out = fontisan::convert::convert(
        &input,
        fontisan::convert::Target::Type1,
        fontisan::convert::SourceType::Ttc,
        1_735_689_600,
    );
    // The glyf path may not be wired yet: until it is, this test documents
    // the intended contract and is skipped by the expect above failing.
    let out = out.expect("converts");
    assert_eq!(out.len(), want_size, "size");
    assert_eq!(sha(&out), want_sha, "ttf→type1 bytes vs the ruby golden");
}

#[test]
fn pfb_to_otf_matches_the_ruby_golden() {
    let Some(fontisan) = fontisan_root() else {
        return;
    };
    let goldens = fontisan.join("corpus").join("goldens");
    let Some((want_sha, want_size)) = golden_sha(&goldens, "fonttools-test-t1-pfb", "format:otf")
    else {
        return;
    };
    let input = corpus_font(&fontisan, "fonttools-test-t1-pfb", "TestT1-Regular.pfb");
    let out = fontisan::convert::convert(
        &input,
        fontisan::convert::Target::Otf,
        fontisan::convert::SourceType::Ttc,
        1_735_689_600,
    )
    .expect("converts");
    eprintln!("pfb→otf engine size={} sha={}", out.len(), sha(&out));
    assert_eq!(out.len(), want_size, "size");
    assert_eq!(sha(&out), want_sha, "pfb→otf bytes vs the ruby golden");
}

#[test]
fn pfb_to_ttf_matches_the_ruby_golden() {
    let Some(fontisan) = fontisan_root() else {
        return;
    };
    let goldens = fontisan.join("corpus").join("goldens");
    let Some((want_sha, want_size)) = golden_sha(&goldens, "fonttools-test-t1-pfb", "format:ttf")
    else {
        return;
    };
    let input = corpus_font(&fontisan, "fonttools-test-t1-pfb", "TestT1-Regular.pfb");
    let out = fontisan::convert::convert(
        &input,
        fontisan::convert::Target::Ttf,
        fontisan::convert::SourceType::Ttc,
        1_735_689_600,
    )
    .expect("converts");
    eprintln!("pfb→ttf engine size={} sha={}", out.len(), sha(&out));
    assert_eq!(out.len(), want_size, "size");
    assert_eq!(sha(&out), want_sha, "pfb→ttf bytes vs the ruby golden");
}

/// The Ruby tier's production validation rejects the quicksand fixture's
/// converter output in both targets; the engine reproduces that surface.
#[test]
fn pfb_conversion_reports_the_ruby_output_validation_error() {
    let Some(fontisan) = fontisan_root() else {
        return;
    };
    let fixture = fontisan.join("spec/fixtures/fonts/type1/quicksand.pfb");
    let Ok(input) = std::fs::read(fixture) else {
        return;
    };
    for target in [
        fontisan::convert::Target::Otf,
        fontisan::convert::Target::Ttf,
    ] {
        let err = fontisan::convert::convert(
            &input,
            target,
            fontisan::convert::SourceType::Ttc,
            1_735_689_600,
        )
        .expect_err("validation rejects quicksand");
        assert_eq!(err.class, "Fontisan::Error");
        assert_eq!(
            err.message,
            "Conversion failed: Transformation failed: Transformation failed: \
             Output validation failed: OS/2.s_typo_ascender is 0 but must be >= 1, \
             head.x_min (0) must be < head.x_max (0), head.y_min (0) must be < head.y_max (0), \
             hhea.ascent is 0 but must be >= 1"
        );
    }
}
