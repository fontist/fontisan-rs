#!/usr/bin/env python3
"""Generates the ISO/IEC 14496-22:2026 (OpenType 5th edition) test fixtures.

Run from this directory:  python3 gen_fixtures.py
Writes: cubic.ttf, avar2.ttf, varc.ttf, wide.ttf
The standard metadata tables (name, OS/2) come from fontTools' FontBuilder;
every table touched by the 5th edition is built byte-by-byte here so the
fixtures pin exact structures.
"""
import io
import os
import struct

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

HERE = os.path.dirname(os.path.abspath(__file__))
FIXED_1_0 = 0x00010000


def u16(v):
    return struct.pack(">H", v & 0xFFFF)


def i16(v):
    return struct.pack(">h", v)


def u32(v):
    return struct.pack(">I", v & 0xFFFFFFFF)


def i32(v):
    return struct.pack(">i", v)


def u24(v):
    return struct.pack(">I", v)[1:]


def fixed(v):
    return i32(int(round(v * 65536)))


def table_checksum(data):
    d = data + b"\0" * ((4 - len(data) % 4) % 4)
    total = 0
    for i in range(0, len(d), 4):
        total = (total + struct.unpack(">I", d[i:i + 4])[0]) & 0xFFFFFFFF
    return total


def build_sfnt(tables):
    """tables: dict[bytes, bytes] -> sfnt bytes (sorted directory, checksums)."""
    tags = sorted(tables.keys())
    n = len(tags)
    if n:
        p = 1
        while p * 2 <= n:
            p *= 2
        search_range = p * 16
        entry_selector = p.bit_length() - 1
        range_shift = n * 16 - search_range
    else:
        search_range = entry_selector = range_shift = 0
    head = bytearray(tables[b"head"])
    head[8:12] = b"\0\0\0\0"
    tables = dict(tables)
    tables[b"head"] = bytes(head)
    off = 12 + 16 * n
    directory = []
    body = bytearray()
    for tag in tags:
        data = tables[tag]
        directory.append(tag + u32(table_checksum(data)) + u32(off) + u32(len(data)))
        body += data
        pad = (4 - len(data) % 4) % 4
        body += b"\0" * pad
        off += len(data) + pad
    out = bytearray(FIXED_1_0.to_bytes(4, "big") + u16(n) + u16(search_range)
                    + u16(entry_selector) + u16(range_shift))
    for d in directory:
        out += d
    out += body
    # checkSumAdjustment
    if b"head" in tables:
        adj = (0xB1B0AFBA - table_checksum(bytes(out))) & 0xFFFFFFFF
        head_off = None
        for i, tag in enumerate(tags):
            if tag == b"head":
                head_off = 12 + 16 * i
                break
        he = out[head_off:head_off + 16]
        data_off = struct.unpack(">I", he[8:12])[0]
        out[data_off + 8:data_off + 12] = u32(adj)
    return bytes(out)


def base_metadata():
    """name, OS/2 bytes from fontTools with valid Windows+Mac English records."""
    fb = FontBuilder(1000, isTTF=True)
    fb.setupGlyphOrder([".notdef"])
    fb.setupCharacterMap({})
    pen = TTGlyphPen(None)
    pen.moveTo((0, 0)); pen.lineTo((500, 0)); pen.lineTo((250, 500)); pen.closePath()
    fb.setupGlyf({".notdef": pen.glyph()})
    fb.setupHorizontalMetrics({".notdef": (500, 0)})
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupNameTable({
        "familyName": "Edition5 Test",
        "styleName": "Regular",
        "fullName": "Edition5 Test Regular",
        "psName": "Edition5Test-Regular",
        "version": "Version 1.000",
    })
    fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800,
                usWinDescent=200, usWeightClass=400, usWidthClass=5)
    fb.setupPost()
    fb.setupMaxp()
    buf = io.BytesIO()
    fb.font.save(buf)
    t = TTFont(io.BytesIO(buf.getvalue()))
    return t.getTableData("name"), t.getTableData("OS/2")


NAME, OS2 = base_metadata()


def head(x_min, y_min, x_max, y_max, index_to_loc=1, glyph_data_format=0):
    d = bytearray()
    d += i32(FIXED_1_0)          # version
    d += i32(FIXED_1_0)          # fontRevision
    d += u32(0)                  # checkSumAdjustment
    d += u32(0x5F0F3CF5)         # magicNumber
    d += u16(0x000B)             # flags
    d += u16(1000)               # unitsPerEm
    d += struct.pack(">q", 3680000000)   # created (2020)
    d += struct.pack(">q", 3680000000)   # modified
    d += i16(x_min) + i16(y_min) + i16(x_max) + i16(y_max)
    d += u16(0)                  # macStyle
    d += u16(8)                  # lowestRecPPEM
    d += i16(2)                  # fontDirectionHint
    d += i16(index_to_loc)
    d += i16(glyph_data_format)
    return bytes(d)


def hhea(ascent, descent, line_gap, advance_max, min_lsb, min_rsb, x_extent, nhm, wide=False):
    d = bytearray()
    d += i32(FIXED_1_0)
    d += i16(ascent) + i16(descent) + i16(line_gap)
    d += u16(advance_max)
    d += i16(min_lsb) + i16(min_rsb) + i16(x_extent)
    d += i16(1) + i16(0) + i16(0)        # caretSlopeRise/Run/Offset
    d += i16(0) * 4                      # reserved
    d += i16(0)                          # metricDataFormat
    d += u32(nhm) if wide else u16(nhm)
    return bytes(d)


def maxp(num_glyphs, max_points, max_contours, composite_points=0,
         composite_contours=0, max_component_elements=0, max_component_depth=0,
         wide=False):
    d = bytearray()
    d += i32(FIXED_1_0)
    if wide:
        d += u24(num_glyphs)
    else:
        d += u16(num_glyphs)
    d += u16(max_points) + u16(max_contours)
    d += u16(composite_points) + u16(composite_contours)
    d += u16(2) + u16(0) + u16(0) + u16(0) + u16(0)
    d += u16(64) + u16(0)
    d += u16(max_component_elements) + u16(max_component_depth)
    return bytes(d)


def hmtx(metrics):
    d = bytearray()
    for adv, lsb in metrics:
        d += u16(adv) + i16(lsb)
    return bytes(d)


def post_v3():
    d = bytearray()
    d += i32(0x00030000)   # version 3.0
    d += i32(0)            # italicAngle
    d += i16(-100)         # underlinePosition
    d += i16(50)           # underlineThickness
    d += u32(0)            # isFixedPitch
    d += u32(0) * 4        # min/max mem
    return bytes(d)


def cmap4(mapping):
    """mapping: dict codepoint -> gid (BMP only)."""
    codes = sorted(mapping)
    segs = [(c, c, (mapping[c] - c) & 0xFFFF) for c in codes]
    segs.append((0xFFFF, 0xFFFF, 1))
    n = len(segs)
    p = 1
    while p * 2 <= n:
        p *= 2
    sr, es, rs = p * 2, p.bit_length() - 1, n * 2 - p * 2
    length = 16 + 8 * n
    d = bytearray()
    d += u16(4) + u16(length) + u16(0)
    d += u16(n * 2) + u16(sr) + u16(es) + u16(rs)
    for s, e, _ in segs:
        d += u16(e)
    d += u16(0)
    for s, e, _ in segs:
        d += u16(s)
    for s, e, delta in segs:
        d += u16(delta)
    for _ in segs:
        d += u16(0)
    return bytes(d)


def cmap_table(mapping):
    sub = cmap4(mapping)
    d = bytearray()
    d += u16(0) + u16(1)
    d += u16(3) + u16(1) + u32(12)
    d += sub
    return bytes(d)


def fvar(axes):
    """axes: list of (tag bytes, min, default, max)."""
    d = bytearray()
    d += u16(1) + u16(0)
    d += u16(16) + u16(0)
    d += u16(len(axes)) + u16(20) + u16(0) + u16(4)
    for i, (tag, mn, df, mx) in enumerate(axes):
        d += tag + fixed(mn) + fixed(df) + fixed(mx) + u16(0) + u16(256 + i)
    return bytes(d)


def simple_glyph(contours_flags_coords):
    """contours: list of list of (x, y, flagbyte). Encodes int16 deltas."""
    pts = [p for c in contours_flags_coords for p in c]
    xs = [p[0] for p in pts]
    ys = [p[1] for p in pts]
    bbox = (min(xs), min(ys), max(xs), max(ys))
    d = bytearray()
    d += i16(len(contours_flags_coords))
    for v in bbox:
        d += i16(v)
    end = -1
    for c in contours_flags_coords:
        end += len(c)
        d += u16(end)
    d += u16(0)  # instructions
    flags = bytearray()
    dxs = bytearray()
    dys = bytearray()
    px = py = 0
    for x, y, f in pts:
        dx = x - px
        dy = y - py
        if dx == 0:
            f |= 0x10
        else:
            dxs += i16(dx)
        if dy == 0:
            f |= 0x20
        else:
            dys += i16(dy)
        flags.append(f)
        px, py = x, y
    d += flags + dxs + dys
    return bytes(d), bbox


def composite_glyph(components, bbox):
    """components: list of (flags, gid, arg1, arg2). gid 24-bit if flag 0x2000."""
    d = bytearray()
    d += i16(-1)
    for v in bbox:
        d += i16(v)
    for k, (flags, gid, a1, a2) in enumerate(components):
        if k + 1 < len(components):
            flags |= 0x0020
        flags |= 0x0003  # ARG_1_AND_2_ARE_WORDS | ARGS_ARE_XY_VALUES
        d += u16(flags)
        if flags & 0x2000:
            d += u24(gid)
        else:
            d += u16(gid)
        if flags & 0x0001:
            d += i16(a1) + i16(a2)
        else:
            d += struct.pack(">bb", a1, a2)
    return bytes(d)


def glyf_loca(glyphs, long_format=False):
    """glyphs: list of glyph bytes (empty = empty glyph). Returns glyf, loca, offsets."""
    glyf = bytearray()
    offs = [0]
    for g in glyphs:
        if g:
            glyf += g
            while len(glyf) % 4:
                glyf += b"\0"
        offs.append(len(glyf))
    loca = bytearray()
    for o in offs:
        loca += u32(o) if long_format else u16(o // 2)
    return bytes(glyf), bytes(loca), offs


def gvar_empty(glyph_count, axes=1):
    """gvar with no per-glyph variation data (long offsets, legacy layout)."""
    n = glyph_count + 1
    array_off = 20 + 4 * n
    d = bytearray()
    d += i32(FIXED_1_0)
    d += u16(axes) + u16(0) + u32(0)
    d += u16(glyph_count)
    d += u16(1)          # LONG_OFFSETS
    d += u32(array_off)
    for _ in range(n):
        d += u32(0)
    return bytes(d)


def gvar_all_zero_small(glyph_count, axes=1):
    return gvar_empty(glyph_count, axes)


# ---- fixtures ------------------------------------------------------------

def write(name, data):
    path = os.path.join(HERE, name)
    with open(path, "wb") as f:
        f.write(data)
    print(name, len(data), "bytes")


def make_cubic():
    # glyph 1: mixed conic + cubic contour; glyph 2: pure cubic; glyph 3: composite of 1.
    g1, b1 = simple_glyph([[
        (278, 710, 0x01),
        (278, 470, 0x01),
        (300, 500, 0x80),   # cubic off-curve
        (800, 500, 0x80),   # cubic off-curve
        (998, 470, 0x01),
        (998, 710, 0x01),
    ]])
    g2, b2 = simple_glyph([[
        (0, 0, 0x01),
        (100, 200, 0x80),
        (300, 200, 0x80),
        (400, 0, 0x01),
    ]])
    g3 = composite_glyph([(0, 1, 0, 0)], b1)
    glyphs = [b"", g1, g2, g3]
    glyf, loca, offs = glyf_loca(glyphs, long_format=True)
    tables = {
        b"head": head(0, 0, 998, 710, index_to_loc=1, glyph_data_format=1),
        b"hhea": hhea(800, -200, 0, 500, 0, 0, 0, 4),
        b"maxp": maxp(4, 6, 1, max_component_elements=1, max_component_depth=1),
        b"hmtx": hmtx([(500, 0), (500, 278), (500, 0), (500, 278)]),
        b"name": NAME,
        b"OS/2": OS2,
        b"post": post_v3(),
        b"cmap": cmap_table({0x41: 1, 0x42: 2, 0x43: 3}),
        b"glyf": glyf,
        b"loca": loca,
    }
    write("cubic.ttf", build_sfnt(tables))


def make_avar2():
    # glyph 1: triangle; glyph 2: square; gvar tuple peak (wght=0, wdth=1)
    # moves all x deltas by +100; avar v2 makes wdth=0.5 -> 0.75, so the
    # instance at wght=900 wdth=150 moves x by 75 (75 not 50).
    g1, b1 = simple_glyph([[
        (100, 200, 0x01), (500, 0, 0x01), (250, -200, 0x01)
    ]])
    g2, b2 = simple_glyph([[
        (0, 0, 0x01), (400, 0, 0x01), (400, 400, 0x01), (0, 400, 0x01)
    ]])
    glyphs = [b"", g1, g2]
    glyf, loca, offs = glyf_loca(glyphs, long_format=True)
    # gvar: long offsets, glyph 1 has one all-points tuple: peak axis0=0,
    # axis1=1, x deltas +100 x7, y deltas 0 x7.
    n = 3 + 4  # points + phantom
    # private point numbers [0, 1, 2] (not the 4 phantom points), x deltas
    # +100 on each, y deltas zero.
    serialized = bytes([0x03, 0x02, 0x00, 0x01, 0x01, 0x02]) + bytes([100] * 3) + bytes([0x82])
    tuple_header = u16(len(serialized)) + u16(0xA000) + i16(0) + i16(16384)
    glyph_data = u16(1) + u16(4 + len(tuple_header)) + tuple_header + serialized
    # Legacy gvar header: version, axisCount, sharedTupleCount,
    # sharedTuplesOffset, glyphCount u16, flags long, arrayOffset.
    array_off = 20 + 4 * (3 + 1)
    offs_arr = [0, 0, len(glyph_data), len(glyph_data)]  # gid0 empty, gid1 data, gid2 empty
    gv = bytearray()
    gv += i32(FIXED_1_0) + u16(2) + u16(0) + u32(0)
    gv += u16(3) + u16(1) + u32(array_off)
    for o in offs_arr:
        gv += u32(o)
    gv += glyph_data
    gvar = bytes(gv)
    # avar v2
    seg = []
    for _ in range(2):
        seg.append(u16(3) + i16(-16384) + i16(-16384) + i16(0) + i16(0) + i16(16384) + i16(16384))
    av = bytearray()
    av += u16(2) + u16(0) + u16(0) + u16(2)
    for s in seg:
        av += s
    map_off_pos = len(av)
    av += u32(0) + u32(0)
    # DeltaSetIndexMap format 0 entryFormat 0 mapCount 2 entries [0,1]
    map_off = len(av)
    av += bytes([0, 0]) + u16(2) + bytes([0, 1])
    store_off = len(av)
    store = bytearray()
    store += u16(1) + u32(12) + u16(1)
    data_off_pos = len(store)
    store += u32(0)
    store += u16(2) + u16(2)  # axisCount, regionCount
    # region 0: axis0 (0,1,1), axis1 (0,0,0)
    store += i16(0) + i16(16384) + i16(16384) + i16(0) + i16(0) + i16(0)
    # region 1: axis0 (0,0,0), axis1 (0,1,1)
    store += i16(0) + i16(0) + i16(0) + i16(0) + i16(16384) + i16(16384)
    data_off = len(store)
    store += u16(2) + u16(2) + u16(2)  # itemCount 2, wordDeltaCount 2, regionIndexCount 2
    store += u16(0) + u16(1)           # regionIndexes
    store += i16(0) + i16(0)           # item 0 (axis 0): zero
    store += i16(4096) + i16(0)        # item 1 (axis 1): +0.25 from region 0
    store[data_off_pos:data_off_pos + 4] = u32(data_off)
    av[map_off_pos:map_off_pos + 4] = u32(map_off)
    av[map_off_pos + 4:map_off_pos + 8] = u32(store_off)
    av += store
    tables = {
        b"head": head(0, -200, 500, 400, index_to_loc=1),
        b"hhea": hhea(800, -200, 0, 500, 0, 0, 0, 3),
        b"maxp": maxp(3, 4, 1),
        b"hmtx": hmtx([(500, 0), (500, 100), (500, 0)]),
        b"name": NAME,
        b"OS/2": OS2,
        b"post": post_v3(),
        b"cmap": cmap_table({0x41: 1, 0x42: 2}),
        b"glyf": glyf,
        b"loca": loca,
        b"fvar": fvar([(b"wght", 100, 400, 900), (b"wdth", 50, 100, 200)]),
        b"avar": bytes(av),
        b"gvar": gvar,
    }
    write("avar2.ttf", build_sfnt(tables))


def cff2_index(entries):
    out = bytearray()
    out += u32(len(entries))
    if not entries:
        return bytes(out)
    data_size = sum(len(e) for e in entries)
    maxoff = data_size + 1
    off_size = 1 if maxoff <= 0xFF else 2 if maxoff <= 0xFFFF else 3 if maxoff <= 0xFFFFFF else 4
    out.append(off_size)
    offs = [1]
    for e in entries:
        offs.append(offs[-1] + len(e))
    for o in offs:
        out += o.to_bytes(off_size, "big")
    for e in entries:
        out += e
    return bytes(out)


def make_varc():
    g1, b1 = simple_glyph([[(0, 0, 0x01), (100, 0, 0x01), (50, 100, 0x01)]])
    g2, b2 = simple_glyph([[(0, 0, 0x01), (80, 0, 0x01), (80, 80, 0x01), (0, 80, 0x01)]])
    glyphs = [b"", g1, g2, b"", b""]
    glyf, loca, offs = glyf_loca(glyphs, long_format=True)

    # axisIndicesList: one entry: [axis 0] as packed deltas (i8 run 1, value 0).
    axis_indices = cff2_index([bytes([0x00, 0x00])])
    # ConditionList: one format-1 condition: axis 0 in [0.0, 0.5].
    cond = u16(1) + u16(0) + i16(0) + i16(0x2000)
    cond_list = u32(1) + u32(8) + cond
    # MultiItemVariationStore: one sparse region (axis 0: 0..1..1), one
    # MultiItemVariationData with one delta set of [40, 0] (translate deltas).
    store = bytearray()
    store += u16(1) + u32(12) + u16(1)
    data_off_pos = len(store)
    store += u32(0)
    # region list at offset 12: regionCount=1, regionOffset=8 (rel to list),
    # region at list+8: axisCount=1, axisOffset=8 (rel to region), axis coords
    store += u32(1) + u32(8)
    store += u16(1) + u32(6)
    store += u16(0) + i16(0) + i16(16384) + i16(16384)
    data_off = len(store)
    store += bytes([1]) + u16(1) + u16(0) + u32(9)
    # deltaSets INDEX at data_off+9: 1 entry of packed deltas: i16 run 2:
    # [40, 0]
    store += u32(1) + bytes([1, 1, 8]) + bytes([0x41]) + i16(40) + i16(0)
    store[data_off_pos:data_off_pos + 4] = u32(data_off)
    store = bytes(store)

    # Component records.
    def u32var(v):
        if v < 0x80:
            return bytes([v])
        if v < 0x4000:
            return u16(0x8000 | v)
        if v < 0x200000:
            return u24(0xC00000 | v)
        if v < 0x10000000:
            return u32(0xE0000000 | v)
        return bytes([0xF0]) + u32(v)

    # gid 3 (coverage index 0):
    # c1: HAVE_AXES | TRANSLATE_X | TRANSLATE_Y, gid 1, axis 0 value 0.5,
    #     translate (10, 20).
    c1 = (u32var(0x32) + u16(1) + u32var(0)
          + bytes([0x40]) + i16(8192) + i16(10) + i16(20))
    # c2: TRANSLATE_X | SCALE_X | SCALE_Y, gid 2, translate x 150, scale 0.5, 0.5
    c2 = (u32var(0x10 | 0x100 | 0x200) + u16(2) + i16(150)
          + i16(512) + i16(512))
    rec3 = c1 + c2
    # gid 4 (coverage index 1):
    # c1: HAVE_CONDITION | TRANSLATE_X | TRANSLATE_Y, gid 1, cond 0, (200, 0)
    d1 = u32var(0x80 | 0x10 | 0x20) + u16(1) + u32var(0) + i16(200) + i16(0)
    # c2: TRANSFORM_HAS_VARIATION | TRANSLATE_X | TRANSLATE_Y, gid 2,
    #     transformVarIndex 0, translate (0, 0)
    d2 = u32var(0x08 | 0x10 | 0x20) + u16(2) + u32var(0) + i16(0) + i16(0)
    rec4 = d1 + d2
    records = cff2_index([rec3, rec4])
    coverage = u16(1) + u16(2) + u16(3) + u16(4)

    varc = bytearray()
    varc += u16(1) + u16(0)
    cov_pos = len(varc); varc += u32(0)
    store_pos = len(varc); varc += u32(0)
    cond_pos = len(varc); varc += u32(0)
    axis_pos = len(varc); varc += u32(0)
    rec_pos = len(varc); varc += u32(0)
    off = len(varc)
    varc[cov_pos:cov_pos + 4] = u32(off); varc += coverage; off += len(coverage)
    varc[store_pos:store_pos + 4] = u32(off); varc += store; off += len(store)
    varc[cond_pos:cond_pos + 4] = u32(off); varc += cond_list; off += len(cond_list)
    varc[axis_pos:axis_pos + 4] = u32(off); varc += axis_indices; off += len(axis_indices)
    varc[rec_pos:rec_pos + 4] = u32(off); varc += records

    tables = {
        b"head": head(b1[0], b1[1], b1[2], b1[3], index_to_loc=1),
        b"hhea": hhea(800, -200, 0, 500, 0, 0, 0, 5),
        b"maxp": maxp(5, 4, 1),
        b"hmtx": hmtx([(500, 0), (500, 0), (500, 0), (500, 0), (500, 0)]),
        b"name": NAME,
        b"OS/2": OS2,
        b"post": post_v3(),
        b"cmap": cmap_table({0x41: 1, 0x42: 2, 0x43: 3, 0x44: 4}),
        b"glyf": glyf,
        b"loca": loca,
        b"fvar": fvar([(b"wght", 100, 400, 900)]),
        b"gvar": gvar_empty(5, 1),
        b"VARC": bytes(varc),
    }
    write("varc.ttf", build_sfnt(tables))


def make_wide():
    COUNT = 65537  # gids 0..65536; gid 65536 is the first beyond the 16-bit range
    g1 = composite_glyph([(0x2000, 65536, 50, 25)], (50, 25, 450, 425))
    g2, b2 = simple_glyph([[(0, 0, 0x01), (200, 0, 0x01), (100, 200, 0x01)]])
    gbig, bbig = simple_glyph([[
        (0, 0, 0x01), (400, 0, 0x01), (400, 400, 0x01), (0, 400, 0x01)
    ]])
    glyphs = [b""] * COUNT
    glyphs[1] = g1
    glyphs[2] = g2
    glyphs[65536] = gbig
    glyf, loca, offs = glyf_loca(glyphs, long_format=False)
    assert len(glyf) < 0x1FFFE

    # GVAR (extended): axis wght; glyph 65536 has one all-points tuple with
    # peak wght=1 and x deltas +10 (8 points: 4 outline + 4 phantom).
    # private point numbers [0, 1, 2, 3] (the four outline points, not the
    # phantom points), x deltas +10 each, y deltas zero.
    serialized = bytes([0x04, 0x03, 0x00, 0x01, 0x01, 0x01, 0x03]) + bytes([10] * 4) + bytes([0x83])
    tuple_header = u16(len(serialized)) + u16(0xA000) + i16(16384)
    glyph_data = u16(1) + u24(5 + len(tuple_header)) + tuple_header + serialized
    if len(glyph_data) % 2:
        glyph_data += b"\0"
    arr_entries = [0] * (COUNT + 1)
    arr_entries[COUNT] = len(glyph_data) // 2  # short offsets are u16 * 2
    array_off = 21 + 2 * (COUNT + 1)
    gv = bytearray()
    gv += i32(FIXED_1_0) + u16(1) + u16(0) + u32(0)
    gv += u24(COUNT) + u16(0) + u32(array_off)
    for o in arr_entries:
        gv += u16(o)
    gv += glyph_data
    gvar = bytes(gv)

    # DMAP: format 12 (U+0041 -> gid 65536) and format 15 UVS (U+0041 with
    # selector U+E0100 -> gid 1).
    f12 = (u16(12) + u16(0) + u32(28) + u32(0) + u32(1)
           + u32(0x41) + u32(0x41) + u32(65536))
    nondef = u32(1) + u24(0x41) + u24(1)
    f15_len = 10 + 11 + len(nondef)
    f15 = (u16(15) + u32(f15_len) + u32(1)
           + u24(0xE0100) + u32(0) + u32(21) + nondef)
    dmap = bytearray()
    dmap += u16(0) + u16(2)
    dmap += u16(3) + u16(10) + u32(4 + 2 * 8)
    dmap += u16(0) + u16(5) + u32(4 + 2 * 8 + len(f12))
    dmap += f12 + f15

    nhm = 1
    hmtx_bytes = bytearray()
    hmtx_bytes += u16(500) + i16(0)  # one long metric (all glyphs repeat advance)
    for gid in range(1, COUNT):
        hmtx_bytes += i16(0)         # trailing LSBs

    tables = {
        b"head": head(0, 0, 450, 425, index_to_loc=0),
        b"HHEA": hhea(800, -200, 0, 500, 0, 0, 0, nhm, wide=True),
        b"MAXP": maxp(COUNT, 4, 1, max_component_elements=1,
                      max_component_depth=1, wide=True),
        b"HMTX": bytes(hmtx_bytes),
        b"name": NAME,
        b"OS/2": OS2,
        b"post": post_v3(),
        b"DMAP": bytes(dmap),
        b"GLYF": glyf,
        b"LOCA": loca,
        b"fvar": fvar([(b"wght", 100, 400, 900)]),
        b"GVAR": gvar,
    }
    write("wide.ttf", build_sfnt(tables))


if __name__ == "__main__":
    make_cubic()
    make_avar2()
    make_varc()
    make_wide()
