#!/usr/bin/env python3
"""Generate fuzz/seeds/colrv1-var-mini.ttf from vf-mini-SourceSans3VF-Upright.ttf.

The seed is the small variable TrueType seed plus a CPAL v0 palette and a
COLR v1 table exercising the variation paths: PaintVarSolid, PaintVarTransform
(VarAffine2x3), PaintVarLinearGradient (VarColorLine), PaintColrLayers, PaintGlyph,
ClipBoxFormat2, a DeltaSetIndexMap (format 0, reversed mapping) and an
ItemVariationStore (one wght axis, one region, int16 deltas). The fuzz targets
parse the paint graph, validate references and instance the font at varied
coordinates.

Run from the repository root: python3 scripts/colrv1-seed.py
"""
import struct
from pathlib import Path

from fontTools.ttLib import sfnt

HEADER_LEN = 34
NO_VARIATION_INDEX = 0xFFFF_FFFF


def u16(v):
    return struct.pack(">H", v)


def i16(v):
    return struct.pack(">h", v)


def u24(v):
    return struct.pack(">I", v)[1:]


def u32(v):
    return struct.pack(">I", v)


def i32(v):
    return struct.pack(">i", v)


def deltas():
    d = [0] * 44
    d[0] = 32
    for i, v in enumerate([1, 2, 3, 4, 5, 6]):
        d[1 + i] = v
    d[7] = 16
    d[8] = 100
    d[9] = -0x2000
    d[10] = -50
    d[20] = 500
    d[24] = 600
    d[25] = -700
    d[30] = 20
    d[40] = -7
    d[41] = -7
    d[42] = 5
    d[43] = 5
    return d


def item_variation_store(ds):
    s = b""
    s += u16(1) + u32(12) + u16(1) + u32(22)
    s += u16(1) + u16(1) + i16(0) + i16(16384) + i16(16384)
    s += u16(len(ds)) + u16(1) + u16(1) + u16(0)
    for d in ds:
        s += i16(d)
    return s


def delta_index_map(length):
    m = bytes([0, 0x05]) + u16(length)
    return m + bytes(length - 1 - i for i in range(length))


def var_color_line():
    s = bytes([0]) + u16(2)
    s += i16(0x1000) + u16(1) + i16(0x4000) + u32(7)
    s += i16(0x2000) + u16(2) + i16(0x2000) + u32(9)
    return s


def var_linear_gradient():
    """PaintVarLinearGradient (format 5): 10..60, varIndexBase 1, VarColorLine."""
    line = var_color_line()
    header = bytes([5]) + u24(20) + b"".join(i16(v) for v in [10, 20, 30, 40, 50, 60]) + u32(1)
    return header + line


def var_transform(child):
    """PaintVarTransform (format 13): VarAffine2x3 varIndexBase 20 around child."""
    affine = b"".join(i32(v) for v in [0x10000, 0, 0, 0x10000, 0, 0]) + u32(20)
    header = bytes([13]) + u24(7) + u24(7 + len(child))
    return header + child + affine


def var_solid(palette, alpha, base):
    return bytes([3]) + u16(palette) + i16(alpha) + u32(base)


def solid(palette, alpha):
    return bytes([2]) + u16(palette) + i16(alpha)


def glyph_paint(glyph_id, child):
    return bytes([10]) + u24(6) + u16(glyph_id) + child


def build_colr():
    b = bytearray(HEADER_LEN)
    # BaseGlyphList: glyphs 1, 2, 3.
    bgl = len(b)
    b += u32(3)
    recs = []
    for gid in (1, 2, 3):
        b += u16(gid)
        recs.append(len(b))
        b += u32(0)

    # glyph 1: PaintVarSolid palette 0 alpha 0x2000 base 0.
    p1 = len(b)
    b += var_solid(0, 0x2000, 0)
    b[recs[0]:recs[0] + 4] = u32(p1 - bgl)

    # glyph 2: PaintVarTransform around PaintVarLinearGradient.
    p2 = len(b)
    b += var_transform(var_linear_gradient())
    b[recs[1]:recs[1] + 4] = u32(p2 - bgl)

    # glyph 3: PaintColrLayers 2 layers starting at LayerList index 0.
    p3 = len(b)
    b += bytes([1, 2]) + u32(0)
    b[recs[2]:recs[2] + 4] = u32(p3 - bgl)

    # LayerList: glyph 0 over PaintVarSolid base 30; glyph 1 over PaintSolid.
    ll = len(b)
    b += u32(2)
    l0 = len(b)
    b += u32(0)
    l1 = len(b)
    b += u32(0)
    lp0 = len(b)
    b += glyph_paint(0, var_solid(0, 0x2000, 30))
    lp1 = len(b)
    b += glyph_paint(1, solid(1, 0x4000))
    b[l0:l0 + 4] = u32(lp0 - ll)
    b[l1:l1 + 4] = u32(lp1 - ll)

    # ClipList: glyph range 1..3 -> ClipBoxFormat2 (10,10)-(20,20) base 40.
    cl = len(b)
    b += bytes([1]) + u32(1) + u16(1) + u16(3)
    boxf = len(b)
    b += u24(0)
    bx = len(b)
    b += bytes([2]) + i16(10) + i16(10) + i16(20) + i16(20) + u32(40)
    b[boxf:boxf + 3] = u24(bx - cl)

    ds = deltas()
    map_at = len(b)
    b += delta_index_map(len(ds))
    store_at = len(b)
    b += item_variation_store(ds)

    b[0:2] = u16(1)
    b[14:18] = u32(bgl)
    b[18:22] = u32(ll)
    b[22:26] = u32(cl)
    b[26:30] = u32(map_at)
    b[30:34] = u32(store_at)
    return bytes(b)


def build_cpal():
    entries = 4
    # CPAL v0: version, numPaletteEntries, numPalettes, numColorRecords,
    # colorRecordsArrayOffset, palette indices, BGRA color records.
    header = struct.pack(">HHHHI", 0, entries, 1, entries, 14)
    indices = u16(0)
    colors = bytes(
        [0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 0, 0, 0, 255]
    )  # red, green, blue, black (BGRA)
    return header + indices + colors


def main():
    root = Path(__file__).resolve().parent.parent
    src = root / "fuzz/seeds/vf-mini-SourceSans3VF-Upright.ttf"
    dst = root / "fuzz/seeds/colrv1-var-mini.ttf"
    with open(src, "rb") as src_file:
        reader = sfnt.SFNTReader(src_file)
        tables = {tag: reader[tag] for tag in reader.keys()}
    tables["COLR"] = build_colr()
    tables["CPAL"] = build_cpal()
    with open(dst, "wb") as out:
        writer = sfnt.SFNTWriter(out, len(tables))
        for tag, data in tables.items():
            writer[tag] = data
        writer.close()
    print(f"wrote {dst} ({dst.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
