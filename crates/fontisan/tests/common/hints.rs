//! Synthetic hinted fonts for the hinting verification/preservation tests.
#![allow(dead_code)]

pub fn sfnt(version: [u8; 4], tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut out = version.to_vec();
    out.extend((tables.len() as u16).to_be_bytes());
    out.extend([0u8; 6]);
    let mut off = 12 + 16 * tables.len();
    for (tag, data) in tables {
        out.extend(*tag);
        out.extend(0u32.to_be_bytes());
        out.extend((off as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        off += data.len();
    }
    for (_, data) in tables {
        out.extend(data);
    }
    out
}

pub fn head(loca_format: i16) -> Vec<u8> {
    let mut d = vec![0u8; 54];
    d[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    d[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    d[18..20].copy_from_slice(&1000u16.to_be_bytes());
    d[50..52].copy_from_slice(&loca_format.to_be_bytes());
    d
}

pub fn maxp_truetype(num_glyphs: u16) -> Vec<u8> {
    let mut d = Vec::new();
    d.extend(0x0001_0000u32.to_be_bytes());
    d.extend(num_glyphs.to_be_bytes());
    let fields = [
        0u16, // maxPoints
        0,    // maxContours
        0,    // maxCompositePoints
        0,    // maxCompositeContours
        1,    // maxZones
        0,    // maxTwilightPoints
        0,    // maxStorage
        1,    // maxFunctionDefs
        1,    // maxInstructionDefs
        16,   // maxStackElements
        20,   // maxSizeOfInstructions
        0,    // maxComponentElements
        0,    // maxComponentDepth
    ];
    for field in fields {
        d.extend(field.to_be_bytes());
    }
    d
}

pub fn hhea(number_of_h_metrics: u16) -> Vec<u8> {
    let mut d = vec![0u8; 36];
    d[34..36].copy_from_slice(&number_of_h_metrics.to_be_bytes());
    d
}

pub fn hmtx(num_glyphs: u16) -> Vec<u8> {
    let mut d = Vec::new();
    for _ in 0..num_glyphs {
        d.extend(500u16.to_be_bytes());
        d.extend(0i16.to_be_bytes());
    }
    d
}

/// Post format 2.0 with glyph names: standard `.notdef` (index 0) followed by
/// custom names.
pub fn post_v2(names: &[&str]) -> Vec<u8> {
    let mut d = vec![0u8; 32];
    d[0..4].copy_from_slice(&0x0002_0000u32.to_be_bytes());
    d.extend((names.len() as u16).to_be_bytes());
    let mut custom: Vec<&str> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        if i == 0 && *name == ".notdef" {
            d.extend(0u16.to_be_bytes());
        } else {
            let idx = 258 + custom.len() as u16;
            custom.push(name);
            d.extend(idx.to_be_bytes());
        }
    }
    for name in custom {
        d.push(name.len() as u8);
        d.extend_from_slice(name.as_bytes());
    }
    d
}

/// One simple glyph with one contour, one on-curve point, and the given
/// instruction stream.
pub fn simple_glyph(instructions: &[u8]) -> Vec<u8> {
    let mut glyph = Vec::new();
    glyph.extend(1i16.to_be_bytes());
    for value in [0i16, 0, 100, 100] {
        glyph.extend(value.to_be_bytes());
    }
    glyph.extend(0u16.to_be_bytes()); // endPtsOfContours[0]
    glyph.extend((instructions.len() as u16).to_be_bytes());
    glyph.extend_from_slice(instructions);
    glyph.extend([0x07u8, 0, 0]); // on-curve point, short x/y deltas
    while glyph.len() % 4 != 0 {
        glyph.push(0);
    }
    glyph
}

/// One composite glyph referencing `component_gid` with byte args `(0, 0)` and
/// the WE_HAVE_INSTRUCTIONS flag, followed by its instruction trailer.
pub fn composite_glyph(component_gid: u16, instructions: &[u8]) -> Vec<u8> {
    let mut glyph = Vec::new();
    glyph.extend((-1i16).to_be_bytes());
    for value in [0i16, 0, 100, 100] {
        glyph.extend(value.to_be_bytes());
    }
    glyph.extend(0x0102u16.to_be_bytes()); // ARGS_ARE_XY | WE_HAVE_INSTRUCTIONS
    glyph.extend(component_gid.to_be_bytes());
    glyph.extend([0u8, 0]); // byte args (0, 0)
    glyph.extend((instructions.len() as u16).to_be_bytes());
    glyph.extend_from_slice(instructions);
    while glyph.len() % 4 != 0 {
        glyph.push(0);
    }
    glyph
}

fn loca_short(glyphs: &[Vec<u8>]) -> Vec<u8> {
    let mut offsets = vec![0u16];
    for glyph in glyphs {
        let next = *offsets.last().unwrap() + (glyph.len() / 2) as u16;
        offsets.push(next);
    }
    let mut d = Vec::new();
    for off in offsets {
        d.extend(off.to_be_bytes());
    }
    d
}

/// Minimal valid cmap (format 4 subtable with only the 0xFFFF sentinel
/// segment) so fail-closed subset output validation finds a cmap table.
pub fn minimal_cmap() -> Vec<u8> {
    let mut out = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
    out.extend_from_slice(&[
        0, 4, 0, 24, 0, 0, 0, 2, 0, 2, 0, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 1, 0, 0,
    ]);
    out
}

/// A two-glyph TrueType font: an empty `.notdef` and one simple glyph with the
/// given instruction stream.
pub fn truetype_with_instructions(instructions: &[u8]) -> Vec<u8> {
    let glyphs = vec![Vec::new(), simple_glyph(instructions)];
    let glyf: Vec<u8> = glyphs.concat();
    sfnt(
        [0, 1, 0, 0],
        &[
            (b"head", head(0)),
            (b"hhea", hhea(2)),
            (b"maxp", maxp_truetype(2)),
            (b"hmtx", hmtx(2)),
            (b"cmap", minimal_cmap()),
            (b"loca", loca_short(&glyphs)),
            (b"glyf", glyf),
        ],
    )
}

/// A three-glyph TrueType font: empty `.notdef`, a hinted simple glyph (gid 1)
/// and a hinted composite glyph (gid 2) referencing gid 1.
pub fn truetype_with_simple_and_composite(
    simple_instructions: &[u8],
    composite_instructions: &[u8],
) -> Vec<u8> {
    let glyphs = vec![
        Vec::new(),
        simple_glyph(simple_instructions),
        composite_glyph(1, composite_instructions),
    ];
    let glyf: Vec<u8> = glyphs.concat();
    sfnt(
        [0, 1, 0, 0],
        &[
            (b"head", head(0)),
            (b"hhea", hhea(3)),
            (b"maxp", maxp_truetype(3)),
            (b"hmtx", hmtx(3)),
            (b"post", post_v2(&[".notdef", "g1", "g2"])),
            (b"cmap", minimal_cmap()),
            (b"loca", loca_short(&glyphs)),
            (b"glyf", glyf),
        ],
    )
}

// ---------------------------------------------------------------------------
// CFF1 / CFF2 table builders
// ---------------------------------------------------------------------------

pub fn cff_index(items: &[&[u8]]) -> Vec<u8> {
    if items.is_empty() {
        return vec![0, 0];
    }
    let mut offsets = vec![1usize];
    for item in items {
        offsets.push(offsets.last().unwrap() + item.len());
    }
    let max = *offsets.last().unwrap();
    let off_size = if max <= 0xFF {
        1
    } else if max <= 0xFFFF {
        2
    } else {
        3
    };
    let mut out = Vec::new();
    out.extend((items.len() as u16).to_be_bytes());
    out.push(off_size as u8);
    for off in &offsets {
        let bytes = (*off as u32).to_be_bytes();
        out.extend_from_slice(&bytes[4 - off_size..]);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

pub fn cff2_index(items: &[&[u8]]) -> Vec<u8> {
    if items.is_empty() {
        return vec![0, 0, 0, 0];
    }
    let mut offsets = vec![1usize];
    for item in items {
        offsets.push(offsets.last().unwrap() + item.len());
    }
    let max = *offsets.last().unwrap();
    let off_size = if max <= 0xFF {
        1
    } else if max <= 0xFFFF {
        2
    } else {
        3
    };
    let mut out = Vec::new();
    out.extend((items.len() as u32).to_be_bytes());
    out.push(off_size as u8);
    for off in &offsets {
        let bytes = (*off as u32).to_be_bytes();
        out.extend_from_slice(&bytes[4 - off_size..]);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

pub fn dict_int(out: &mut Vec<u8>, value: i64) {
    if (-107..=107).contains(&value) {
        out.push((value + 139) as u8);
    } else if (108..=1131).contains(&value) {
        let a = value - 108;
        out.push((247 + a / 256) as u8);
        out.push((a % 256) as u8);
    } else if (-1131..=-108).contains(&value) {
        let a = -value - 108;
        out.push((251 + a / 256) as u8);
        out.push((a % 256) as u8);
    } else if (-32768..=32767).contains(&value) {
        out.push(28);
        out.extend_from_slice(&(value as i16).to_be_bytes());
    } else {
        out.push(29);
        out.extend_from_slice(&(value as i32).to_be_bytes());
    }
}

pub fn dict_long_int(out: &mut Vec<u8>, value: i64) {
    out.push(29);
    out.extend_from_slice(&(value as i32).to_be_bytes());
}

pub fn dict_op(out: &mut Vec<u8>, op: u16) {
    if op >= 0x0C00 {
        out.push(12);
        out.push((op & 0xFF) as u8);
    } else {
        out.push(op as u8);
    }
}

pub fn private_dict(ops: &[(u16, Vec<i64>)], with_local_subrs: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (op, values) in ops {
        for value in values {
            dict_int(&mut out, *value);
        }
        dict_op(&mut out, *op);
    }
    if with_local_subrs {
        // The Subrs offset points just past the Private DICT; its own five-byte
        // operand keeps the length stable.
        let offset = out.len() + 6;
        dict_long_int(&mut out, offset as i64);
        out.push(19);
    }
    out
}

pub fn build_cff1(
    charstrings: &[&[u8]],
    private_ops: &[(u16, Vec<i64>)],
    global_subrs: Option<&[u8]>,
    local_subrs: Option<&[u8]>,
) -> Vec<u8> {
    let name = cff_index(&[b"TestCFF"]);
    let strings = cff_index(&[]);
    let gsubrs = global_subrs
        .map(<[u8]>::to_vec)
        .unwrap_or_else(|| cff_index(&[]));
    let charset = if charstrings.len() > 1 {
        let mut c = vec![0u8];
        c.resize(1 + 2 * (charstrings.len() - 1), 0);
        c
    } else {
        Vec::new()
    };
    let charstrings_index = cff_index(charstrings);
    let has_local = local_subrs.is_some_and(|s| !s.is_empty());
    let private = private_dict(private_ops, has_local);

    // The Top DICT always uses five-byte operands for offsets, so its length
    // does not depend on the offset values.
    let top_len = 23usize;
    let top_index_len = 2 + 1 + 2 + top_len;
    let post_top = 4 + name.len() + top_index_len + strings.len() + gsubrs.len();
    let charset_off = post_top;
    let charstrings_off = charset_off + charset.len();
    let private_off = charstrings_off + charstrings_index.len();

    let mut top = Vec::new();
    dict_long_int(&mut top, charset_off as i64);
    top.push(15);
    dict_long_int(&mut top, charstrings_off as i64);
    top.push(17);
    dict_long_int(&mut top, private.len() as i64);
    dict_long_int(&mut top, private_off as i64);
    top.push(18);
    assert_eq!(top.len(), top_len);
    let top_index = cff_index(&[&top]);
    assert_eq!(top_index.len(), top_index_len);

    let mut out = vec![1, 0, 4, 1];
    out.extend_from_slice(&name);
    out.extend_from_slice(&top_index);
    out.extend_from_slice(&strings);
    out.extend_from_slice(&gsubrs);
    out.extend_from_slice(&charset);
    out.extend_from_slice(&charstrings_index);
    out.extend_from_slice(&private);
    if let Some(local) = local_subrs {
        if has_local {
            out.extend_from_slice(local);
        }
    }
    out
}

pub fn build_cff2(
    charstrings: &[&[u8]],
    global_subrs: Option<&[u8]>,
    private_ops: Option<&[(u16, Vec<i64>)]>,
) -> Vec<u8> {
    let gsubrs = global_subrs
        .map(<[u8]>::to_vec)
        .unwrap_or_else(|| cff2_index(&[]));
    let charstrings_index = cff2_index(charstrings);

    let top_len = if private_ops.is_some() { 13 } else { 6 };
    let charstrings_off = 5 + top_len + gsubrs.len();
    let mut top = Vec::new();
    dict_long_int(&mut top, charstrings_off as i64);
    top.push(17);

    if let Some(ops) = private_ops {
        let private = private_dict(ops, false);
        let fd_dict_len = 11; // [size, offset] five-byte operands + op 18
        let fd_index_len = 4 + 1 + 2 + fd_dict_len;
        let fd_array_off = charstrings_off + charstrings_index.len();
        let private_off = fd_array_off + fd_index_len;

        dict_long_int(&mut top, fd_array_off as i64);
        dict_op(&mut top, 0x0C24); // FDArray (12 36)
        assert_eq!(top.len(), top_len);

        let mut fd = Vec::new();
        dict_long_int(&mut fd, private.len() as i64);
        dict_long_int(&mut fd, private_off as i64);
        fd.push(18);
        assert_eq!(fd.len(), fd_dict_len);
        let fd_index = cff2_index(&[&fd]);
        assert_eq!(fd_index.len(), fd_index_len);

        let mut out = vec![2, 0, 5];
        out.extend((top_len as u16).to_be_bytes());
        out.extend_from_slice(&top);
        out.extend_from_slice(&gsubrs);
        out.extend_from_slice(&charstrings_index);
        out.extend_from_slice(&fd_index);
        out.extend_from_slice(&private);
        return out;
    }
    let mut out = vec![2, 0, 5];
    out.extend((top_len as u16).to_be_bytes());
    out.extend_from_slice(&top);
    out.extend_from_slice(&gsubrs);
    out.extend_from_slice(&charstrings_index);
    out
}

pub fn hintmask_endchar() -> &'static [u8] {
    &[139, 203, 1, 19, 0x80, 14]
}

/// An OpenType/CFF font with `head`, `hhea`, `maxp`, `hmtx`, a `post` naming
/// the glyphs, and the given CFF table.
pub fn cff_font(num_glyphs: u16, names: &[&str], cff: Vec<u8>) -> Vec<u8> {
    sfnt(
        *b"OTTO",
        &[
            (b"head", head(0)),
            (b"hhea", hhea(num_glyphs)),
            (b"maxp", maxp_truetype(num_glyphs)),
            (b"hmtx", hmtx(num_glyphs)),
            (b"post", post_v2(names)),
            (b"cmap", minimal_cmap()),
            (b"CFF ", cff),
        ],
    )
}
