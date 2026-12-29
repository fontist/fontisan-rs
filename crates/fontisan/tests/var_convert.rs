//! Variation-preserving conversion through the public API: variable TTF ->
//! OTF/CFF2 and variable CFF2 -> TTF, plus static-format non-regression.
mod common;

use common::{corpus, font_path, sha_hex};
use fontisan::convert::{SourceType, Target, convert};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const TIMESTAMP: i64 = 1_735_689_600;

fn goldens_dir() -> Option<PathBuf> {
    std::env::var_os("FONTISAN_CONVERT_GOLDENS")
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
}

fn check_golden(font_name: &str, target: &str, output: &[u8]) {
    let Some(dir) = goldens_dir() else {
        return;
    };
    let path = dir.join(format!("{font_name}.json"));
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let document: Value = serde_json::from_str(&text).expect("golden JSON");
    let key = format!("format:{target}");
    let case = &document["cases"][key.as_str()];
    assert_eq!(case["class"], "exact", "{font_name} {key} golden class");
    assert_eq!(
        sha_hex(output),
        case["output"]["sha256"].as_str().expect("golden sha256"),
        "{font_name} {key} matches Ruby golden"
    );
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn sfnt_tables(sfnt: &[u8]) -> BTreeMap<[u8; 4], Vec<u8>> {
    let be16 = |at: usize| u16::from_be_bytes([sfnt[at], sfnt[at + 1]]) as usize;
    let be32 = |at: usize| u32::from_be_bytes(sfnt[at..at + 4].try_into().unwrap()) as usize;
    let count = be16(4);
    let mut tables = BTreeMap::new();
    for index in 0..count {
        let entry = 12 + 16 * index;
        let tag = [
            sfnt[entry],
            sfnt[entry + 1],
            sfnt[entry + 2],
            sfnt[entry + 3],
        ];
        let offset = be32(entry + 8);
        let length = be32(entry + 12);
        tables.insert(tag, sfnt[offset..offset + length].to_vec());
    }
    tables
}

fn table<'a>(tables: &'a BTreeMap<[u8; 4], Vec<u8>>, tag: &[u8; 4]) -> &'a [u8] {
    tables
        .get(tag)
        .map(Vec::as_slice)
        .unwrap_or_else(|| panic!("missing table {}", String::from_utf8_lossy(tag)))
}

fn be_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

fn be_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn num_glyphs(maxp: &[u8]) -> usize {
    usize::from(be_u16(maxp, 4))
}

fn advances(hhea: &[u8], hmtx: &[u8], num_glyphs: usize) -> Vec<u16> {
    let metrics_count = usize::from(be_u16(hhea, 34)).min(num_glyphs);
    let mut result = Vec::with_capacity(num_glyphs);
    for index in 0..metrics_count {
        result.push(be_u16(hmtx, index * 4));
    }
    let last = result.last().copied().unwrap_or(0);
    while result.len() < num_glyphs {
        result.push(last);
    }
    result
}

#[test]
fn variable_ttf_to_otf_preserves_variation_tables() {
    let Some(corpus) = corpus() else {
        return;
    };
    let input = read(&font_path(&corpus, "SourceSans3VF-Upright.ttf"));
    let output = convert(&input, Target::Otf, SourceType::Ttc, TIMESTAMP)
        .expect("variable TTF -> OTF conversion");
    check_golden("source-sans-3-vf-upright-ttf", "otf", &output);

    let source = sfnt_tables(&input);
    let result = sfnt_tables(&output);
    assert!(result.contains_key(b"CFF2"));
    for absent in [b"glyf", b"loca", b"gvar", b"cvar"] {
        assert!(!result.contains_key(absent), "drop {absent:?}");
    }
    for copied in [
        b"fvar", b"avar", b"STAT", b"HVAR", b"MVAR", b"hmtx", b"hhea",
    ] {
        assert_eq!(
            table(&result, copied),
            table(&source, copied),
            "table {:?} copied unchanged",
            String::from_utf8_lossy(copied)
        );
    }
    let maxp = table(&result, b"maxp");
    assert_eq!(be_u32(maxp, 0), 0x0000_5000);
    assert_eq!(num_glyphs(maxp), num_glyphs(table(&source, b"maxp")));
    let head = table(&result, b"head");
    assert_eq!(be_u16(head, 50), 0);
    assert_eq!(head[18..20], table(&source, b"head")[18..20]);
}

#[test]
fn variable_cff2_to_ttf_preserves_variation_and_advances() {
    let Some(corpus) = corpus() else {
        return;
    };
    let input = read(&font_path(&corpus, "SourceSans3VF-Upright.otf"));
    let output = convert(&input, Target::Ttf, SourceType::Ttc, TIMESTAMP)
        .expect("variable CFF2 -> TTF conversion");
    check_golden("source-sans-3-vf-upright-cff2", "ttf", &output);

    let source = sfnt_tables(&input);
    let result = sfnt_tables(&output);
    assert!(!result.contains_key(b"CFF2"));
    assert!(result.contains_key(b"glyf"));
    assert!(result.contains_key(b"loca"));
    assert!(result.contains_key(b"gvar"));
    for copied in [b"fvar", b"avar", b"STAT", b"HVAR", b"MVAR"] {
        assert_eq!(
            table(&result, copied),
            table(&source, copied),
            "table {:?} copied unchanged",
            String::from_utf8_lossy(copied)
        );
    }
    let maxp = table(&result, b"maxp");
    assert_eq!(be_u32(maxp, 0), 0x0001_0000);
    let glyph_count = num_glyphs(maxp);
    assert_eq!(glyph_count, num_glyphs(table(&source, b"maxp")));
    let head = table(&result, b"head");
    assert_eq!(be_u16(head, 50), 1);
    assert_eq!(
        advances(
            table(&result, b"hhea"),
            table(&result, b"hmtx"),
            glyph_count
        ),
        advances(
            table(&source, b"hhea"),
            table(&source, b"hmtx"),
            glyph_count
        ),
        "advance widths preserved through hmtx rebuild"
    );
    let gvar = table(&result, b"gvar");
    assert_eq!(be_u16(gvar, 0), 1);
    assert_eq!(be_u16(gvar, 4), be_u16(table(&result, b"fvar"), 8));
    assert_eq!(usize::from(be_u16(gvar, 12)), glyph_count);
}

#[test]
fn variable_ttf_without_hvar_synthesizes_it_from_phantom_points() {
    let Some(corpus) = corpus() else {
        return;
    };
    let input = read(&font_path(&corpus, "MonaSansVF[wdth,wght,opsz,ital].ttf"));
    let output = convert(&input, Target::Otf, SourceType::Ttc, TIMESTAMP)
        .expect("Mona Sans variable TTF -> OTF conversion");
    check_golden("mona-sans-vf-all-axes", "otf", &output);

    let source = sfnt_tables(&input);
    let result = sfnt_tables(&output);
    assert!(!source.contains_key(b"HVAR"), "source has no HVAR");
    let hvar = table(&result, b"HVAR");
    assert_eq!(&hvar[0..4], &[0, 1, 0, 0]);
    assert_eq!(be_u32(hvar, 4), 20);
    let store = &hvar[20..];
    assert_eq!(be_u16(store, 0), 1);
    let region_list_offset = be_u32(store, 2) as usize;
    assert_eq!(be_u16(store, 6), 1);
    let item_data_offset = be_u32(store, 8) as usize;
    let region_list = &store[region_list_offset..];
    assert_eq!(be_u16(region_list, 0), 4, "four axes");
    let region_count = usize::from(be_u16(region_list, 2));
    assert!(region_count > 0);
    let item_data = &store[item_data_offset..];
    assert_eq!(
        usize::from(be_u16(item_data, 0)),
        num_glyphs(table(&result, b"maxp"))
    );
    assert_eq!(usize::from(be_u16(item_data, 4)), region_count);
    for copied in [b"fvar", b"avar", b"STAT", b"hmtx", b"hhea"] {
        assert_eq!(table(&result, copied), table(&source, copied));
    }
    assert_eq!(be_u16(table(&result, b"head"), 50), 0);
}

#[test]
fn static_conversions_keep_their_static_outline_format() {
    let Some(corpus) = corpus() else {
        return;
    };

    let ttf_input = read(&font_path(&corpus, "SourceSans3-Regular.ttf"));
    let otf = convert(&ttf_input, Target::Otf, SourceType::Ttc, TIMESTAMP)
        .expect("static TTF -> OTF conversion");
    check_golden("source-sans-3-regular-ttf", "otf", &otf);
    let otf_tables = sfnt_tables(&otf);
    assert!(otf_tables.contains_key(b"CFF "));
    assert!(!otf_tables.contains_key(b"CFF2"));
    for absent in [b"glyf", b"loca", b"fvar", b"gvar", b"HVAR"] {
        assert!(
            !otf_tables.contains_key(absent),
            "static OTF has no {absent:?}"
        );
    }

    let otf_input = read(&font_path(&corpus, "SourceSans3-Regular.otf"));
    let ttf = convert(&otf_input, Target::Ttf, SourceType::Ttc, TIMESTAMP)
        .expect("static OTF -> TTF conversion");
    check_golden("source-sans-3-regular-otf", "ttf", &ttf);
    let ttf_tables = sfnt_tables(&ttf);
    assert!(ttf_tables.contains_key(b"glyf"));
    assert!(ttf_tables.contains_key(b"loca"));
    for absent in [b"CFF ", b"CFF2", b"fvar", b"gvar", b"HVAR"] {
        assert!(
            !ttf_tables.contains_key(absent),
            "static TTF has no {absent:?}"
        );
    }
}
