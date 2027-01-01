//! Synthetic fonts for tests: a self-contained built-in base face plus builders
//! that replace or add individual tables (`name`, `cmap`, `fvar`, `vmtx`,
//! `VORG`, `BASE`, `meta`, OS/2 code pages, ...). Compiled under `cfg(test)`
//! and the crate's `testing` feature, so integration tests can use it too.
//!
//! Adapted from DesignCraft `crates/fonts/src/testing.rs` (commit f141dd47),
//! backed by a small built-in base face instead of bundled OFL fonts.
//! Copyright (c) 2026 ArtCraft Team and the DesignCraft contributors, licensed
//! under MIT; see `NOTICE`.

use super::assemble::assemble;
use super::font::Font;
use std::sync::OnceLock;

fn be16(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at + 2).map(|s| u16::from_be_bytes([s[0], s[1]]))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// Width of the base face's glyph for `c` (in font units).
fn advance_for(c: char) -> u16 {
    match c {
        ' ' => 250,
        'i' | 'l' | 'I' => 280,
        'm' => 880,
        'f' => 330,
        'w' => 800,
        '\u{FB00}' => 560,
        '\u{FB01}' => 580,
        '\u{FB02}' => 600,
        '\u{FB03}' => 620,
        '\u{FB04}' => 640,
        _ => 600,
    }
}

/// (yMin, yMax) of the base face's glyph for `c`.
fn shape_for(c: char) -> (i16, i16) {
    match c {
        'b' | 'd' | 'f' | 'h' | 'k' | 'l' | 't' => (0, 740),
        'g' | 'j' | 'p' | 'q' | 'y' => (-200, 500),
        'a'..='z' => (0, 500),
        _ => (0, 700),
    }
}

fn base_chars() -> Vec<char> {
    let mut v: Vec<char> = (0x20u32..=0x7E).filter_map(char::from_u32).collect();
    v.extend(['\u{FB00}', '\u{FB01}', '\u{FB02}', '\u{FB03}', '\u{FB04}']);
    v
}

/// A four-point rectangle glyph (one contour, on-curve points, 16-bit deltas).
fn rectangle_glyph(w: i16, ymin: i16, ymax: i16) -> Vec<u8> {
    let mut g = Vec::new();
    g.extend_from_slice(&1i16.to_be_bytes()); // numberOfContours
    for v in [0i16, ymin, w, ymax] {
        g.extend_from_slice(&v.to_be_bytes()); // xMin, yMin, xMax, yMax
    }
    g.extend_from_slice(&3u16.to_be_bytes()); // endPtsOfContours[0]
    g.extend_from_slice(&0u16.to_be_bytes()); // instructionLength
    g.extend_from_slice(&[0x01, 0x01, 0x01, 0x01]); // on-curve, 16-bit deltas
    for v in [0i16, w, 0, -w] {
        g.extend_from_slice(&v.to_be_bytes());
    }
    for v in [ymin, 0, ymax - ymin, 0] {
        g.extend_from_slice(&v.to_be_bytes());
    }
    g
}

/// A `name` table (format 0) from `(platform, encoding, language, name id,
/// text)` records. Text is UTF-16BE unless the Macintosh platform (1), whose
/// text is written as bytes; the way the fixtures spell localized names.
fn name_table(records: &[(u16, u16, u16, u16, &str)]) -> Option<Vec<u8>> {
    let strings: Vec<Vec<u8>> = records
        .iter()
        .map(|r| {
            if r.0 == 1 {
                r.4.as_bytes().to_vec()
            } else {
                r.4.encode_utf16().flat_map(u16::to_be_bytes).collect()
            }
        })
        .collect();
    let count = u16::try_from(records.len()).ok()?;
    let mut name = Vec::new();
    for v in [0u16, count, 6 + 12 * count] {
        name.extend_from_slice(&v.to_be_bytes());
    }
    let mut at = 0usize;
    for (r, s) in records.iter().zip(&strings) {
        for v in [
            r.0,
            r.1,
            r.2,
            r.3,
            u16::try_from(s.len()).ok()?,
            u16::try_from(at).ok()?,
        ] {
            name.extend_from_slice(&v.to_be_bytes());
        }
        at += s.len();
    }
    for s in &strings {
        name.extend_from_slice(s);
    }
    Some(name)
}

/// A `cmap` table with one Windows (3, 10) format 12 subtable mapping each
/// `(codepoint, glyph)` pair.
fn cmap_table(map: &[(u32, u32)]) -> Option<Vec<u8>> {
    let sub_len = u32::try_from(16 + 12 * map.len()).ok()?;
    let mut cmap = Vec::new();
    for v in [0u16, 1, 3, 10] {
        cmap.extend_from_slice(&v.to_be_bytes());
    }
    cmap.extend_from_slice(&12u32.to_be_bytes()); // subtable offset
    for v in [12u16, 0] {
        cmap.extend_from_slice(&v.to_be_bytes());
    }
    for v in [sub_len, 0, u32::try_from(map.len()).ok()?] {
        cmap.extend_from_slice(&v.to_be_bytes());
    }
    for (cp, gid) in map {
        for v in [*cp, *cp, *gid] {
            cmap.extend_from_slice(&v.to_be_bytes());
        }
    }
    Some(cmap)
}

/// The built-in base face: 101 glyphs (0 = `.notdef`, then printable ASCII
/// 0x20..=0x7E, then U+FB00..U+FB04), a Windows format-12 cmap, a `name`
/// table ("Fixture"/"Regular"), OS/2 v4 (sans PANOSE, cap height 660, x-height
/// 486, typo 1000/-326), `post` 3.0, and rectangular `glyf` outlines whose tops
/// are 700 for capitals/digits, 500 for lowercase, 740 for ascenders.
/// `font_with` / `font_mapping` rebuild its `name` and `cmap`.
pub fn test_base() -> Vec<u8> {
    static BASE: OnceLock<Vec<u8>> = OnceLock::new();
    BASE.get_or_init(build_base).clone()
}

fn build_base() -> Vec<u8> {
    let chars = base_chars();
    let num_glyphs = 1 + chars.len();
    let num_glyphs_u16 = num_glyphs as u16;

    // glyf + loca (long format): glyph 0 is a 500x600 box; then one rectangle per
    // mapped character (the space has no outline).
    let mut glyf = Vec::new();
    let mut loca = Vec::new();
    loca.extend_from_slice(&0u32.to_be_bytes());
    glyf.extend_from_slice(&rectangle_glyph(500, 0, 600));
    glyf.resize(glyf.len().next_multiple_of(4), 0);
    loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
    for &c in &chars {
        if c != ' ' {
            let (ymin, ymax) = shape_for(c);
            glyf.extend_from_slice(&rectangle_glyph(advance_for(c) as i16, ymin, ymax));
            glyf.resize(glyf.len().next_multiple_of(4), 0);
        }
        loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
    }

    let mut head = Vec::new();
    head.extend_from_slice(&0x0001_0000i32.to_be_bytes());
    head.extend_from_slice(&0x0001_0000i32.to_be_bytes());
    head.extend_from_slice(&0u32.to_be_bytes());
    head.extend_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head.extend_from_slice(&0u16.to_be_bytes());
    head.extend_from_slice(&1000u16.to_be_bytes());
    head.extend_from_slice(&0i64.to_be_bytes());
    head.extend_from_slice(&0i64.to_be_bytes());
    head.extend_from_slice(&0i16.to_be_bytes());
    head.extend_from_slice(&(-200i16).to_be_bytes());
    head.extend_from_slice(&880i16.to_be_bytes());
    head.extend_from_slice(&740i16.to_be_bytes());
    head.extend_from_slice(&0u16.to_be_bytes());
    head.extend_from_slice(&8u16.to_be_bytes());
    head.extend_from_slice(&2i16.to_be_bytes());
    head.extend_from_slice(&1i16.to_be_bytes());
    head.extend_from_slice(&0i16.to_be_bytes());

    let mut hhea = Vec::new();
    hhea.extend_from_slice(&0x0001_0000i32.to_be_bytes());
    for v in [1000i16, -326, 0] {
        hhea.extend_from_slice(&v.to_be_bytes());
    }
    hhea.extend_from_slice(&880u16.to_be_bytes());
    for v in [0i16, 0, 880, 1, 0, 0] {
        hhea.extend_from_slice(&v.to_be_bytes());
    }
    for _ in 0..4 {
        hhea.extend_from_slice(&0i16.to_be_bytes());
    }
    hhea.extend_from_slice(&0i16.to_be_bytes());
    hhea.extend_from_slice(&num_glyphs_u16.to_be_bytes());

    let mut maxp = Vec::new();
    maxp.extend_from_slice(&0x0001_0000i32.to_be_bytes());
    maxp.extend_from_slice(&num_glyphs_u16.to_be_bytes());
    for v in [4u16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] {
        maxp.extend_from_slice(&v.to_be_bytes());
    }

    let mut hmtx = Vec::new();
    hmtx.extend_from_slice(&500u16.to_be_bytes());
    hmtx.extend_from_slice(&0i16.to_be_bytes());
    for &c in &chars {
        hmtx.extend_from_slice(&advance_for(c).to_be_bytes());
        hmtx.extend_from_slice(&0i16.to_be_bytes());
    }

    let mut cmap_map: Vec<(u32, u32)> = Vec::new();
    for cp in 0x20u32..=0x7E {
        cmap_map.push((cp, cp - 0x1F));
    }
    for cp in 0xFB00u32..=0xFB04 {
        cmap_map.push((cp, 1 + 95 + (cp - 0xFB00)));
    }
    let cmap = cmap_table(&cmap_map).expect("one cmap table");
    let name = name_table(&[
        (3, 1, 0x409, 1, "Fixture"),
        (3, 1, 0x409, 2, "Regular"),
        (3, 1, 0x409, 4, "Fixture"),
        (3, 1, 0x409, 6, "Fixture-Regular"),
    ])
    .expect("four name records");

    // OS/2 version 4 (96 bytes).
    let mut os2 = Vec::new();
    os2.extend_from_slice(&4u16.to_be_bytes()); // version
    os2.extend_from_slice(&500i16.to_be_bytes()); // xAvgCharWidth
    os2.extend_from_slice(&400u16.to_be_bytes()); // usWeightClass
    os2.extend_from_slice(&5u16.to_be_bytes()); // usWidthClass
    os2.extend_from_slice(&0u16.to_be_bytes()); // fsType
    for _ in 0..10 {
        os2.extend_from_slice(&0i16.to_be_bytes());
    }
    os2.extend_from_slice(&0x0800i16.to_be_bytes()); // sFamilyClass: sans serif
    os2.extend_from_slice(&[2, 11, 5, 3, 3, 4, 3, 2, 2, 4]); // PANOSE
    for _ in 0..4 {
        os2.extend_from_slice(&0u32.to_be_bytes());
    }
    os2.extend_from_slice(b"TEST");
    os2.extend_from_slice(&0x0040u16.to_be_bytes()); // fsSelection: REGULAR
    os2.extend_from_slice(&0x0020u16.to_be_bytes()); // usFirstCharIndex
    os2.extend_from_slice(&0xFB04u16.to_be_bytes()); // usLastCharIndex
    os2.extend_from_slice(&1000i16.to_be_bytes()); // sTypoAscender
    os2.extend_from_slice(&(-326i16).to_be_bytes()); // sTypoDescender
    os2.extend_from_slice(&0i16.to_be_bytes()); // sTypoLineGap
    os2.extend_from_slice(&1000u16.to_be_bytes()); // usWinAscent
    os2.extend_from_slice(&326u16.to_be_bytes()); // usWinDescent
    os2.extend_from_slice(&1u32.to_be_bytes()); // ulCodePageRange1: Latin 1
    os2.extend_from_slice(&0u32.to_be_bytes()); // ulCodePageRange2
    os2.extend_from_slice(&486i16.to_be_bytes()); // sxHeight
    os2.extend_from_slice(&660i16.to_be_bytes()); // sCapHeight
    os2.extend_from_slice(&0u16.to_be_bytes()); // usDefaultChar
    os2.extend_from_slice(&0x0020u16.to_be_bytes()); // usBreakChar
    os2.extend_from_slice(&0u16.to_be_bytes()); // usMaxContext

    let mut post = Vec::new();
    post.extend_from_slice(&0x0003_0000i32.to_be_bytes());
    post.extend_from_slice(&0i32.to_be_bytes());
    post.extend_from_slice(&(-100i16).to_be_bytes());
    post.extend_from_slice(&50i16.to_be_bytes());
    for _ in 0..5 {
        post.extend_from_slice(&0u32.to_be_bytes());
    }

    let tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"OS/2", os2),
        (*b"cmap", cmap),
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
        (*b"name", name),
        (*b"post", post),
    ];
    assemble(*b"\x00\x01\x00\x00", tables).expect("the built-in base font assembles")
}

/// Every table of the font file `font`: `(tag, bytes)`.
fn tables_of(font: &[u8]) -> Option<Vec<([u8; 4], Vec<u8>)>> {
    let count = usize::from(be16(font, 4)?);
    let mut tables = Vec::with_capacity(count.min(font.len() / 16));
    for r in 0..count {
        let rec = 12 + r * 16;
        let tag: [u8; 4] = font.get(rec..rec + 4)?.try_into().ok()?;
        let offset = be32(font, rec + 8)? as usize;
        let len = be32(font, rec + 12)? as usize;
        tables.push((tag, font.get(offset..offset.checked_add(len)?)?.to_vec()));
    }
    Some(tables)
}

/// `font` with `tables` added, each replacing the table of its tag.
fn with_tables(font: &[u8], tables: Vec<([u8; 4], Vec<u8>)>) -> Option<Vec<u8>> {
    let mut all = tables_of(font)?;
    all.retain(|(tag, _)| !tables.iter().any(|(t, _)| t == tag));
    all.extend(tables);
    let version: [u8; 4] = font.get(0..4)?.try_into().ok()?;
    assemble(version, all)
}

/// `font` with the table `tag` set to `data` (added when absent).
pub fn with_table(font: &[u8], tag: [u8; 4], data: Vec<u8>) -> Option<Vec<u8>> {
    with_tables(font, vec![(tag, data)])
}

/// `font` without its `tag` table.
pub fn without_table(font: &[u8], tag: [u8; 4]) -> Option<Vec<u8>> {
    let mut tables = tables_of(font)?;
    tables.retain(|(t, _)| *t != tag);
    let version: [u8; 4] = font.get(0..4)?.try_into().ok()?;
    assemble(version, tables)
}

/// `font` with an `fvar` table: `axes` are `(tag, min, default, max, axis name
/// id)` and `instances` are `(subfamily name id, PostScript name id, one user
/// coordinate per axis)`. Version 1.0; the optional `postScriptNameID` is
/// present only when some instance names one.
pub fn with_fvar(
    font: &[u8],
    axes: &[([u8; 4], f32, f32, f32, u16)],
    instances: &[(u16, Option<u16>, Vec<f32>)],
) -> Option<Vec<u8>> {
    let fixed = |v: f32| ((v * 65536.0).round() as i32).to_be_bytes();
    let any_ps = instances.iter().any(|(_, ps, _)| ps.is_some());
    let axis_count = u16::try_from(axes.len()).ok()?;
    let instance_size = axis_count
        .checked_mul(4)?
        .checked_add(if any_ps { 6 } else { 4 })?;
    let mut t = Vec::new();
    for v in [
        1u16,
        0,
        16,
        2,
        axis_count,
        20,
        u16::try_from(instances.len()).ok()?,
        instance_size,
    ] {
        t.extend_from_slice(&v.to_be_bytes());
    }
    for (tag, min, def, max, name_id) in axes {
        t.extend_from_slice(tag);
        t.extend_from_slice(&fixed(*min));
        t.extend_from_slice(&fixed(*def));
        t.extend_from_slice(&fixed(*max));
        t.extend_from_slice(&0u16.to_be_bytes());
        t.extend_from_slice(&name_id.to_be_bytes());
    }
    for (subfamily, ps, coords) in instances {
        if coords.len() != axes.len() {
            return None;
        }
        t.extend_from_slice(&subfamily.to_be_bytes());
        t.extend_from_slice(&0u16.to_be_bytes());
        for v in coords {
            t.extend_from_slice(&fixed(*v));
        }
        if any_ps {
            // 0xFFFF is "no PostScript name" in `fvar`; 0 is the copyright
            // notice's name id, so writing 0 would look like a name.
            t.extend_from_slice(&ps.unwrap_or(0xFFFF).to_be_bytes());
        }
    }
    with_tables(font, vec![(*b"fvar", t)])
}

/// `font` with vertical metrics: a `vhea` table and a `vmtx` table that give
/// every glyph `default` (advance down the line, top side bearing), except the
/// glyphs `overrides` lists (glyph id, advance, top side bearing). Every glyph
/// has a long metric.
pub fn with_vmtx(
    font: &[u8],
    default: (u16, i16),
    overrides: &[(u16, u16, i16)],
) -> Option<Vec<u8>> {
    let glyphs = Font::from_bytes(font).ok()?.maxp().ok()??.num_glyphs;
    let mut vmtx = Vec::with_capacity(usize::from(glyphs) * 4);
    let mut max_advance = 0;
    for gid in 0..glyphs {
        let (advance, tsb) = overrides
            .iter()
            .find(|o| o.0 == gid)
            .map_or(default, |o| (o.1, o.2));
        max_advance = max_advance.max(advance);
        vmtx.extend_from_slice(&advance.to_be_bytes());
        vmtx.extend_from_slice(&tsb.to_be_bytes());
    }
    // `vhea` 1.1: typo ascender, descender and line gap, advanceHeightMax,
    // minTop/BottomSideBearing, yMaxExtent, caret slope rise and run, caret
    // offset, four reserved, metricDataFormat and numOfLongVerMetrics (byte 34).
    let mut vhea = 0x0001_1000_u32.to_be_bytes().to_vec();
    for v in [500i16, -500, 0] {
        vhea.extend_from_slice(&v.to_be_bytes());
    }
    vhea.extend_from_slice(&max_advance.to_be_bytes());
    for v in [0i16, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0] {
        vhea.extend_from_slice(&v.to_be_bytes());
    }
    vhea.extend_from_slice(&glyphs.to_be_bytes());
    with_tables(font, vec![(*b"vhea", vhea), (*b"vmtx", vmtx)])
}

/// `font` with a `VORG` table: every glyph's vertical origin is `default`
/// above its baseline, except the glyphs `overrides` lists (glyph id, origin).
pub fn with_vorg(font: &[u8], default: i16, overrides: &[(u16, i16)]) -> Option<Vec<u8>> {
    let mut entries = overrides.to_vec();
    entries.sort_unstable_by_key(|e| e.0);
    entries.dedup_by_key(|e| e.0);
    let mut vorg = Vec::new();
    for v in [1u16, 0] {
        vorg.extend_from_slice(&v.to_be_bytes());
    }
    vorg.extend_from_slice(&default.to_be_bytes());
    vorg.extend_from_slice(&u16::try_from(entries.len()).ok()?.to_be_bytes());
    for (gid, y) in entries {
        vorg.extend_from_slice(&gid.to_be_bytes());
        vorg.extend_from_slice(&y.to_be_bytes());
    }
    with_tables(font, vec![(*b"VORG", vorg)])
}

/// `font` with a `BASE` table whose horizontal axis gives the default script
/// the `baselines` (tag, coordinate in font units).
pub fn with_base(font: &[u8], baselines: &[([u8; 4], i16)]) -> Option<Vec<u8>> {
    let mut lines = baselines.to_vec();
    lines.sort_unstable_by_key(|l| l.0);
    lines.dedup_by_key(|l| l.0);
    let n = u16::try_from(lines.len()).ok()?;
    let u16s = |out: &mut Vec<u8>, vs: &[u16]| {
        vs.iter()
            .for_each(|v| out.extend_from_slice(&v.to_be_bytes()))
    };
    // Header (version 1.0, horizontal axis at 8), the axis (tag list at 4,
    // script list after it), the tag list, one `DFLT` script record, its
    // BaseScript (values at 6) and the BaseValues with one format-1 BaseCoord
    // per baseline.
    let mut base = Vec::new();
    u16s(&mut base, &[1, 0, 8, 0]);
    u16s(&mut base, &[4, 4 + 2 + 4 * n]);
    u16s(&mut base, &[n]);
    lines
        .iter()
        .for_each(|(tag, _)| base.extend_from_slice(tag));
    u16s(&mut base, &[1]);
    base.extend_from_slice(b"DFLT");
    u16s(&mut base, &[8, 6, 0, 0]);
    u16s(&mut base, &[0, n]);
    for k in 0..n {
        u16s(&mut base, &[4 + 2 * n + 4 * k]);
    }
    for (_, y) in &lines {
        u16s(&mut base, &[1]);
        base.extend_from_slice(&y.to_be_bytes());
    }
    with_tables(font, vec![(*b"BASE", base)])
}

/// Offset and length of table `tag` in `font`'s directory, and its record's offset.
fn table(font: &[u8], tag: &[u8; 4]) -> Option<(usize, usize, usize)> {
    let count = usize::from(be16(font, 4)?);
    let rec = (0..count)
        .map(|r| 12 + r * 16)
        .find(|rec| font.get(*rec..*rec + 4) == Some(&tag[..]))?;
    let offset = be32(font, rec + 8)? as usize;
    let len = be32(font, rec + 12)? as usize;
    Some((rec, offset, len))
}

/// `font` with table `tag` cut to `len` bytes (its directory length; the bytes
/// stay).
pub fn with_table_len(mut font: Vec<u8>, tag: &[u8; 4], len: u32) -> Option<Vec<u8>> {
    let (rec, _, _) = table(&font, tag)?;
    font.get_mut(rec + 12..rec + 16)?
        .copy_from_slice(&len.to_be_bytes());
    Some(font)
}

/// `font` with the big-endian `u16` at byte `at` of table `tag` set to `value`.
pub fn with_table_u16(mut font: Vec<u8>, tag: &[u8; 4], at: usize, value: u16) -> Option<Vec<u8>> {
    let (_, offset, len) = table(&font, tag)?;
    if at + 2 > len {
        return None;
    }
    font.get_mut(offset + at..offset + at + 2)?
        .copy_from_slice(&value.to_be_bytes());
    Some(font)
}

/// `font` with its `name` table replaced by `records`.
pub fn with_names(font: &[u8], records: &[(u16, u16, u16, u16, &str)]) -> Option<Vec<u8>> {
    let name = name_table(records)?;
    with_tables(font, vec![(*b"name", name)])
}

/// `font` with its OS/2 `ulCodePageRange1` and `ulCodePageRange2` set.
pub fn with_code_pages(font: Vec<u8>, range1: u32, range2: u32) -> Option<Vec<u8>> {
    let font = with_table_u16(font, b"OS/2", 78, (range1 >> 16) as u16)?;
    let font = with_table_u16(font, b"OS/2", 80, range1 as u16)?;
    let font = with_table_u16(font, b"OS/2", 82, (range2 >> 16) as u16)?;
    with_table_u16(font, b"OS/2", 84, range2 as u16)
}

/// `font` with a `meta` table holding `dlng` and `slng` script and language tag
/// lists (as written, comma-separated), each when given.
pub fn with_meta(font: &[u8], dlng: Option<&str>, slng: Option<&str>) -> Option<Vec<u8>> {
    let maps: Vec<(&[u8; 4], &str)> = [(b"dlng", dlng), (b"slng", slng)]
        .into_iter()
        .filter_map(|(t, v)| Some((t, v?)))
        .collect();
    let count = u32::try_from(maps.len()).ok()?;
    let mut meta = Vec::new();
    for v in [1u32, 0, 0, count] {
        meta.extend_from_slice(&v.to_be_bytes());
    }
    let mut at = 16 + 12 * maps.len();
    for (tag, v) in &maps {
        meta.extend_from_slice(*tag);
        meta.extend_from_slice(&u32::try_from(at).ok()?.to_be_bytes());
        meta.extend_from_slice(&u32::try_from(v.len()).ok()?.to_be_bytes());
        at += v.len();
    }
    for (_, v) in &maps {
        meta.extend_from_slice(v.as_bytes());
    }
    with_tables(font, vec![(*b"meta", meta)])
}

/// `font` with its OS/2 `panose` ten bytes set to `panose`.
pub fn with_panose(mut font: Vec<u8>, panose: [u8; 10]) -> Option<Vec<u8>> {
    let (_, offset, len) = table(&font, b"OS/2")?;
    if len < 42 {
        return None;
    }
    font.get_mut(offset + 32..offset + 42)?
        .copy_from_slice(&panose);
    Some(font)
}

/// `font` with `post.isFixedPitch` set to 1.
pub fn with_fixed_pitch(font: Vec<u8>) -> Option<Vec<u8>> {
    with_table_u16(font, b"post", 14, 1)
}

/// `font` (a TrueType font) with an empty `.notdef`: glyph 0's `loca` entry
/// starts where it ends, so the glyph has no outline.
pub fn with_empty_notdef(mut font: Vec<u8>) -> Option<Vec<u8>> {
    let (_, head, _) = table(&font, b"head")?;
    let long = font.get(head + 50..head + 52)? != [0, 0];
    let (_, loca, len) = table(&font, b"loca")?;
    let width = if long { 4 } else { 2 };
    let end = font.get(loca + width..loca + 2 * width)?.to_vec();
    if 2 * width > len {
        return None;
    }
    font.get_mut(loca..loca + width)?.copy_from_slice(&end);
    Some(font)
}

/// `font` with its `name` table holding `entries`: `(name id, Windows English
/// name)`.
pub fn font_with_names(entries: &[(u16, &str)], chars: &[char]) -> Option<Vec<u8>> {
    let base = font_with(entries.first()?.1, chars)?;
    let records: Vec<(u16, u16, u16, u16, &str)> = entries
        .iter()
        .map(|(id, s)| (3, 1, 0x409, *id, *s))
        .collect();
    with_names(&base, &records)
}

/// [`font_with`] for an optical-size face: typographic names `family`/`style`
/// (IDs 16/17) and WWS names `wws_family`/`wws_style` (IDs 21/22).
pub fn font_with_wws(
    family: &str,
    style: &str,
    wws_family: &str,
    wws_style: &str,
    chars: &[char],
) -> Option<Vec<u8>> {
    font_with_names(
        &[
            (1, family),
            (2, style),
            (16, family),
            (17, style),
            (21, wws_family),
            (22, wws_style),
        ],
        chars,
    )
}

fn rebuild_name_cmap(base: &[u8], family: &str, map: &[(u32, u32)]) -> Option<Vec<u8>> {
    let ps: String = family
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .chain("-Regular".chars())
        .collect();
    let name = name_table(&[
        (3, 1, 0x409, 1, family),
        (3, 1, 0x409, 2, "Regular"),
        (3, 1, 0x409, 6, &ps),
    ])?;
    let cmap = cmap_table(map)?;
    with_tables(base, vec![(*b"name", name), (*b"cmap", cmap)])
}

fn mapping_over(base: &[u8], family: &str, glyphs: &[(char, char)]) -> Option<Vec<u8>> {
    let base_font = Font::from_bytes(base).ok()?;
    let mut map: Vec<(u32, u32)> = glyphs
        .iter()
        .map(|(c, g)| {
            let gid = base_font.glyph_for(*g);
            (gid != 0).then_some((*c as u32, gid))
        })
        .collect::<Option<_>>()?;
    map.sort_unstable();
    map.dedup_by_key(|m| m.0);
    rebuild_name_cmap(base, family, &map)
}

/// A font named `family` that maps each character of `glyphs` to the base
/// face's glyph for the character paired with it (`('一', 'X')` draws 一 as X).
pub fn font_mapping_base(base: &[u8], family: &str, glyphs: &[(char, char)]) -> Option<Vec<u8>> {
    mapping_over(base, family, glyphs)
}

/// [`font_mapping_base`] with the built-in base face.
pub fn font_mapping(family: &str, glyphs: &[(char, char)]) -> Option<Vec<u8>> {
    mapping_over(&test_base(), family, glyphs)
}

/// [`font_mapping`], drawing every character as the base face's glyph `glyph`.
pub fn font_with_glyph(family: &str, chars: &[char], glyph: char) -> Option<Vec<u8>> {
    let glyphs: Vec<(char, char)> = chars.iter().map(|c| (*c, glyph)).collect();
    font_mapping(family, &glyphs)
}

/// A font named `family` (style Regular) that maps exactly `chars`, all to one
/// glyph (`X`).
pub fn font_with(family: &str, chars: &[char]) -> Option<Vec<u8>> {
    font_with_glyph(family, chars, 'X')
}

/// [`font_with`] over an explicit base face (e.g. a corpus font, to keep its
/// outlines and metrics).
pub fn font_with_base(base: &[u8], family: &str, chars: &[char]) -> Option<Vec<u8>> {
    let glyphs: Vec<(char, char)> = chars.iter().map(|c| (*c, 'X')).collect();
    font_mapping_base(base, family, &glyphs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_base_font_is_a_valid_sfnt_with_the_tables_the_fixtures_need() {
        let base = test_base();
        let f = Font::from_bytes(&base).unwrap();
        assert_eq!(f.maxp().unwrap().unwrap().num_glyphs, 101);
        assert_eq!(f.glyph_for('A'), 1 + ('A' as u32 - 0x20));
        assert_eq!(f.glyph_for('i'), 1 + ('i' as u32 - 0x20));
        assert_ne!(f.glyph_for('A'), 0);
        assert_eq!(f.glyph_for('\u{FB01}'), 97);
        assert_eq!(f.glyph_for('\u{4E00}'), 0);
        assert_eq!(f.face_names().unwrap().family, "Fixture");
        assert_eq!(f.em_box().0, (830.0, -170.0));
        assert_eq!(f.line_metrics().unwrap().cap_height, 660.0);
        assert_eq!(f.v_advance(f.glyph_for('A')), 1000.0);
        assert_eq!(f.kind().class, super::super::kind::FontClass::SansSerif);
    }

    #[test]
    fn fixture_builders_replace_names_and_keep_tables() {
        let bytes = font_with("DC Test", &['一', 'あ']).unwrap();
        let f = Font::from_bytes(&bytes).unwrap();
        assert_eq!(f.face_names().unwrap().family, "DC Test");
        assert_ne!(f.glyph_for('一'), 0);
        assert_ne!(f.glyph_for('あ'), 0);
        assert_eq!(f.glyph_for('é'), 0);
        let mapping = font_mapping("Mapped", &[('a', 'A'), ('b', 'B')]).unwrap();
        let f = Font::from_bytes(&mapping).unwrap();
        assert_eq!(f.glyph_for('a'), 1 + ('A' as u32 - 0x20));
        assert_eq!(f.glyph_for('b'), 1 + ('B' as u32 - 0x20));
    }
}
