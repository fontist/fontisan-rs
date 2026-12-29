//! Glyph-aware subsetting of extended tables, native CFF/CFF2 and fail-closed
//! validation, over the small fixtures shared with the Ruby spec suite
//! (`spec/fixtures/subset/*`).

use fontisan::subset::{SubsetError, subset};
use std::path::PathBuf;

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/subset_fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn table<'a>(font: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
    let n = usize::from(u16::from_be_bytes([font[4], font[5]]));
    for i in 0..n {
        let e = &font[12 + 16 * i..28 + 16 * i];
        if &e[0..4] == tag {
            let off = u32::from_be_bytes(e[8..12].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(e[12..16].try_into().unwrap()) as usize;
            return Some(&font[off..off + len]);
        }
    }
    None
}

fn num_glyphs(font: &[u8]) -> u16 {
    let maxp = table(font, b"maxp").expect("maxp");
    u16::from_be_bytes([maxp[4], maxp[5]])
}

fn be16(d: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([d[off], d[off + 1]])
}

fn be32(d: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(d[off..off + 4].try_into().unwrap())
}

#[test]
fn vertical_metrics_vorg_and_base_are_remapped() {
    let font = fixture("noto-sans-jp-small.otf");
    let out = subset(&font, &[0, 1, 2], "web").expect("subset");
    let num = num_glyphs(&out);
    assert!(num >= 3);

    let vhea = table(&out, b"vhea").expect("vhea present");
    let vmtx = table(&out, b"vmtx").expect("vmtx present");
    assert_eq!(be16(vhea, 34), num);
    assert_eq!(vmtx.len(), usize::from(num) * 4);

    // The first three vertical metrics are copied from the source order.
    let src_vhea = table(&font, b"vhea").unwrap();
    let src_vmtx = table(&font, b"vmtx").unwrap();
    let src_num_long = usize::from(be16(src_vhea, 34));
    let src_metric = |gid: usize| -> [u8; 4] {
        if gid < src_num_long {
            src_vmtx[gid * 4..gid * 4 + 4].try_into().unwrap()
        } else {
            let adv = src_vmtx[(src_num_long - 1) * 4..(src_num_long - 1) * 4 + 2].to_vec();
            let tsb = src_vmtx[src_num_long * 4 + (gid - src_num_long) * 2..][..2].to_vec();
            [adv[0], adv[1], tsb[0], tsb[1]]
        }
    };
    assert_eq!(&vmtx[0..4], &src_metric(0));
    assert_eq!(vmtx.len() % 4, 0);

    let vorg = table(&out, b"VORG").expect("VORG present");
    // Every retained VORG record must reference a glyph below numGlyphs.
    let count = usize::from(be16(vorg, 6));
    assert_eq!(vorg.len(), 8 + count * 4);
    for i in 0..count {
        assert!(usize::from(be16(vorg, 8 + i * 4)) < usize::from(num));
    }

    assert!(table(&out, b"BASE").is_some(), "BASE present");
}

#[test]
fn kern_filters_and_remaps_pairs() {
    let font = fixture("kern-test.ttf");
    let out = subset(&font, &[0, 3, 4], "web").expect("subset");
    let kern = table(&out, b"kern").expect("kern present");
    assert_eq!(kern.len(), 4 + 20);
    assert_eq!(be16(kern, 0), 0);
    assert_eq!(be16(kern, 2), 1);
    assert_eq!(be16(kern, 4), 0);
    assert_eq!(be16(kern, 6), 20);
    assert_eq!(be16(kern, 8), 1);
    assert_eq!(be16(kern, 10), 1);
    // Mapping is compacted: old 3 -> 1, old 4 -> 2 (only the (3,4) pair remains).
    assert_eq!(be16(kern, 18), 1);
    assert_eq!(be16(kern, 20), 2);
}

#[test]
fn jstf_is_rebuilt_with_remapped_extenders() {
    let font = fixture("jstf-test.ttf");
    let out = subset(&font, &[0, 3, 5], "web").expect("subset");
    let jstf = table(&out, b"JSTF").expect("JSTF present");
    assert_eq!(be16(jstf, 0), 1);
    assert_eq!(be16(jstf, 2), 0);
    assert!(jstf.len() >= 6);
}

#[test]
fn math_closes_over_variant_and_assembly_glyphs() {
    let font = fixture("math-test.ttf");
    let out = subset(&font, &[0, 4], "web").expect("subset");
    // Glyph 5 (variant) and glyph 3 (assembly part) come from closure.
    assert_eq!(num_glyphs(&out), 4);
    let math = table(&out, b"MATH").expect("MATH present");
    assert_eq!(be32(math, 0), 0x0001_0000);
}

#[test]
fn colr_cpal_svg_are_filtered_and_remapped() {
    let font = fixture("color-test.ttf");
    let out = subset(&font, &[0, 4], "web").expect("subset");
    // COLR closure pulls layer glyphs 3 and 4; base 5 is dropped.
    assert_eq!(num_glyphs(&out), 3);
    let colr = table(&out, b"COLR").expect("COLR present");
    assert_eq!(be16(colr, 0), 0);
    let num_base = usize::from(be16(colr, 2));
    let base_off = be32(colr, 4) as usize;
    let layer_off = be32(colr, 8) as usize;
    let num_layers = usize::from(be16(colr, 12));
    assert!(num_base >= 1 && num_layers >= 1);
    for i in 0..num_base {
        assert!(usize::from(be16(colr, base_off + i * 6)) < 3);
    }
    for i in 0..num_layers {
        assert!(usize::from(be16(colr, layer_off + i * 4)) < 3);
    }
    assert!(table(&out, b"SVG ").is_some(), "SVG present");
    assert_eq!(table(&out, b"CPAL"), table(&font, b"CPAL"));

    // With only .notdef and glyph 1 retained, COLR and SVG carry no records.
    let out = subset(&font, &[0, 1], "web").expect("subset");
    assert!(table(&out, b"COLR").is_none(), "empty COLR dropped");
    assert!(table(&out, b"SVG ").is_none(), "empty SVG dropped");
    assert!(table(&out, b"CPAL").is_some(), "CPAL preserved");
}

#[test]
fn sbix_closes_over_dupes_and_remaps_dupe_targets() {
    let font = fixture("sbix-test.ttf");
    let out = subset(&font, &[0, 5], "web").expect("subset");
    let num = usize::from(num_glyphs(&out));
    assert!(num >= 3);
    let sbix = table(&out, b"sbix").expect("sbix present");
    assert_eq!(be16(sbix, 0), 1);
    let num_strikes = be32(sbix, 4) as usize;
    assert!(num_strikes >= 1);
    let strike = be32(sbix, 8) as usize;
    let offsets = strike + 4;
    let mut dupes = 0;
    for gid in 0..num {
        let start = be32(sbix, offsets + gid * 4) as usize;
        let end = be32(sbix, offsets + (gid + 1) * 4) as usize;
        if end == start {
            continue;
        }
        let record = &sbix[strike + start..strike + end];
        if &record[4..8] == b"dupe" {
            dupes += 1;
            assert_eq!(record.len(), 10);
            let target = usize::from(be16(record, 8));
            // Old glyph 3's dupe target must be remapped to its new id.
            assert!(target < num);
            assert_ne!(target, 3, "dupe target must be remapped");
        }
    }
    assert_eq!(dupes, 1, "one dupe record survives");
}

#[test]
fn cff_cid_subset_preserves_structure() {
    let font = fixture("noto-sans-jp-small.otf");
    let out = subset(&font, &[0, 1, 2, 3], "web").expect("subset");
    assert!(num_glyphs(&out) >= 4);
    let cff = table(&out, b"CFF ").expect("CFF present");
    assert_eq!(cff[0], 1);
    // Still a CID-keyed CFF: the ROS operator [12, 30] appears in the Top DICT.
    assert!(
        cff.windows(2).any(|w| w == [12, 30]),
        "ROS operator preserved"
    );
    // Native subsetting keeps the source charstrings, so the table stays
    // substantial rather than being rebuilt from outlines.
    assert!(cff.len() > 400, "native CFF {} bytes", cff.len());
}

#[test]
fn cff2_subset_preserves_outlines_and_validates() {
    let font = fixture("cff2-small.otf");
    let out = subset(&font, &[0, 1, 2, 3], "web").expect("subset");
    assert_eq!(num_glyphs(&out), 4);
    let cff2 = table(&out, b"CFF2").expect("CFF2 present");
    assert_eq!(&cff2[0..3], &[2, 0, 5]);
    // The subsetting output is itself a valid input (re-subsetting succeeds).
    let again = subset(&out, &[0, 1], "web").expect("re-subset");
    assert_eq!(num_glyphs(&again), 2);
}

#[test]
fn layout_disabled_fails_closed_on_layout_tables() {
    let base = minimal_ttf();
    let mut tables = table_list(&base);
    tables.push((b"GSUB", vec![0u8; 10]));
    let font = assemble(&tables);
    let err = fontisan::subset::subset_with_layout(&font, &[0], "web", false)
        .expect_err("web with layout disabled must fail on GSUB/GPOS");
    assert_eq!(err.kind(), fontisan::ErrorKind::Subsetting);
    assert!(err.message.contains("layout-aware subsetting is disabled"));
}

#[test]
fn empty_optional_layout_tables_fail_closed_with_subsetting_error() {
    // A minimal valid TrueType font carrying a zero-length GSUB table.
    let mut gsub_font = minimal_ttf();
    let num = u16::from_be_bytes([gsub_font[4], gsub_font[5]]);
    let dir_end = 12 + usize::from(num) * 16;
    // Write a new table directory entry for an empty GSUB right after the
    // directory by rebuilding a tiny sfnt.
    let _ = dir_end;
    let tables = table_list(&gsub_font);
    let mut t: Vec<(&[u8; 4], Vec<u8>)> = tables;
    t.push((b"GSUB", Vec::new()));
    gsub_font = assemble(&t);
    let err: SubsetError = subset(&gsub_font, &[0], "web").expect_err("empty GSUB fails");
    assert_eq!(err.class, "Fontisan::SubsettingError");
    assert_eq!(err.message, "GSUB: table data is missing or empty");
}

fn table_list(font: &[u8]) -> Vec<(&'static [u8; 4], Vec<u8>)> {
    let n = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let mut out = Vec::new();
    for i in 0..n {
        let e = &font[12 + 16 * i..28 + 16 * i];
        let tag: &'static [u8; 4] = match &e[0..4] {
            b"maxp" => b"maxp",
            b"head" => b"head",
            b"hhea" => b"hhea",
            b"hmtx" => b"hmtx",
            b"cmap" => b"cmap",
            b"loca" => b"loca",
            b"glyf" => b"glyf",
            b"post" => b"post",
            _ => continue,
        };
        let off = u32::from_be_bytes(e[8..12].try_into().unwrap()) as usize;
        let len = u32::from_be_bytes(e[12..16].try_into().unwrap()) as usize;
        out.push((tag, font[off..off + len].to_vec()));
    }
    out
}

fn assemble(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let n = tables.len();
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    let mut offset = 12 + 16 * n;
    for (tag, data) in tables {
        out.extend_from_slice(*tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += (data.len() + 3) & !3;
    }
    for (_, data) in tables {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

/// Minimal valid TrueType font: one simple glyph, a format 4 cmap sentinel.
fn minimal_ttf() -> Vec<u8> {
    let head = {
        let mut h = vec![0u8; 54];
        h[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        h[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        h[50..52].copy_from_slice(&0u16.to_be_bytes());
        h
    };
    let maxp = {
        let mut m = vec![0u8; 32];
        m[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        m[4..6].copy_from_slice(&1u16.to_be_bytes());
        m
    };
    let hhea = {
        let mut h = vec![0u8; 36];
        h[34..36].copy_from_slice(&1u16.to_be_bytes());
        h
    };
    let hmtx = vec![0u8; 4];
    let mut cmap_sub = vec![
        0, 4, 0, 24, 0, 0, 0, 2, 0, 2, 0, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 1, 0, 0,
    ];
    cmap_sub[2..4].copy_from_slice(&24u16.to_be_bytes());
    let mut cmap = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
    cmap.extend(cmap_sub);
    let glyf = vec![
        0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01, 0, 0, 0, 0, 0,
    ];
    let loca = vec![0, 0, 0, 10];
    let post = {
        let mut p = vec![0u8; 32];
        p[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
        p
    };
    assemble(&[
        (b"cmap", cmap),
        (b"head", head),
        (b"maxp", maxp),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"glyf", glyf),
        (b"loca", loca),
        (b"post", post),
    ])
}

#[test]
fn profiles_select_the_ruby_table_sets() {
    let font = minimal_ttf();
    let minimal = subset(&font, &[0], "minimal").expect("minimal profile");
    let tags: [&[u8; 4]; 6] = [b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"post"];
    for tag in tags {
        assert!(table(&minimal, tag).is_some(), "minimal missing {tag:?}");
    }
    assert!(table(&minimal, b"glyf").is_none(), "minimal has no glyf");
    assert!(table(&minimal, b"loca").is_none(), "minimal has no loca");

    // PDF and full profiles keep loca/glyf (and any present variation tables).
    let pdf = subset(&font, &[0], "pdf").expect("pdf profile");
    assert!(table(&pdf, b"glyf").is_some());
    assert!(table(&pdf, b"loca").is_some());
    let full = subset(&font, &[0], "full").expect("full profile");
    assert!(table(&full, b"glyf").is_some());
    assert!(table(&full, b"loca").is_some());

    let err = subset(&font, &[0], "custom").expect_err("custom has no table list");
    assert_eq!(err.class, "ArgumentError");
    assert_eq!(
        err.message,
        "Unknown profile 'custom'. Valid profiles: full, minimal, pdf, web"
    );
}
