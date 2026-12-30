//! Layout-aware subsetting over the ci corpus: GSUB/GPOS/GDEF rewritten to the
//! retained glyph set, post v3, and name ID 0-6 pruning.
mod common;

use common::{corpus, font_path};
use fontisan::subset::{glyph_ids_for, subset_with_layout};
use std::collections::BTreeMap;

const TEXT: &str = "The quick brown fox jumps over the lazy dog 0123456789";

fn subset_text(path: &std::path::Path, text: &str) -> Vec<u8> {
    let data = std::fs::read(path).expect("read font");
    let cps: Vec<u32> = text.chars().map(u32::from).collect();
    let gids = glyph_ids_for(&data, &cps, "x.ttf").expect("glyph ids");
    subset_with_layout(&data, &gids, "web", true).expect("subset")
}

fn tables(bytes: &[u8]) -> BTreeMap<String, (usize, usize)> {
    let num = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let mut out = BTreeMap::new();
    for i in 0..num {
        let rec = 12 + i * 16;
        let tag = String::from_utf8_lossy(&bytes[rec..rec + 4])
            .trim_end()
            .to_string();
        let off = u32::from_be_bytes(bytes[rec + 8..rec + 12].try_into().unwrap()) as usize;
        let len = u32::from_be_bytes(bytes[rec + 12..rec + 16].try_into().unwrap()) as usize;
        out.insert(tag, (off, len));
    }
    out
}

fn num_glyphs(bytes: &[u8], t: &BTreeMap<String, (usize, usize)>) -> u16 {
    let off = t["maxp"].0;
    u16::from_be_bytes([bytes[off + 4], bytes[off + 5]])
}

#[test]
fn source_sans_3_web_subset_is_layout_aware_and_small() {
    let Some(c) = corpus() else { return };
    let path = font_path(&c, "SourceSans3-Regular.ttf");
    let out = subset_text(&path, TEXT);
    let t = tables(&out);
    assert!(out.len() <= 25_000, "subset too large: {}", out.len());
    assert_eq!(num_glyphs(&out, &t), 66);
    assert!(t["GSUB"].1 < 4_000, "GSUB {}", t["GSUB"].1);
    assert!(t["GPOS"].1 < 5_000, "GPOS {}", t["GPOS"].1);
    assert!(t["GDEF"].1 <= 64, "GDEF {}", t["GDEF"].1);
    assert_eq!(t["post"].1, 32);
    assert!(t["name"].1 < 600, "name {}", t["name"].1);
    assert!(out.windows(4).any(|w| w == b"liga"));
    assert!(out.windows(4).any(|w| w == b"kern"));
    assert!(!out.windows(4).any(|w| w == b"salt"));
}

#[test]
fn variable_font_layout_subset_drops_variation_data() {
    let Some(c) = corpus() else { return };
    let path = font_path(&c, "SourceSans3VF-Upright.ttf");
    let text = "The quick brown fox jumps over the lazy dog 0123456789 AVATAR office flick éàü";
    let out = subset_text(&path, text);
    let t = tables(&out);
    assert_eq!(num_glyphs(&out, &t), 75);
    let (gdef_off, gdef_len) = t["GDEF"];
    assert_eq!(
        u32::from_be_bytes(out[gdef_off..gdef_off + 4].try_into().unwrap()),
        0x0001_0000
    );
    assert!(gdef_len < 100, "GDEF {gdef_len}");
    assert!(t["GPOS"].1 > 500, "GPOS {}", t["GPOS"].1);
    assert!(t["GSUB"].1 > 500, "GSUB {}", t["GSUB"].1);
}

#[test]
fn cff_otf_and_cjk_layout_subsets() {
    let Some(c) = corpus() else { return };
    let otf = font_path(&c, "SourceSans3-Regular.otf");
    let out = subset_text(&otf, TEXT);
    let t = tables(&out);
    // Native CFF subsetting preserves the source charstrings/subroutines.
    assert!(out.len() <= 65_000, "OTF subset too large: {}", out.len());
    assert!(t.contains_key("CFF"), "CFF table missing");
    assert!(t["GSUB"].1 < 4_000, "GSUB {}", t["GSUB"].1);
    assert!(t["GPOS"].1 < 5_000, "GPOS {}", t["GPOS"].1);
    assert_eq!(t["post"].1, 32);

    let cjk = font_path(&c, "NotoSansJP-Regular.otf");
    let out = subset_text(&cjk, "日本語テストあいうえお漢字");
    let t = tables(&out);
    assert_eq!(num_glyphs(&out, &t), 22);
    assert!(t["GPOS"].1 < 4_000, "CJK GPOS {}", t["GPOS"].1);
    assert!(t["name"].1 < 600, "CJK name {}", t["name"].1);
}

#[cfg(feature = "ffi")]
#[test]
fn ffi_layout_flag_matches_rust_api() {
    use fontisan::ffi::*;

    let Some(c) = corpus() else { return };
    let path = font_path(&c, "SourceSans3-Regular.ttf");
    let data = std::fs::read(&path).unwrap();
    let cps: Vec<u32> = TEXT.chars().map(u32::from).collect();
    let gids = glyph_ids_for(&data, &cps, "x.ttf").unwrap();
    let want = subset_with_layout(&data, &gids, "web", true).unwrap();

    let mut buf = vec![0u8; 16];
    buf[0..4].copy_from_slice(&1u32.to_be_bytes());
    buf[4..8].copy_from_slice(&(gids.len() as u32).to_be_bytes());
    for g in &gids {
        buf.extend_from_slice(&g.to_be_bytes());
    }
    buf.extend_from_slice(&data);
    for flags in [0, SUBSET_FLAG_LAYOUT] {
        let req = FontisanRequest {
            header: FontisanHeader::current::<FontisanRequest>(),
            op: OP_SUBSET,
            flags,
            input: buf.as_ptr(),
            input_len: buf.len(),
        };
        let mut out = std::ptr::null_mut();
        let status = unsafe { fontisan_call(&req, &mut out) };
        assert_eq!(status, 0);
        let r = unsafe { out.as_ref() }.expect("fontisan_call returned a null result");
        let got = unsafe { std::slice::from_raw_parts(r.payload, r.payload_len) }.to_vec();
        unsafe { fontisan_result_free(out) };
        assert_eq!(got, want);
    }

    // With layout-aware subsetting disabled, a font carrying GSUB/GPOS/GDEF
    // fails closed (the layout tables cannot be passed through with stale
    // glyph IDs) — matching the Rust API and Ruby's SubsettingError.
    let legacy = subset_with_layout(&data, &gids, "web", false)
        .expect_err("layout_subset: false must fail closed on GSUB/GPOS");
    assert_eq!(legacy.kind(), fontisan::ErrorKind::Subsetting);
    let req = FontisanRequest {
        header: FontisanHeader::current::<FontisanRequest>(),
        op: OP_SUBSET,
        flags: SUBSET_FLAG_LEGACY,
        input: buf.as_ptr(),
        input_len: buf.len(),
    };
    let mut out = std::ptr::null_mut();
    let status = unsafe { fontisan_call(&req, &mut out) };
    assert_ne!(status, 0);
    let r = unsafe { out.as_ref() }.expect("fontisan_call returned a null result");
    let m = unsafe { std::slice::from_raw_parts(r.error.message, r.error.message_len) };
    let m = String::from_utf8(m.to_vec()).unwrap();
    assert!(
        m.contains("layout-aware subsetting is disabled"),
        "unexpected error: {m}"
    );
    unsafe { fontisan_result_free(out) };
}
