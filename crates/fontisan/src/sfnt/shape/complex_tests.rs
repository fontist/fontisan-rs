//! Synthetic-font tests for the complex-script text shaping paths: Arabic
//! joining masks and lam-alef, mark reordering, Indic reordering and AAT
//! `morx` processing. These run on every platform (no system fonts needed).

use super::super::testing;
use super::*;
use crate::sfnt::{Font, ShapeContext};

/// The built-in base face's glyph id for a donor character.
fn base_gid(c: char) -> u16 {
    let cp = c as u32;
    if (0x20..=0x7E).contains(&cp) {
        (1 + cp - 0x20) as u16
    } else if (0xFB00..=0xFB04).contains(&cp) {
        (1 + 95 + (cp - 0xFB00)) as u16
    } else {
        0
    }
}

fn cov1(glyphs: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(1u16.to_be_bytes());
    out.extend((glyphs.len() as u16).to_be_bytes());
    for &g in glyphs {
        out.extend(g.to_be_bytes());
    }
    out
}

/// A GSUB single substitution lookup (type 1, format 2) for `mapping`
/// (input glyph -> substitute glyph).
fn single_lookup(mapping: &[(u16, u16)]) -> Vec<u8> {
    let mut sorted = mapping.to_vec();
    sorted.sort_by_key(|&(input, _)| input);
    let cov = cov1(&sorted.iter().map(|&(i, _)| i).collect::<Vec<_>>());
    let mut sub = Vec::new();
    sub.extend(2u16.to_be_bytes()); // format 2
    let cov_off_pos = sub.len();
    sub.extend(0u16.to_be_bytes());
    sub.extend((sorted.len() as u16).to_be_bytes());
    for &(_, out) in &sorted {
        sub.extend(out.to_be_bytes());
    }
    let cov_off = sub.len() as u16;
    sub[cov_off_pos..cov_off_pos + 2].copy_from_slice(&cov_off.to_be_bytes());
    sub.extend(cov);
    let mut lookup = Vec::new();
    lookup.extend(1u16.to_be_bytes()); // type 1
    lookup.extend(0u16.to_be_bytes()); // flags
    lookup.extend(1u16.to_be_bytes()); // subtable count
    lookup.extend(8u16.to_be_bytes()); // subtable offset
    lookup.extend(sub);
    lookup
}

/// A GSUB ligature lookup (type 4) mapping `first` + `components` to `lig`.
fn ligature_lookup(first: u16, components: &[u16], lig: u16) -> Vec<u8> {
    let cov = cov1(&[first]);
    let mut sub = Vec::new();
    sub.extend(1u16.to_be_bytes()); // format 1
    let cov_off_pos = sub.len();
    sub.extend(0u16.to_be_bytes());
    sub.extend(1u16.to_be_bytes()); // ligature set count
    let set_off_pos = sub.len();
    sub.extend(0u16.to_be_bytes());
    let set_at = sub.len();
    sub[set_off_pos..set_off_pos + 2].copy_from_slice(&(set_at as u16).to_be_bytes());
    sub.extend(1u16.to_be_bytes()); // ligature count
    sub.extend(4u16.to_be_bytes()); // ligature offset
    sub.extend(lig.to_be_bytes());
    sub.extend((1 + components.len() as u16).to_be_bytes());
    for &c in components {
        sub.extend(c.to_be_bytes());
    }
    let cov_off = sub.len() as u16;
    sub[cov_off_pos..cov_off_pos + 2].copy_from_slice(&cov_off.to_be_bytes());
    sub.extend(cov);
    let mut lookup = Vec::new();
    lookup.extend(4u16.to_be_bytes()); // type 4
    lookup.extend(0u16.to_be_bytes());
    lookup.extend(1u16.to_be_bytes());
    lookup.extend(8u16.to_be_bytes());
    lookup.extend(sub);
    lookup
}

/// Build a GSUB table with one script (`script`) whose default LangSys lists
/// every feature; each feature maps to its own lookup (`features` entries are
/// `(tag, lookup table bytes)`).
fn build_gsub(script: &[u8; 4], features: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut features = features.to_vec();
    features.sort_by_key(|(tag, _)| *tag);
    let mut t = Vec::new();
    t.extend(1u16.to_be_bytes()); // major
    t.extend(0u16.to_be_bytes()); // minor
    let script_off_pos = t.len();
    t.extend(0u16.to_be_bytes());
    let feat_off_pos = t.len();
    t.extend(0u16.to_be_bytes());
    let lookup_off_pos = t.len();
    t.extend(0u16.to_be_bytes());

    // ScriptList
    let script_list_at = t.len();
    t[script_off_pos..script_off_pos + 2].copy_from_slice(&(script_list_at as u16).to_be_bytes());
    t.extend(1u16.to_be_bytes());
    t.extend(script);
    let s_off_pos = t.len();
    t.extend(0u16.to_be_bytes());
    let script_at = t.len();
    t[s_off_pos..s_off_pos + 2]
        .copy_from_slice(&((script_at - script_list_at) as u16).to_be_bytes());
    let lang_off_pos = t.len();
    t.extend(0u16.to_be_bytes());
    t.extend(0u16.to_be_bytes()); // langSysCount
    let lang_at = t.len();
    t[lang_off_pos..lang_off_pos + 2]
        .copy_from_slice(&((lang_at - script_at) as u16).to_be_bytes());
    t.extend(0u16.to_be_bytes()); // lookupOrder
    t.extend(0xFFFFu16.to_be_bytes()); // requiredFeatureIndex
    t.extend((features.len() as u16).to_be_bytes());
    for i in 0..features.len() {
        t.extend((i as u16).to_be_bytes());
    }

    // FeatureList
    let feat_list_at = t.len();
    t[feat_off_pos..feat_off_pos + 2].copy_from_slice(&(feat_list_at as u16).to_be_bytes());
    t.extend((features.len() as u16).to_be_bytes());
    let mut feat_offsets = Vec::new();
    for (tag, _) in &features {
        t.extend(*tag);
        let at = t.len();
        t.extend(0u16.to_be_bytes());
        feat_offsets.push(at);
    }
    for (i, (_, lookup)) in features.iter().enumerate() {
        let at = t.len();
        t[feat_offsets[i]..feat_offsets[i] + 2]
            .copy_from_slice(&((at - feat_list_at) as u16).to_be_bytes());
        t.extend(0u16.to_be_bytes()); // featureParams
        t.extend(1u16.to_be_bytes()); // lookup count
        t.extend((i as u16).to_be_bytes());
        let _ = lookup;
    }

    // LookupList
    let lookup_list_at = t.len();
    t[lookup_off_pos..lookup_off_pos + 2].copy_from_slice(&(lookup_list_at as u16).to_be_bytes());
    t.extend((features.len() as u16).to_be_bytes());
    let mut lookup_offsets = Vec::new();
    for _ in &features {
        let at = t.len();
        t.extend(0u16.to_be_bytes());
        lookup_offsets.push(at);
    }
    for (i, (_, lookup)) in features.iter().enumerate() {
        let at = t.len();
        t[lookup_offsets[i]..lookup_offsets[i] + 2]
            .copy_from_slice(&((at - lookup_list_at) as u16).to_be_bytes());
        t.extend_from_slice(lookup);
    }
    t
}

fn shape(font_bytes: &[u8], text: &str, context: ShapeContext<'_>) -> Vec<TextGlyph> {
    let font = Font::from_bytes(font_bytes).unwrap();
    font.shape_text(text, &[], |c| c, context).unwrap()
}

fn gids(glyphs: &[TextGlyph]) -> Vec<u16> {
    glyphs.iter().map(|g| g.gid).collect()
}

/// The synthetic Arabic font: cmap maps ب س م ل ا to donor glyphs; GSUB has
/// isol/init/medi/fina single substitutions and a lam-alef rlig ligature.
fn arabic_font() -> Vec<u8> {
    let bytes = testing::font_mapping(
        "Complex Arabic",
        &[('ب', 'b'), ('س', 's'), ('م', 'm'), ('ل', 'l'), ('ا', 'a')],
    )
    .unwrap();
    let gid = |c: char| base_gid(c);
    let init = single_lookup(&[
        (gid('b'), gid('1')),
        (gid('s'), gid('4')),
        (gid('m'), gid('7')),
        (gid('l'), gid('!')),
    ]);
    let medi = single_lookup(&[
        (gid('b'), gid('2')),
        (gid('s'), gid('5')),
        (gid('m'), gid('8')),
    ]);
    let fina = single_lookup(&[
        (gid('b'), gid('3')),
        (gid('s'), gid('6')),
        (gid('m'), gid('9')),
        (gid('a'), gid('$')),
    ]);
    let isol = single_lookup(&[(gid('b'), gid('%'))]);
    let rlig = ligature_lookup(gid('!'), &[gid('$')], gid('^'));
    let gsub = build_gsub(
        b"arab",
        &[
            (*b"init", init),
            (*b"medi", medi),
            (*b"fina", fina),
            (*b"isol", isol),
            (*b"rlig", rlig),
        ],
    );
    testing::with_table(&bytes, *b"GSUB", gsub).unwrap()
}

#[test]
fn arabic_joining_assigns_masked_init_medi_fina_lookups() {
    let font = arabic_font();
    let gid = |c: char| base_gid(c);
    // "بسم": beh initial, seen medial, meem final.
    let g = shape(&font, "بسم", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid('1'), gid('5'), gid('9')]);
    assert_eq!(
        g.iter().map(|x| x.cluster).collect::<Vec<_>>(),
        vec![0, 2, 4]
    );
    assert!(g.iter().all(|x| x.rtl));
    // A single letter is isolated: the isol feature applies to it.
    let g = shape(&font, "ب", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid('%')]);
    // unjoined turns the joining forms off: base glyphs stay.
    let g = shape(
        &font,
        "بسم",
        ShapeContext {
            unjoined: true,
            ..ShapeContext::default()
        },
    );
    assert_eq!(gids(&g), vec![gid('b'), gid('s'), gid('m')]);
}

#[test]
fn arabic_lam_alef_ligates_through_rlig() {
    let font = arabic_font();
    let gid = |c: char| base_gid(c);
    // "لا": lam initial + alef final ligate to the lam-alef glyph.
    let g = shape(&font, "لا", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid('^')]);
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].cluster, 0);
}

#[test]
fn arabic_joining_reads_context_before_and_after_the_run() {
    let font = arabic_font();
    let gid = |c: char| base_gid(c);
    // With a joining letter before ("ل"), beh takes its medial form.
    let g = shape(
        &font,
        "بم",
        ShapeContext {
            before: "ل",
            ..ShapeContext::default()
        },
    );
    assert_eq!(gids(&g), vec![gid('2'), gid('9')]);
    // With a right-joining letter after ("ا"), meem takes its medial form.
    let g = shape(
        &font,
        "بم",
        ShapeContext {
            after: "ا",
            ..ShapeContext::default()
        },
    );
    assert_eq!(gids(&g), vec![gid('1'), gid('8')]);
}

#[test]
fn safe_tatweel_positions_follow_the_joining_machine() {
    let font = arabic_font();
    let g = shape(&font, "بسم", ShapeContext::default());
    let safe: Vec<bool> = g.iter().map(|x| x.safe_tatweel_before).collect();
    assert_eq!(safe, vec![false, true, true]);
}

#[test]
fn combining_marks_reorder_by_modified_class_and_merge_clusters() {
    // Default (Latin) path: q + acute (ccc 230) + cedilla (ccc 202) reorders
    // to cedilla before acute; marks share the base cluster.
    let font = testing::font_mapping("Marks", &[('q', 'q'), ('\u{0301}', 'a'), ('\u{0327}', 'c')])
        .unwrap();
    let gid = |c: char| base_gid(c);
    let g = shape(&font, "q\u{0301}\u{0327}", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid('q'), gid('c'), gid('a')]);
    assert_eq!(
        g.iter().map(|x| x.cluster).collect::<Vec<_>>(),
        vec![0, 0, 0]
    );

    // With split_marks each character keeps its own byte cluster.
    let g = shape(
        &font,
        "q\u{0301}\u{0327}",
        ShapeContext {
            split_marks: true,
            ..ShapeContext::default()
        },
    );
    assert_eq!(gids(&g), vec![gid('q'), gid('c'), gid('a')]);
    assert_eq!(
        g.iter().map(|x| x.cluster).collect::<Vec<_>>(),
        vec![0, 3, 1]
    );

    // Arabic marks follow the Arabic shaper's ordering: fatha (modified 31)
    // before shadda (27)? No: shadda's modified class 27 sorts before fatha.
    let font = testing::font_mapping(
        "Arabic Marks",
        &[('ب', 'b'), ('\u{064E}', 'f'), ('\u{0651}', 's')],
    )
    .unwrap();
    let g = shape(&font, "ب\u{064E}\u{0651}", ShapeContext::default());
    // Logical order base, shadda, fatha; right-to-left output reverses the
    // cluster's glyphs (visual order): fatha, shadda, base.
    assert_eq!(gids(&g), vec![gid('f'), gid('s'), gid('b')]);
    assert!(g.iter().all(|x| x.cluster == 0));
}

#[test]
fn indic_reordering_moves_a_left_matra_before_the_base() {
    let font = testing::font_mapping(
        "Indic",
        &[
            ('न', 'n'),
            ('ि', 'i'),
            ('ा', 'a'),
            ('त', 't'),
            ('े', 'e'),
            ('स', 's'),
            ('\u{094D}', 'v'),
        ],
    )
    .unwrap();
    let gid = |c: char| base_gid(c);
    // "नि": the i-matra is reordered before the consonant, both in the
    // base's cluster.
    let g = shape(&font, "नि", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid('i'), gid('n')]);
    assert_eq!(g.iter().map(|x| x.cluster).collect::<Vec<_>>(), vec![0, 0]);
    assert!(!g[0].rtl);
    // "ना": a post-base matra stays after the consonant.
    let g = shape(&font, "ना", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid('n'), gid('a')]);
    assert_eq!(g.iter().map(|x| x.cluster).collect::<Vec<_>>(), vec![0, 0]);
    // "स्ते": the conjunct stays in order and marks merge into their base's
    // cluster (स+् -> 0, त+े -> 6).
    let g = shape(&font, "स्ते", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid('s'), gid('v'), gid('t'), gid('e')]);
    assert_eq!(
        g.iter().map(|x| x.cluster).collect::<Vec<_>>(),
        vec![0, 0, 6, 6]
    );
}

// ---------------------------------------------------------------------------
// morx
// ---------------------------------------------------------------------------

fn push_u16(v: &mut Vec<u8>, x: u16) {
    v.extend(x.to_be_bytes());
}
fn push_u32(v: &mut Vec<u8>, x: u32) {
    v.extend(x.to_be_bytes());
}

/// AAM lookup format 6 (glyph -> u16 value pairs).
fn lookup_format6(entries: &[(u16, u16)]) -> Vec<u8> {
    let mut sorted = entries.to_vec();
    sorted.sort_by_key(|&(g, _)| g);
    let mut out = Vec::new();
    push_u16(&mut out, 6);
    push_u16(&mut out, 6); // unitSize
    push_u16(&mut out, sorted.len() as u16);
    push_u16(&mut out, 0); // searchRange
    push_u16(&mut out, 0); // entrySelector
    push_u16(&mut out, 0); // rangeShift
    for (g, val) in sorted {
        push_u16(&mut out, g);
        push_u16(&mut out, val);
    }
    out
}

/// AAM lookup format 8 (trimmed array starting at firstGlyph).
fn lookup_format8(first: u16, values: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    push_u16(&mut out, 8);
    push_u16(&mut out, first);
    push_u16(&mut out, values.len() as u16);
    for &v in values {
        push_u16(&mut out, v);
    }
    out
}

/// Wrap one morx subtable (payload after the 12-byte header) in a single
/// chain with defaultFlags 1.
fn morx_with_subtable(coverage: u32, sub_feature_flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut sub = Vec::new();
    push_u32(&mut sub, (12 + payload.len()) as u32); // subtable length
    push_u32(&mut sub, coverage);
    push_u32(&mut sub, sub_feature_flags);
    sub.extend_from_slice(payload);

    let mut chain = Vec::new();
    push_u32(&mut chain, 1); // defaultFlags
    push_u32(&mut chain, (16 + sub.len()) as u32); // chainLength
    push_u32(&mut chain, 0); // feature entries
    push_u32(&mut chain, 1); // subtables
    chain.extend_from_slice(&sub);

    let mut morx = Vec::new();
    push_u32(&mut morx, 2); // version
    push_u32(&mut morx, 1); // chains
    morx.extend_from_slice(&chain);
    morx
}

/// An extended state table payload (u32 header) around class/state/entry
/// tables.
fn extended_state_table(
    n_classes: u32,
    class_table: &[u8],
    state_array: &[u16],
    entry_table: &[u8],
) -> Vec<u8> {
    let header_len = 16usize;
    let class_off = header_len;
    let state_off = class_off + class_table.len();
    let entry_off = state_off + state_array.len() * 2;
    let mut out = Vec::new();
    push_u32(&mut out, n_classes);
    push_u32(&mut out, class_off as u32);
    push_u32(&mut out, state_off as u32);
    push_u32(&mut out, entry_off as u32);
    out.extend_from_slice(class_table);
    for &s in state_array {
        push_u16(&mut out, s);
    }
    out.extend_from_slice(entry_table);
    out
}

#[test]
fn morx_noncontextual_subtable_applies_and_honours_feature_flags() {
    let gid_a = base_gid('a');
    let gid_b = base_gid('b');
    let font = testing::font_mapping("MorxN", &[('a', 'a')]).unwrap();
    let payload = lookup_format8(gid_a, &[gid_b]);
    // Coverage format 4 with all directions: 0x20000000 | 4.
    let morx = morx_with_subtable(0x2000_0004, 1, &payload);
    let font = testing::with_table(&font, *b"morx", morx).unwrap();
    let g = shape(&font, "a", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid_b]);

    // A subtable whose sub-feature flag is not in the chain's default flags
    // is skipped.
    let payload = lookup_format8(gid_a, &[gid_b]);
    let morx = morx_with_subtable(0x2000_0004, 2, &payload);
    let font = testing::with_table(&font, *b"morx", morx).unwrap();
    let g = shape(&font, "a", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid_a]);
}

#[test]
fn morx_rearrangement_state_machine_swaps_two_glyphs() {
    let gid_a = base_gid('a');
    let gid_b = base_gid('b');
    let font = testing::font_mapping("MorxR", &[('a', 'a'), ('b', 'b')]).unwrap();
    // Two classes (0 = other/end, 1 = a and b); state array rows for states
    // 0, 1, 2: state0 -> mark first (entry 1), state1 -> advance (entry 2),
    // state2 -> mark last + verb 2 "xD => Dx" (entry 3).
    let class_table = lookup_format6(&[(gid_a, 1), (gid_b, 1)]);
    let state_array = [0u16, 1, 0, 2, 0, 3];
    let mut entries = Vec::new();
    push_u16(&mut entries, 0); // entry 0: state 0, no flags
    push_u16(&mut entries, 0);
    push_u16(&mut entries, 1); // entry 1: state 1, mark first + don't advance
    push_u16(&mut entries, 0x8000 | 0x4000);
    push_u16(&mut entries, 2); // entry 2: state 2, no flags
    push_u16(&mut entries, 0);
    push_u16(&mut entries, 0); // entry 3: state 0, mark last + verb 2
    push_u16(&mut entries, 0x2000 | 2);
    let payload = extended_state_table(2, &class_table, &state_array, &entries);
    // Coverage format 0 (rearrangement), all directions: 0x20000000.
    let morx = morx_with_subtable(0x2000_0000, 1, &payload);
    let font = testing::with_table(&font, *b"morx", morx).unwrap();
    let g = shape(&font, "ab", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid_b, gid_a]);
    assert_eq!(g.iter().map(|x| x.cluster).collect::<Vec<_>>(), vec![0, 0]);
}

/// Wrap one mort subtable (legacy layout: u16 length, u16 coverage, u32
/// sub-feature flags, then payload) in a single chain with defaultFlags 1.
fn mort_with_subtable(coverage: u16, sub_feature_flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut sub = Vec::new();
    push_u16(&mut sub, (8 + payload.len()) as u16);
    push_u16(&mut sub, coverage);
    push_u32(&mut sub, sub_feature_flags);
    sub.extend_from_slice(payload);

    let mut chain = Vec::new();
    push_u32(&mut chain, 1); // defaultFlags
    push_u32(&mut chain, (12 + sub.len()) as u32); // chainLength
    push_u16(&mut chain, 0); // feature entries
    push_u16(&mut chain, 1); // subtables
    chain.extend_from_slice(&sub);

    let mut mort = Vec::new();
    push_u16(&mut mort, 1); // version
    push_u16(&mut mort, 0); // unused
    push_u32(&mut mort, 1); // chains
    mort.extend_from_slice(&chain);
    mort
}

#[test]
fn mort_noncontextual_subtable_applies() {
    let gid_a = base_gid('a');
    let gid_b = base_gid('b');
    let font = testing::font_mapping("MortN", &[('a', 'a')]).unwrap();
    let payload = lookup_format8(gid_a, &[gid_b]);
    // Coverage format 4 with all directions: 0x2000 | 4.
    let mort = mort_with_subtable(0x2004, 1, &payload);
    let font = testing::with_table(&font, *b"mort", mort).unwrap();
    let g = shape(&font, "a", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid_b]);
}

/// A legacy mort/kern state table payload: 16-bit header, byte class table
/// (`firstGlyph`, `nGlyphs`, classes), byte state array and entries of
/// `entry_len` bytes whose `newState` is the byte offset of the state row.
fn legacy_state_table(
    n_classes: u16,
    first_glyph: u16,
    classes: &[u8],
    state_array: &[u8],
    entries: &[(u16, u16)], // (new state row index, flags)
) -> Vec<u8> {
    let header_len = 8usize;
    let class_table_len = 4 + classes.len();
    let state_off = header_len + class_table_len;
    let entry_off = state_off + state_array.len();
    let mut out = Vec::new();
    push_u16(&mut out, n_classes);
    push_u16(&mut out, header_len as u16);
    push_u16(&mut out, state_off as u16);
    push_u16(&mut out, entry_off as u16);
    push_u16(&mut out, first_glyph);
    push_u16(&mut out, classes.len() as u16);
    out.extend_from_slice(classes);
    out.extend_from_slice(state_array);
    for &(row, flags) in entries {
        let new_state = state_off + usize::from(row) * usize::from(n_classes);
        push_u16(&mut out, new_state as u16);
        push_u16(&mut out, flags);
    }
    out
}

#[test]
fn mort_rearrangement_legacy_state_machine_swaps_two_glyphs() {
    let gid_a = base_gid('a');
    let gid_b = base_gid('b');
    assert_eq!(
        gid_b,
        gid_a + 1,
        "the test's class table assumes a, b adjacent"
    );
    let font = testing::font_mapping("MortR", &[('a', 'a'), ('b', 'b')]).unwrap();
    // States 0..2, classes 0..1: state0 -> mark first (entry 1), state1 ->
    // advance (entry 2), state2 -> mark last + verb 2 (entry 3).
    let state_array = [0u8, 1, 0, 2, 0, 3];
    let entries = [(0u16, 0u16), (1, 0x8000 | 0x4000), (2, 0), (0, 0x2000 | 2)];
    let payload = legacy_state_table(2, gid_a, &[1, 1], &state_array, &entries);
    // Coverage format 0 (rearrangement), all directions: 0x2000.
    let mort = mort_with_subtable(0x2000, 1, &payload);
    let font = testing::with_table(&font, *b"mort", mort).unwrap();
    let g = shape(&font, "ab", ShapeContext::default());
    assert_eq!(gids(&g), vec![gid_b, gid_a]);
    assert_eq!(g.iter().map(|x| x.cluster).collect::<Vec<_>>(), vec![0, 0]);
}
