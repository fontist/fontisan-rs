//! W3C Incremental Font Transfer conformance and fixture tests:
//! spec examples (sparse bit sets, URL templates), patch map interpretation
//! and intersection, Table Keyed / Glyph Keyed patch round trips, the encoder
//! graph round trip and validation profile integration.

mod common;

use fontisan::audit::{Issue, audit_staged_profile};
use fontisan::ift::patch::{GlyphKeyedPatch, GlyphPatches, TableKeyedPatch, TablePatch};
use fontisan::ift::patch_map::{
    DesignSpaceSegment, IFT_TAG, IFTX_TAG, PatchFormat, PatchMap, PatchMapEntry, SubsetDefinition,
};
use fontisan::ift::sparse::{self, BranchFactor};
use fontisan::ift::url_template::{self, EntryId, UrlTemplateBuilder};
use fontisan::ift::{self, IftEncodeOptions, inspect_bytes, validate_font};
use fontisan::sfnt::Font;
use serde_json::Value;
use std::collections::BTreeSet;

/// Small committed TrueType seed (cmap maps 0x00, 0x0d, 0x20, 0x2e, 0x2026).
const SEED: &[u8] = include_bytes!("../../../fuzz/seeds/names-mac-and-windows-mixed.ttf");

fn cps(values: &[u32]) -> SubsetDefinition {
    SubsetDefinition::with_codepoints(values.iter().copied())
}

fn default_template() -> Vec<u8> {
    UrlTemplateBuilder::new()
        .literal("patch/")
        .unwrap()
        .id32()
        .build()
}

fn empty_map(tag: [u8; 4], cid: u32) -> PatchMap {
    PatchMap {
        tag,
        format: 2,
        flags: 0,
        compatibility_id: fontisan::ift::CompatibilityId::from_u32s([0, 0, 0, cid]),
        default_patch_format: PatchFormat::TableKeyedPartial,
        url_template: default_template(),
        cff_charstrings_offset: None,
        cff2_charstrings_offset: None,
        entries: vec![],
    }
}

/// Minimal sfnt writer for fixtures (alphabetical directory, zero checksums;
/// the IFT parsers do not read checksums).
fn write_sfnt(tables: &mut [([u8; 4], Vec<u8>)]) -> Vec<u8> {
    tables.sort_by_key(|(t, _)| *t);
    let n = tables.len();
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&[0u8; 6]);
    let mut offset = 12 + 16 * n;
    for (tag, data) in tables.iter() {
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += (data.len() + 3) & !3;
    }
    for (_, data) in tables.iter() {
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    out
}

fn read_tables(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let n = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let e = &bytes[12 + 16 * i..28 + 16 * i];
        let tag = [e[0], e[1], e[2], e[3]];
        let off = u32::from_be_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let len = u32::from_be_bytes([e[12], e[13], e[14], e[15]]) as usize;
        out.push((tag, bytes[off..off + len].to_vec()));
    }
    out
}

fn table<'a>(tables: &'a [([u8; 4], Vec<u8>)], tag: &[u8; 4]) -> &'a [u8] {
    &tables
        .iter()
        .find(|(t, _)| t == tag)
        .unwrap_or_else(|| panic!("missing table {:?}", String::from_utf8_lossy(tag)))
        .1
}

fn inspect_json(bytes: &[u8]) -> Value {
    serde_json::from_str(&inspect_bytes(bytes).unwrap()).unwrap()
}

fn parse_cid(hex: &str) -> fontisan::ift::CompatibilityId {
    assert_eq!(hex.len(), 32, "{hex}");
    let mut bytes = [0u8; 16];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
    }
    fontisan::ift::CompatibilityId(bytes)
}

// ---------------------------------------------------------------------------
// Spec examples
// ---------------------------------------------------------------------------

#[test]
fn spec_sparse_bit_set_examples() {
    let examples: [(&[u8], &[u32], BranchFactor); 3] = [
        (
            &[0x0E, 0x21, 0x11, 0x01, 0x04, 0x02, 0x08],
            &[2, 33, 323],
            BranchFactor::B8,
        ),
        (&[0x00], &[], BranchFactor::B2),
        (
            &[0x0D, 0x03, 0x31],
            &(0..=17).collect::<Vec<_>>(),
            BranchFactor::B4,
        ),
    ];
    for (bytes, points, branch) in examples {
        let (decoded, consumed) = sparse::decode(bytes, 0).unwrap();
        assert_eq!(consumed, bytes.len());
        let want: BTreeSet<u32> = points.iter().copied().collect();
        assert_eq!(decoded, want);
        assert_eq!(sparse::encode(&want, 0, branch).unwrap(), bytes);
    }
    // Invalid height for the branch factor.
    assert!(sparse::decode(&[((12u8) << 2) | 2, 0], 0).is_err());
}

#[test]
fn spec_url_template_examples_and_failures() {
    let cases: Vec<(Vec<u8>, EntryId, &str)> = vec![
        (
            [&[16][..], b"https://foo.bar/", &[128]].concat(),
            EntryId::Numeric(123),
            "https://foo.bar/FC",
        ),
        (
            [&[8][..], b"foo?bar=", &[128]].concat(),
            EntryId::Numeric(123),
            "foo?bar=FC",
        ),
        (
            [&[10][..], b"//foo.bar/", &[128]].concat(),
            EntryId::Numeric(0),
            "//foo.bar/00",
        ),
        (
            [&[5][..], b"/foo/", &[129, 1, b'/', 130, 1, b'/', 128]].concat(),
            EntryId::Numeric(478),
            "/foo/0/F/07F0",
        ),
        (
            [
                &[5][..],
                b"/foo/",
                &[129, 1, b'/', 130, 1, b'/', 131, 1, b'/', 128],
            ]
            .concat(),
            EntryId::Numeric(123),
            "/foo/C/F/_/FC",
        ),
        (
            [
                &[4][..],
                b"foo/",
                &[129, 1, b'/', 130, 1, b'/', 131, 1, b'/', 128],
            ]
            .concat(),
            EntryId::String(b"baz".to_vec()),
            "foo/K/N/G/C9GNK",
        ),
        (
            [
                &[4][..],
                b"foo/",
                &[129, 1, b'/', 130, 1, b'/', 131, 1, b'/', 128],
            ]
            .concat(),
            EntryId::String(b"z".to_vec()),
            "foo/8/F/_/F8",
        ),
        (
            [&[10][..], b"//foo.bar/", &[133]].concat(),
            EntryId::Numeric(14_000_000),
            "//foo.bar/1Z-A",
        ),
        (
            [&[10][..], b"//foo.bar/", &[133]].concat(),
            EntryId::Numeric(0),
            "//foo.bar/AA%3D%3D",
        ),
        (
            [&[10][..], b"//foo.bar/", &[133]].concat(),
            EntryId::Numeric(17_000_000),
            "//foo.bar/AQNmQA%3D%3D",
        ),
        (
            [&[10][..], b"//foo.bar/", &[133]].concat(),
            EntryId::String(vec![0xC3, 0xA0, 0x62, 0x63]),
            "//foo.bar/w6BiYw%3D%3D",
        ),
    ];
    for (template, id, want) in cases {
        assert_eq!(url_template::expand(&template, &id).unwrap(), want);
    }
    let failures: Vec<Vec<u8>> = vec![
        [&[4][..], b"foo/", &[150]].concat(),
        [&[4][..], b"foo/", &[0, 128]].concat(),
        [&[10][..], b"foo/", &[128]].concat(),
        [&[4][..], b"foo", &[0x85, 128]].concat(),
    ];
    for template in failures {
        assert!(url_template::expand(&template, &EntryId::Numeric(123)).is_err());
    }
}

// ---------------------------------------------------------------------------
// Patch map interpretation / intersection
// ---------------------------------------------------------------------------

#[test]
fn patch_map_roundtrip_covers_every_entry_feature() {
    let template = default_template();
    let mut map = empty_map(IFT_TAG, 1);
    map.default_patch_format = PatchFormat::TableKeyedPartial;
    map.cff_charstrings_offset = None;

    let mut e0 = PatchMapEntry::single(
        cps(&[1, 2, 3]),
        EntryId::Numeric(1),
        PatchFormat::TableKeyedPartial,
        &template,
    )
    .unwrap();
    e0.urls = vec![
        url_template::expand(&template, &EntryId::Numeric(1)).unwrap(),
        url_template::expand(&template, &EntryId::Numeric(2)).unwrap(),
    ];
    e0.url_ids = vec![EntryId::Numeric(1), EntryId::Numeric(2)];
    map.entries.push(e0);

    let mut def = cps(&[0x4E00, 0x4E01, 0x9FFF]);
    def.feature_tags.insert(*b"smcp");
    def.feature_tags.insert(*b"liga");
    def.design_space.push(DesignSpaceSegment {
        axis_tag: *b"wght",
        start: 400 << 16,
        end: 700 << 16,
    });
    let mut e1 =
        PatchMapEntry::single(def, EntryId::Numeric(3), PatchFormat::GlyphKeyed, &template)
            .unwrap();
    e1.urls = vec![url_template::expand(&template, &EntryId::Numeric(3)).unwrap()];
    e1.url_ids = vec![EntryId::Numeric(3)];
    map.entries.push(e1);

    // Child entry: disjunctive over {0,1}, with a patch format override.
    let mut e2 = PatchMapEntry::single(
        cps(&[7]),
        EntryId::Numeric(4),
        PatchFormat::GlyphKeyed,
        &template,
    )
    .unwrap();
    e2.urls = vec![url_template::expand(&template, &EntryId::Numeric(4)).unwrap()];
    e2.url_ids = vec![EntryId::Numeric(4)];
    e2.child_entries = vec![0, 1];
    e2.child_match_conjunctive = false;
    map.entries.push(e2);

    // Ignored entry with conjunctive child.
    let mut e3 = PatchMapEntry::single(
        cps(&[9]),
        EntryId::Numeric(5),
        PatchFormat::TableKeyedFull,
        &template,
    )
    .unwrap();
    e3.urls = vec![url_template::expand(&template, &EntryId::Numeric(5)).unwrap()];
    e3.url_ids = vec![EntryId::Numeric(5)];
    e3.child_entries = vec![0, 1];
    e3.child_match_conjunctive = true;
    e3.ignored = true;
    map.entries.push(e3);

    let bytes = map.encode().unwrap();
    let parsed = PatchMap::parse(IFT_TAG, &bytes).unwrap();
    assert_eq!(parsed, map);
    assert_eq!(parsed.entries[0].urls.len(), 2);
    assert_eq!(parsed.entries[1].subset_definition.feature_tags.len(), 2);
    assert_eq!(parsed.entries[1].subset_definition.design_space.len(), 1);
    assert_eq!(parsed.entries[1].patch_format, PatchFormat::GlyphKeyed);

    // Remove Entries from a Patch Map: mark the first URL ignored.
    let mut removed = parsed.clone();
    assert!(removed.mark_ignored_by_url(&parsed.entries[0].urls[0]));
    let reparsed = PatchMap::parse(IFT_TAG, &removed.encode().unwrap()).unwrap();
    assert!(reparsed.entries[0].ignored);
    assert!(!reparsed.entries[1].ignored);
    // A preload (second) URL is not the primary key for removal.
    let mut removed2 = parsed.clone();
    assert!(!removed2.mark_ignored_by_url(&parsed.entries[0].urls[1]));
}

#[test]
fn check_entry_intersection_matches_the_spec_table() {
    let template = default_template();
    let mut map = empty_map(IFT_TAG, 1);
    fn add(map: &mut PatchMap, template: &[u8], def: SubsetDefinition, id: u32) {
        let mut e = PatchMapEntry::single(
            def,
            EntryId::Numeric(id),
            PatchFormat::TableKeyedPartial,
            template,
        )
        .unwrap();
        e.urls = vec![url_template::expand(template, &EntryId::Numeric(id)).unwrap()];
        e.url_ids = vec![EntryId::Numeric(id)];
        map.entries.push(e);
    }
    add(&mut map, &template, cps(&[1, 2, 3]), 1); // 0
    add(&mut map, &template, cps(&[4, 5, 6]), 2); // 1
    let mut with_feature = cps(&[1, 2, 3]);
    with_feature.feature_tags.insert(*b"smcp");
    add(&mut map, &template, with_feature, 3); // 2
    add(&mut map, &template, cps(&[1, 2, 3]), 4); // 3: child {1}, disjunctive
    map.entries[3].child_entries = vec![1];
    add(&mut map, &template, SubsetDefinition::default(), 5); // 4: children {0,1}, conjunctive
    map.entries[4].child_entries = vec![0, 1];
    map.entries[4].child_match_conjunctive = true;

    assert_eq!(map.matching_entries(&cps(&[2])), vec![0]);
    assert_eq!(map.matching_entries(&cps(&[2, 6])), vec![0, 1, 3, 4]);
    // Empty target: non-empty entry sets do not intersect, so even the
    // empty-definition entry 4 fails through its conjunctive children.
    assert!(
        map.matching_entries(&SubsetDefinition::default())
            .is_empty()
    );
    // Feature tag target intersects entry 2 and its wildcard-needing entries.
    let mut feature_target = cps(&[2]);
    feature_target.feature_tags.insert(*b"smcp");
    assert_eq!(map.matching_entries(&feature_target), vec![0, 2]);
}

#[test]
fn patch_map_rejects_malformed_tables() {
    let valid = empty_map(IFT_TAG, 1).encode().unwrap();
    assert!(PatchMap::parse(IFT_TAG, &valid).is_ok());
    let mut bad = valid.clone();
    bad[0] = 1; // format 1 was removed
    assert!(PatchMap::parse(IFT_TAG, &bad).is_err());
    let mut bad = valid.clone();
    bad[4] = 0b100; // unknown flag bit
    assert!(PatchMap::parse(IFT_TAG, &bad).is_err());
    let mut bad = valid.clone();
    bad[21] = 9; // invalid defaultPatchFormat
    assert!(PatchMap::parse(IFT_TAG, &bad).is_err());
    assert!(PatchMap::parse(IFT_TAG, &valid[..20]).is_err());

    // Entry bit 7 reserved.
    let mut map = empty_map(IFT_TAG, 1);
    map.entries.push(
        PatchMapEntry::single(
            cps(&[1]),
            EntryId::Numeric(1),
            PatchFormat::TableKeyedPartial,
            &map.url_template.clone(),
        )
        .unwrap(),
    );
    let mut bytes = map.encode().unwrap();
    let entries_off = u32::from_be_bytes([bytes[25], bytes[26], bytes[27], bytes[28]]) as usize;
    bytes[entries_off] |= 0x80;
    assert!(PatchMap::parse(IFT_TAG, &bytes).is_err());
}

// ---------------------------------------------------------------------------
// Patch formats
// ---------------------------------------------------------------------------

#[test]
fn table_keyed_patch_roundtrip_and_validation() {
    let mut head = vec![0u8; 54];
    head[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    let mut target_head = head.clone();
    target_head[12..14].copy_from_slice(&7u16.to_be_bytes());
    let base_tables = vec![
        (*b"IFT ", vec![0; 4]),
        (*b"head", head),
        (*b"glyf", b"base-glyph-data".repeat(8)),
        (*b"name", vec![1, 2, 3, 4]),
    ];
    let target_tables = vec![
        (*b"IFT ", vec![0; 4]),
        (*b"head", target_head),
        (
            *b"glyf",
            b"base-glyph-data"
                .repeat(8)
                .into_iter()
                .chain(*b"added")
                .collect::<Vec<u8>>(),
        ),
        (*b"cmap", vec![9, 9, 9]),
    ];
    let cid = fontisan::ift::CompatibilityId::from_u32s([0, 0, 0, 7]);
    let patch = TableKeyedPatch::diff(cid, &base_tables, &target_tables, 5).unwrap();
    let bytes = patch.encode().unwrap();
    let parsed = TableKeyedPatch::parse(&bytes).unwrap();
    assert_eq!(parsed, patch);
    assert!(
        patch
            .patches
            .iter()
            .any(|p| p.tag == *b"glyf" && p.flags == 0)
    );
    assert!(
        patch
            .patches
            .iter()
            .any(|p| p.tag == *b"cmap" && p.flags == TablePatch::REPLACE_TABLE)
    );
    assert!(
        patch
            .patches
            .iter()
            .any(|p| p.tag == *b"name" && p.flags == TablePatch::DROP_TABLE)
    );
    // head differs in a non-checksum field, so it is a delta patch.
    assert!(
        patch
            .patches
            .iter()
            .any(|p| p.tag == *b"head" && p.flags == 0)
    );

    let base_font = write_sfnt(&mut base_tables.clone());
    let applied = parsed.apply(&base_font, &cid).unwrap();
    let applied_tables = read_tables(&applied);
    for (tag, data) in &target_tables {
        let got = table(&applied_tables, tag);
        if tag == b"head" {
            // The writer recomputes head.checkSumAdjustment.
            assert_eq!(&got[..8], &data[..8]);
            assert_eq!(&got[12..], &data[12..]);
            continue;
        }
        assert_eq!(got, &data[..], "{:?}", String::from_utf8_lossy(tag));
    }
    // Wrong compatibility ID fails.
    let wrong = fontisan::ift::CompatibilityId::from_u32s([0, 0, 0, 8]);
    assert!(parsed.apply(&base_font, &wrong).is_err());
    // Base without IFT/IFTX fails.
    let mut no_ift = base_tables.clone();
    no_ift.retain(|(t, _)| t != b"IFT ");
    let no_ift_font = write_sfnt(&mut no_ift);
    assert!(parsed.apply(&no_ift_font, &cid).is_err());
}

fn glyph_slices(tables: &[([u8; 4], Vec<u8>)]) -> (Vec<Vec<u8>>, bool, u16) {
    let head = table(tables, b"head");
    let maxp = table(tables, b"maxp");
    let loca = table(tables, b"loca");
    let glyf = table(tables, b"glyf");
    let long = i16::from_be_bytes([head[50], head[51]]) != 0;
    let num_glyphs = u16::from_be_bytes([maxp[4], maxp[5]]);
    let mut offsets = Vec::new();
    for i in 0..=num_glyphs as usize {
        let off = if long {
            u32::from_be_bytes(loca[i * 4..i * 4 + 4].try_into().unwrap()) as usize
        } else {
            u16::from_be_bytes(loca[i * 2..i * 2 + 2].try_into().unwrap()) as usize * 2
        };
        offsets.push(off);
    }
    let slices = (0..num_glyphs as usize)
        .map(|i| glyf[offsets[i]..offsets[i + 1]].to_vec())
        .collect();
    (slices, long, num_glyphs)
}

fn build_glyf_loca(slices: &[Vec<u8>], long: bool) -> (Vec<u8>, Vec<u8>) {
    let mut glyf = Vec::new();
    let mut offsets = vec![0u32];
    for slice in slices {
        glyf.extend_from_slice(slice);
        if glyf.len() % 2 == 1 {
            glyf.push(0);
        }
        offsets.push(glyf.len() as u32);
    }
    let mut loca = Vec::new();
    for off in offsets {
        if long {
            loca.extend_from_slice(&off.to_be_bytes());
        } else {
            loca.extend_from_slice(&((off / 2) as u16).to_be_bytes());
        }
    }
    (glyf, loca)
}

struct GlyphKeyedFixture {
    base_font: Vec<u8>,
    tables: Vec<([u8; 4], Vec<u8>)>,
    cid: fontisan::ift::CompatibilityId,
    url: String,
    patch: GlyphKeyedPatch,
}

fn glyph_keyed_fixture() -> GlyphKeyedFixture {
    let mut tables = read_tables(SEED);
    let (original_slices, long, _num_glyphs) = glyph_slices(&tables);
    // Empty glyph 4 (0x2e) in the base, supply it via the patch.
    let mut base_slices = original_slices.clone();
    let target_slice = base_slices[4].clone();
    base_slices[4].clear();
    let (glyf, loca) = build_glyf_loca(&base_slices, long);
    for (t, d) in tables.iter_mut() {
        if *t == *b"glyf" {
            *d = glyf.clone();
        }
        if *t == *b"loca" {
            *d = loca.clone();
        }
    }
    let cid = fontisan::ift::CompatibilityId::from_u32s([0, 0, 0, 11]);
    let template = [&[6][..], b"patch/", &[128]].concat();
    let mut map = empty_map(IFT_TAG, 0);
    map.compatibility_id = cid;
    map.url_template = template.clone();
    let mut entry = PatchMapEntry::single(
        cps(&[0x2e]),
        EntryId::Numeric(1),
        PatchFormat::GlyphKeyed,
        &template,
    )
    .unwrap();
    let url = url_template::expand(&template, &EntryId::Numeric(1)).unwrap();
    entry.urls = vec![url.clone()];
    entry.url_ids = vec![EntryId::Numeric(1)];
    map.entries.push(entry);
    tables.push((IFT_TAG, map.encode().unwrap()));
    let base_font = write_sfnt(&mut tables);
    let patch = GlyphKeyedPatch {
        wide_glyph_ids: false,
        compatibility_id: cid,
        max_uncompressed_length: 0,
        glyph_patches: GlyphPatches {
            glyph_ids: vec![4],
            tables: vec![*b"glyf"],
            data: vec![vec![target_slice]],
        },
    };
    GlyphKeyedFixture {
        base_font,
        tables,
        cid,
        url,
        patch,
    }
}

#[test]
fn glyph_keyed_patch_applies_to_glyf_and_updates_loca_and_patch_map() {
    let GlyphKeyedFixture {
        base_font,
        cid,
        url,
        patch,
        ..
    } = glyph_keyed_fixture();
    let original_tables = read_tables(SEED);
    let bytes = patch.encode(5).unwrap();
    let parsed = GlyphKeyedPatch::parse(&bytes).unwrap();
    assert_eq!(parsed.glyph_patches, patch.glyph_patches);

    let applied = parsed.apply(&base_font, &url, &cid).unwrap();
    let applied_tables = read_tables(&applied);
    // Restored glyf and loca are byte-identical to the original subset tables.
    assert_eq!(
        table(&applied_tables, b"glyf"),
        table(&original_tables, b"glyf")
    );
    assert_eq!(
        table(&applied_tables, b"loca"),
        table(&original_tables, b"loca")
    );
    // The applied entry is marked ignored in the copied IFT table.
    let map = PatchMap::parse(IFT_TAG, table(&applied_tables, b"IFT ")).unwrap();
    assert_eq!(map.compatibility_id, cid);
    assert!(map.entries[0].ignored);
    // Other tables are copied unmodified.
    assert_eq!(
        table(&applied_tables, b"cmap"),
        table(&original_tables, b"cmap")
    );
    // Wrong compatibility id / wrong URL base errors.
    let wrong = fontisan::ift::CompatibilityId::from_u32s([0, 0, 0, 12]);
    assert!(parsed.apply(&base_font, &url, &wrong).is_err());
    // A glyph id beyond numGlyphs is rejected.
    let bad = GlyphKeyedPatch {
        wide_glyph_ids: false,
        compatibility_id: cid,
        max_uncompressed_length: 0,
        glyph_patches: GlyphPatches {
            glyph_ids: vec![99],
            tables: vec![*b"glyf"],
            data: vec![vec![vec![1, 2]]],
        },
    };
    let bad_bytes = bad.encode(5).unwrap();
    let parsed_bad = GlyphKeyedPatch::parse(&bad_bytes).unwrap();
    assert!(parsed_bad.apply(&base_font, &url, &cid).is_err());
}

#[test]
fn glyph_keyed_patch_ignores_unsupported_tables() {
    let GlyphKeyedFixture {
        base_font,
        tables: base_tables,
        cid,
        url,
        ..
    } = glyph_keyed_fixture();
    let original_name = table(&base_tables, b"name").to_vec();
    let patch = GlyphKeyedPatch {
        wide_glyph_ids: false,
        compatibility_id: cid,
        max_uncompressed_length: 0,
        glyph_patches: GlyphPatches {
            glyph_ids: vec![4],
            tables: vec![*b"name"],
            data: vec![vec![vec![9, 9, 9]]],
        },
    };
    let parsed = GlyphKeyedPatch::parse(&patch.encode(5).unwrap()).unwrap();
    let applied = parsed.apply(&base_font, &url, &cid).unwrap();
    let applied_tables = read_tables(&applied);
    assert_eq!(table(&applied_tables, b"name"), &original_name[..]);
}

// ---------------------------------------------------------------------------
// Inspection & validation
// ---------------------------------------------------------------------------

#[test]
fn inspect_and_validate_report_ift_tables() {
    let mut tables = read_tables(SEED);
    tables.push((IFT_TAG, empty_map(IFT_TAG, 1).encode().unwrap()));
    tables.push((IFTX_TAG, empty_map(IFTX_TAG, 2).encode().unwrap()));
    let font = write_sfnt(&mut tables);
    let json = inspect_json(&font);
    assert_eq!(json["incremental"], true);
    assert_eq!(json["valid"], true);
    assert_eq!(json["tables"].as_array().unwrap().len(), 2);
    assert_eq!(json["tables"][0]["tag"], "IFT ");
    assert_eq!(
        json["tables"][0]["compatibility_id"],
        "00000000000000000000000000000001"
    );
    assert_eq!(json["tables"][1]["tag"], "IFTX");

    let loaded = Font::from_bytes(&font).unwrap();
    assert!(validate_font(&loaded).is_empty());
    let reports = audit_staged_profile(&font, "ift.ttf", Some("strict")).unwrap();
    let issues = reports[0].validation_issues.as_ref().unwrap();
    assert!(
        !issues
            .iter()
            .any(|i| i.location.as_deref().is_some_and(|l| l.starts_with("ift."))),
        "{issues:#?}"
    );

    // Malformed IFT is reported by inspect and the strict profile without failing.
    let mut bad_tables = read_tables(SEED);
    bad_tables.push((IFT_TAG, vec![2, 0, 0, 1]));
    let bad = write_sfnt(&mut bad_tables);
    let json = inspect_json(&bad);
    assert_eq!(json["incremental"], true);
    assert_eq!(json["valid"], false);
    assert_eq!(json["tables"][0]["valid"], false);
    let issues = inspect_json(&bad)["issues"].as_array().unwrap().clone();
    assert!(issues.iter().any(|i| i["kind"] == "parse"));
    let reports = audit_staged_profile(&bad, "ift.ttf", Some("strict")).unwrap();
    let issues: &Vec<Issue> = reports[0].validation_issues.as_ref().unwrap();
    assert!(
        issues
            .iter()
            .any(|i| i.category == "strict_spec" && i.location.as_deref() == Some("ift.patch_map")),
        "{issues:#?}"
    );
    // The opt-in `ift` check code is registered.
    let font = Font::from_bytes(&bad).unwrap();
    let check = fontisan::audit::check_by_code("ift").unwrap();
    let issues = check(&font).unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].category, "ift");
    assert_eq!(issues[0].location.as_deref(), Some("ift.parse"));
}

#[test]
fn inspect_handles_non_incremental_font() {
    let json = inspect_json(SEED);
    assert_eq!(json["incremental"], false);
    assert_eq!(json["valid"], true);
    assert!(json["issues"].as_array().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// Encoder round trip
// ---------------------------------------------------------------------------

fn patch_from<'a>(
    enc: &'a ift::IftEncoding,
    source: &[u32],
    target: &[u32],
) -> &'a ift::IftPatchFile {
    let source: BTreeSet<u32> = source.iter().copied().collect();
    let target: BTreeSet<u32> = target.iter().copied().collect();
    enc.patches
        .iter()
        .find(|p| {
            p.source_definition.codepoints == source && p.target_definition.codepoints == target
        })
        .expect("patch edge exists")
}

fn apply_patch_file(font: &[u8], p: &ift::IftPatchFile) -> Vec<u8> {
    ift::apply_patch(font, &p.bytes, &p.url, p.format, &p.compatibility_id).unwrap()
}

#[test]
fn encoder_roundtrip_over_the_seed_font() {
    let base = [0x20u32];
    let segments = vec![vec![0x2eu32], vec![0x2026u32]];
    let enc = ift::encode(SEED, &base, &segments, &IftEncodeOptions::default()).unwrap();
    assert!(!enc.initial_font.is_empty());
    // base, base+seg1, base+seg2, base+seg1+seg2 => 4 edges.
    assert_eq!(enc.patches.len(), 4);

    let json = inspect_json(&enc.initial_font);
    assert_eq!(json["incremental"], true);
    assert_eq!(json["valid"], true);
    let entries = json["tables"][0]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["format_name"], "table-keyed-partial");
    assert_eq!(
        entries[0]["codepoint_ranges"],
        serde_json::json!([[0x2e, 0x2e]])
    );
    assert_eq!(
        entries[1]["codepoint_ranges"],
        serde_json::json!([[0x2026, 0x2026]])
    );

    // Strict profile: no IFT issues on the initial font.
    let reports = audit_staged_profile(&enc.initial_font, "ift.ttf", Some("strict")).unwrap();
    let issues = reports[0].validation_issues.as_ref().unwrap();
    assert!(
        !issues
            .iter()
            .any(|i| i.location.as_deref().is_some_and(|l| l.starts_with("ift."))),
        "{issues:#?}"
    );

    let a = [0x20u32, 0x2e];
    let b = [0x20u32, 0x2026];
    let ab = [0x20u32, 0x2eu32, 0x2026];
    let p_0_a = patch_from(&enc, &base, &a);
    let p_0_b = patch_from(&enc, &base, &b);
    let p_a_ab = patch_from(&enc, &a, &ab);
    let p_b_ab = patch_from(&enc, &b, &ab);
    assert!(p_0_a.url.starts_with("ift/") && p_0_a.url.ends_with(".ift_tk"));
    assert_eq!(p_0_a.id, EntryId::Numeric(1));
    // The root patch URLs are the ones listed in the initial font's IFT table.
    let listed: Vec<String> = entries
        .iter()
        .map(|e| e["urls"][0].as_str().unwrap().to_string())
        .collect();
    assert!(listed.contains(&p_0_a.url));
    assert!(listed.contains(&p_0_b.url));

    // Apply both paths to the fully covered definition; both orders end at
    // the same font (spec §7 requirement 2: consistent encoding).
    let path1 = {
        let step1 = apply_patch_file(&enc.initial_font, p_0_a);
        apply_patch_file(&step1, p_a_ab)
    };
    let path2 = {
        let step1 = apply_patch_file(&enc.initial_font, p_0_b);
        apply_patch_file(&step1, p_b_ab)
    };
    assert_eq!(path1, path2, "both patch orders must produce the same font");
    let json = inspect_json(&path1);
    assert_eq!(json["valid"], true);
    assert_eq!(json["tables"][0]["entry_count"], 0);
    let font = Font::from_bytes(&path1).unwrap();
    let cmap: BTreeSet<u32> = font
        .cmap()
        .unwrap()
        .unwrap()
        .mappings()
        .into_iter()
        .map(|(cp, _)| cp)
        .collect();
    assert!(cmap.contains(&0x20) && cmap.contains(&0x2e) && cmap.contains(&0x2026));

    // The applied patch replaces the IFT table's compatibility ID, so the
    // same patch no longer applies against the extended font's current map.
    let step1 = apply_patch_file(&enc.initial_font, p_0_a);
    let step1_json = inspect_json(&step1);
    let cid_hex = step1_json["tables"][0]["compatibility_id"]
        .as_str()
        .unwrap();
    let step1_cid = parse_cid(cid_hex);
    assert_ne!(step1_cid.0, p_0_a.compatibility_id.0);
    assert!(
        ift::apply_patch(&step1, &p_0_a.bytes, &p_0_a.url, p_0_a.format, &step1_cid).is_err(),
        "stale patch must not apply to a new compatibility ID"
    );
}

#[test]
fn encoder_handles_empty_base_and_bad_arguments() {
    // Empty base subset is allowed: the initial font keeps glyph 0.
    let enc = ift::encode(SEED, &[], &[vec![0x2eu32]], &IftEncodeOptions::default()).unwrap();
    assert!(!enc.initial_font.is_empty());
    assert_eq!(enc.patches.len(), 1);

    // Empty segment rejected.
    let err = ift::encode(SEED, &[0x20], &[vec![]], &IftEncodeOptions::default()).unwrap_err();
    assert_eq!(err.class, "ArgumentError");

    // Glyph keyed encoding is not produced.
    let options = IftEncodeOptions {
        patch_format: PatchFormat::GlyphKeyed,
        ..IftEncodeOptions::default()
    };
    let err = ift::encode(SEED, &[0x20], &[vec![0x2e]], &options).unwrap_err();
    assert_eq!(err.class, "ArgumentError");
    let options = IftEncodeOptions {
        brotli_quality: 12,
        ..IftEncodeOptions::default()
    };
    assert!(ift::encode(SEED, &[0x20], &[vec![0x2e]], &options).is_err());

    // Too many nodes.
    let options = IftEncodeOptions {
        max_nodes: 2,
        ..IftEncodeOptions::default()
    };
    let err = ift::encode(SEED, &[0x20], &[vec![0x2e], vec![0x2026]], &options).unwrap_err();
    assert_eq!(err.class, "ArgumentError");

    // A URL template without an ID substitution yields duplicate URLs.
    let options = IftEncodeOptions {
        url_template: Some(UrlTemplateBuilder::new().literal("patch/").unwrap().build()),
        ..IftEncodeOptions::default()
    };
    let err = ift::encode(SEED, &[0x20], &[vec![0x2e], vec![0x2026]], &options).unwrap_err();
    assert_eq!(err.class, "ArgumentError");
}

#[test]
fn encoder_accepts_full_invalidation_table_keyed_format() {
    let options = IftEncodeOptions {
        patch_format: PatchFormat::TableKeyedFull,
        ..IftEncodeOptions::default()
    };
    let enc = ift::encode(SEED, &[0x20], &[vec![0x2eu32]], &options).unwrap();
    let json = inspect_json(&enc.initial_font);
    assert_eq!(
        json["tables"][0]["entries"][0]["format_name"],
        "table-keyed-full"
    );
    let list: Vec<u32> = json["tables"][0]["entries"][0]["codepoint_ranges"][0]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as u32)
        .collect();
    assert_eq!(list, vec![0x2e, 0x2e]);
    let applied = apply_patch_file(&enc.initial_font, &enc.patches[0]);
    let json = inspect_json(&applied);
    assert_eq!(json["valid"], true);
}

#[test]
fn corpus_font_encode_and_apply_roundtrip() {
    let Some(corpus) = common::corpus() else {
        return;
    };
    let path = [
        "fonts/SourceSans3-Regular.ttf",
        "fonts/NotoSans-Regular.ttf",
    ]
    .iter()
    .map(|p| corpus.join(p))
    .find(|p| p.exists())
    .expect("a regular TTF in the corpus");
    let bytes = std::fs::read(&path).unwrap();
    let options = IftEncodeOptions {
        brotli_quality: 3,
        ..IftEncodeOptions::default()
    };
    let enc = ift::encode(
        &bytes,
        &[0x41, 0x42],
        &[vec![0x43, 0x44], vec![0x45, 0x46]],
        &options,
    )
    .unwrap();
    assert!(!enc.initial_font.is_empty());
    assert!(!enc.patches.is_empty());
    let json = inspect_json(&enc.initial_font);
    assert_eq!(json["valid"], true, "{}", json["issues"]);
    // Apply every root patch independently.
    let initial_cps: BTreeSet<u32> = enc.initial_definition.codepoints.clone();
    let mut root_patches = 0;
    for p in &enc.patches {
        if p.source_definition.codepoints == initial_cps {
            root_patches += 1;
            let extended = apply_patch_file(&enc.initial_font, p);
            let json = inspect_json(&extended);
            assert_eq!(json["valid"], true, "{}", json["issues"]);
            let font = Font::from_bytes(&extended).unwrap();
            let cmap: BTreeSet<u32> = font
                .cmap()
                .unwrap()
                .unwrap()
                .mappings()
                .into_iter()
                .map(|(cp, _)| cp)
                .collect();
            for cp in &p.target_definition.codepoints {
                assert!(cmap.contains(cp), "extended font must map {cp:#x}");
            }
        }
    }
    assert_eq!(root_patches, 2);
}

#[test]
fn corpus_cff_fonts_are_rejected_by_the_encoder_with_a_clear_error() {
    let Some(corpus) = common::corpus() else {
        return;
    };
    let path = corpus.join("fonts/SourceSans3-Regular.otf");
    if !path.exists() {
        return;
    }
    let bytes = std::fs::read(&path).unwrap();
    let err =
        ift::encode(&bytes, &[0x41], &[vec![0x42]], &IftEncodeOptions::default()).unwrap_err();
    assert_eq!(err.class, "ArgumentError");
    assert!(err.message.contains("CFF"), "{}", err.message);
}
