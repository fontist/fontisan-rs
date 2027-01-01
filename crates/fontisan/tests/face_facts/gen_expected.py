#!/usr/bin/env python3
"""Generate face_facts/expected.json from fontTools (an independent oracle).

Run from the repository root with the corpus fetched:

    FONTISAN_CORPUS_DIR=/path/to/fontisan/.corpus/fontisan \
        python3 crates/fontisan/tests/face_facts/gen_expected.py

The values follow the documented rules of the DesignCraft split (names helpers,
kind/PANOSE classification, menu group, line/vertical metrics, em/ICF boxes,
feature inventory, TN #5902 instance names) computed straight from the tables.
"""
import json
import math
import os
import sys

from fontTools.ttLib import TTFont

HERE = os.path.dirname(os.path.abspath(__file__))
CORPUS = os.environ.get(
    "FONTISAN_CORPUS_DIR",
    os.path.join(HERE, "..", "..", "..", "..", ".corpus", "fontisan"),
)
FONTS = os.path.join(CORPUS, "corpus", "fonts")


def family_records(t):
    n = t["name"]
    out = []
    for r in n.names:
        if r.platformID in (0, 3) or (r.platformID == 1):
            out.append(r)
    return out


def decode(r):
    try:
        return r.toUnicode()
    except Exception:
        return None


def english_or_first(t, ids):
    n = t["name"]
    for nid in ids:
        recs = [r for r in n.names if r.nameID == nid][:256]
        best = None
        for idx, r in enumerate(recs):
            lang = r.langID
            if r.platformID == 3 and lang == 0x409:
                best = (3, r)
                break
            if r.platformID == 1 and lang == 0:
                rank = 2
            elif r.platformID == 0:
                rank = 1
            else:
                rank = 0
            if best is None or rank > best[0]:
                best = (rank, r)
        if best is not None:
            s = decode(best[1])
            if s is not None and s != "":
                return s
    return None


def aliases(t, ids):
    n = t["name"]
    seen = 0
    names = []
    for nid in ids:
        for r in n.names:
            if r.nameID != nid:
                continue
            if seen >= 256:
                break
            seen += 1
            s = decode(r)
            if s is not None and s.strip() != "":
                names.append(s[:256])
    return sorted(set(names))


def lang_key(r):
    if r.platformID == 1:
        return "mac:%d" % r.langID
    if r.platformID == 3:
        return "win:%d" % r.langID
    return "plat:%d" % r.platformID


def legacy_family_differs(t):
    n = t["name"]
    legacy = {}
    for r in n.names:
        if r.nameID == 1 and decode(r) and decode(r).strip():
            legacy.setdefault(lang_key(r), []).append(decode(r)[:256])
    for r in n.names:
        if r.nameID == 16:
            v = decode(r)
            if not v or not v.strip():
                continue
            key = lang_key(r)
            if key in legacy and not any(v.lower() == lv.lower() for lv in legacy[key]):
                return True
    return False


def face_names(t):
    family = english_or_first(t, [16, 1])
    style = english_or_first(t, [17, 2]) or "Regular"
    split = legacy_family_differs(t)
    has17 = any(r.nameID == 17 for r in t["name"].names)
    style_ids = [17] if (split and has17) else [17, 2]
    wwf = english_or_first(t, [21])
    wws = None
    if wwf:
        wss = english_or_first(t, [22]) or "Regular"
        if wwf.lower() != family.lower() or wss.lower() != style.lower():
            wws = [wwf, wss]
    return {
        "family": family,
        "style": style,
        "legacy_family": english_or_first(t, [1]),
        "legacy_style": english_or_first(t, [2]),
        "legacy_family_split": split,
        "wws": wws,
        "family_aliases": aliases(t, [16, 1]),
        "style_aliases": aliases(t, style_ids),
        "full_name": english_or_first(t, [4]),
        "postscript_name": english_or_first(t, [6]),
    }


def read_kind(t):
    tags = set(t.keys())
    if tags & {"COLR", "SVG ", "CBDT", "sbix"}:
        fmt = "color"
    elif "fvar" in tags:
        fmt = "variable"
    elif "CFF " in tags or "CFF2" in tags:
        fmt = "opentype"
    else:
        fmt = "truetype"
    o = t["OS/2"]
    p = o.panose
    panose = [p.bFamilyType, p.bSerifStyle, p.bWeight, p.bProportion, p.bContrast,
              p.bStrokeVariation, p.bArmStyle, p.bLetterForm, p.bMidline, p.bXHeight]
    return fmt, panose, o.sFamilyClass >> 8, t["post"].isFixedPitch != 0


def classify(panose, ibm, fixed, family):
    name = family.lower()

    def named(words):
        return any(w in name for w in words)

    if fixed or (panose[0] == 2 and panose[3] == 9) or named(["mono", "courier", " code"]):
        return "monospaced"
    if panose[0] == 3:
        return "script"
    if panose[0] == 4:
        return "decorative"
    if panose[0] == 5:
        return "symbol"
    if panose[0] == 2:
        if panose[1] == 6:
            return "slab_serif"
        if 2 <= panose[1] <= 10:
            return "serif"
        if 11 <= panose[1] <= 15:
            return "sans_serif"
    if ibm in (1, 2, 3, 7):
        return "serif"
    if ibm in (4, 5):
        return "slab_serif"
    if ibm == 8:
        return "sans_serif"
    if ibm == 9:
        return "decorative"
    if ibm == 10:
        return "script"
    if ibm == 12:
        return "symbol"
    if named(["slab"]):
        return "slab_serif"
    if named(["sans", "grotesk", "grotesque", "gothic", "helvetica", "arial"]):
        return "sans_serif"
    if named(["script", "hand", "brush"]):
        return "script"
    if named(["serif"]):
        return "serif"
    return "other"


def group_of_language(platform, language):
    if platform == 3:
        if language == 0x0411:
            return "japanese"
        if language in (0x0804, 0x1004):
            return "chinese_simplified"
        if language in (0x0404, 0x0C04, 0x1404):
            return "chinese_traditional"
        if language == 0x0412:
            return "korean"
    if platform == 1:
        return {11: "japanese", 33: "chinese_simplified", 19: "chinese_traditional", 23: "korean"}.get(language)
    return None


ORDER = ["western", "japanese", "chinese_simplified", "chinese_traditional", "korean"]


def group_info(t, family):
    o = t["OS/2"]
    if o.version >= 1:
        r1, r2 = o.ulCodePageRange1, o.ulCodePageRange2
    else:
        r1, r2 = 0, 0
    pages = None
    if r1 != 0 or r2 != 0:
        pages = []
        for bit, g in [(17, "japanese"), (18, "chinese_simplified"), (19, "korean"),
                       (20, "chinese_traditional"), (21, "korean")]:
            if r1 & (1 << bit):
                pages.append(g)
        pages = sorted(set(pages), key=ORDER.index)
    name_groups = []
    for r in t["name"].names[:512]:
        if r.nameID in (16, 1):
            g = group_of_language(r.platformID, r.langID)
            if g:
                name_groups.append(g)
    group = None
    if name_groups:
        group = min(name_groups, key=ORDER.index)
    elif pages is not None:
        if pages:
            group = pages[0]
        else:
            group = "western"
    else:
        group = None
    native = None
    if group and group != "western":
        for nid in (16, 1):
            for r in t["name"].names[:512]:
                if r.nameID != nid:
                    continue
                if r.platformID != 0 and not (r.platformID == 3 and r.platEncID in (0, 1, 10)):
                    continue
                if group_of_language(r.platformID, r.langID) != group:
                    continue
                s = decode(r)
                if s is None:
                    continue
                s = s[:256].strip()
                if s:
                    native = s if s != family else None
                    break
            if native is not None:
                break
    return {"group": group or "western", "native": native}


def line_metrics(t):
    head = t["head"]
    os2 = t["OS/2"]
    hhea = t["hhea"]
    upem = head.unitsPerEm
    use_typo = bool(os2.fsSelection & 0x80)
    if use_typo:
        ascent, descent, leading = os2.sTypoAscender, os2.sTypoDescender, os2.sTypoLineGap
    else:
        ascent, descent, leading = hhea.ascent, hhea.descent, hhea.lineGap
        if ascent == 0 and descent == 0:
            if os2.sTypoAscender != 0 or os2.sTypoDescender != 0:
                ascent, descent, leading = os2.sTypoAscender, os2.sTypoDescender, os2.sTypoLineGap
            else:
                ascent, descent, leading = os2.usWinAscent, -os2.usWinDescent, 0
    ascent = abs(ascent)
    descent = -abs(descent)
    typo = os2.sTypoAscender if 0 < os2.sTypoAscender <= 4 * upem else ascent
    cap = os2.sCapHeight if 0 < os2.sCapHeight <= 4 * upem else ascent * 0.72
    xh = os2.sxHeight if 0 < os2.sxHeight <= 4 * upem else ascent * 0.5
    return {
        "units_per_em": upem,
        "ascent": ascent,
        "descent": descent,
        "leading": leading,
        "typo_ascent": typo,
        "cap_height": cap,
        "x_height": xh,
    }


def base_values(t):
    if "BASE" not in t:
        return None
    b = t["BASE"].table
    h = b.HorizAxis
    tags = h.BaseTagList.BaselineTag
    recs = h.BaseScriptList.BaseScriptRecord

    def rank(tag):
        for i, x in enumerate((b"hani", b"kana", b"DFLT")):
            if tag == x:
                return i
        return 3

    def box(bottom_tag, top_tag):
        bi = tags.index(bottom_tag) if bottom_tag in tags else None
        ti = tags.index(top_tag) if top_tag in tags else None
        if bi is None and ti is None:
            return None
        order = sorted(recs, key=lambda r: rank(r.BaseScriptTag))
        for r in order:
            vals = r.BaseScript.BaseValues
            if vals is None or vals.BaseCoord is None:
                continue
            c = lambda i: float(vals.BaseCoord[i].Coordinate) if i is not None and i < len(vals.BaseCoord) else None
            pair = (c(bi), c(ti))
            if pair[0] is not None or pair[1] is not None:
                return pair
        return None

    return tags, box


def vertical(t, family):
    upem = t["head"].unitsPerEm
    tags, box = base_values(t) or ([], lambda a, b: None)
    em = None
    src = "assumed"
    r = box("ideo", "idtp")
    if r:
        bottom, top = r
        if bottom is not None and top is not None:
            if top > bottom:
                em = (top, bottom)
        elif bottom is not None:
            em = (bottom + upem, bottom)
        elif top is not None:
            em = (top, top - upem)
        if em:
            src = "ideographic"
    if em is None:
        g = group_info(t, family)["group"]
        cjk = g != "western"
        os2 = t["OS/2"]
        typo_top = None
        if cjk:
            a, d = os2.sTypoAscender, os2.sTypoDescender
            if a - d == upem and 0 < a <= upem:
                typo_top = float(a)
        if typo_top is None:
            cap = os2.sCapHeight if 0 < os2.sCapHeight <= 4 * upem else None
            if cap is not None:
                top = (upem + cap) / 2.0
                if typo_top is None:
                    src = "cap_height"
                em = (top, top - upem)
            else:
                em = (upem * 0.88, upem * -0.12)
                src = "assumed"
        else:
            em = (typo_top, typo_top - upem)
            src = "ideographic"
    r = box("icfb", "icft")
    icf = None
    if r:
        b, top = r
        if b is not None and top is not None:
            icf = (top, b)
        elif b is not None:
            icf = (em[0] - (b - em[1]), b)
        elif top is not None:
            icf = (top, em[1] + (em[0] - top))
    if icf is None:
        inset = (em[0] - em[1]) * 0.05
        icf = (em[0] - inset, em[1] + inset)
    return {
        "em_box": [em[0], em[1]],
        "em_box_source": src,
        "declared_em_box": [em[0], em[1]] if src != "assumed" else None,
        "ideographic_em_box": [em[0], em[1]] if src == "ideographic" else None,
        "icf_box": [icf[0], icf[1]],
    }


def features(t):
    tags = set()
    ss = {}
    for table in ("GSUB", "GPOS"):
        if table not in t:
            continue
        fl = t[table].table.FeatureList
        if fl is None:
            continue
        for fr in fl.FeatureRecord:
            tag = fr.FeatureTag
            tags.add(tag)
            if tag.startswith("ss") and tag[2:].isdigit() and 1 <= int(tag[2:]) <= 20:
                k = int(tag[2:])
                if k in ss:
                    continue
                fp = fr.Feature.FeatureParams
                if fp is not None and hasattr(fp, "UINameID"):
                    nm = english_or_first(t, [fp.UINameID])
                    if nm:
                        ss[k] = nm
    return {
        "tags": sorted(tags),
        "stylistic_sets": {str(k): v for k, v in sorted(ss.items())},
    }


def vmetric(t, c):
    cmap = t.getBestCmap()
    gid = cmap.get(ord(c))
    if gid is None:
        return None
    upem = t["head"].unitsPerEm
    adv = upem
    tsb = None
    if "vmtx" in t:
        adv, tsb = t["vmtx"].metrics.get(gid, (upem, None))
    top = None
    if "VORG" in t:
        top = t["VORG"].VOriginRecords.get(gid, t["VORG"].defaultVertOriginY)
    if top is None:
        top = vertical(t, face_names(t)["family"])["em_box"][0]
    return {"gid": t.getGlyphID(gid) if hasattr(t, "getGlyphID") else None,
            "v_advance": float(adv), "v_origin": float(top)}


def psname(t, coords):
    if "fvar" not in t:
        return None
    axes = t["fvar"].axes
    name = t["name"]

    def string(nid):
        recs = [r for r in name.names if r.nameID == nid]
        pick = None
        for plat, lang in ((3, 0x409), (1, 0), (3, None), (1, None)):
            for r in recs:
                if r.platformID == plat and (lang is None or r.langID == lang):
                    pick = r
                    break
            if pick:
                break
        if pick is None and recs:
            pick = recs[0]
        if pick is None:
            return None
        s = decode(pick)
        if s is None or s.strip() == "":
            return None
        return s

    def eff(axis, value):
        if value is None:
            value = axis.defaultValue
        if value < axis.minValue:
            value = axis.minValue
        elif value > axis.maxValue:
            value = axis.maxValue
        return value

    cdict = {tag: v for tag, v in coords}
    tol = 1e-4
    match = None
    for exact in (True, False):
        for inst in t["fvar"].instances:
            ok = True
            for axis in axes:
                want = inst.coordinates[axis.axisTag]
                got = eff(axis, cdict.get(axis.axisTag))
                if abs(got - want) > (0.0 if exact else tol):
                    ok = False
                    break
            if ok:
                match = inst
                break
        if match:
            break
    prefix = None
    for nid in (25, 16, 1):
        s = string(nid)
        if s:
            k = "".join(ch for ch in s if ch.isascii() and ch.isalnum())
            if k:
                prefix = k
                break
    if match is not None:
        psid = getattr(match, "postscriptNameID", None)
        if psid not in (None, 0xFFFF):
            s = string(psid)
            if s:
                kept = "".join(ch for ch in s if 0x21 <= ord(ch) <= 0x7E and ch not in "[](){}<>/%")
                if kept:
                    return kept[:63]
        sub = string(match.subfamilyNameID) or ""
        sub = "".join(ch for ch in sub if ch.isascii() and ch.isalnum())
        if prefix and sub:
            return (prefix + "-" + sub)[:63]
        return None
    # arbitrary instance
    if not axes:
        return None
    out = prefix or ""
    if not prefix:
        return None
    changed = False
    for axis in axes:
        fixed = round(eff(axis, cdict.get(axis.axisTag)) * 65536)
        dfix = round(axis.defaultValue * 65536)
        if fixed == dfix:
            continue
        changed = True
        x = fixed / 65536.0
        best = None
        for places in range(0, 7):
            s = f"{x:.{places}f}"
            if round(float(s) * 65536) == fixed:
                if "." in s:
                    s = s.rstrip("0").rstrip(".")
                best = "0" if s == "-0" else s
                break
        out += "_" + (best or str(x)) + "".join(ch for ch in axis.axisTag if ch.isascii() and ch.isalnum())
    if not changed:
        s = string(6)
        if not s:
            return None
        kept = "".join(ch for ch in s if 0x21 <= ord(ch) <= 0x7E and ch not in "[](){}<>/%")
        return kept[:63] if kept else None
    if len(out) <= 63:
        return out
    h = 0x811C9DC5
    for b in out.encode():
        h = ((h ^ b) * 0x01000193) & 0xFFFFFFFF
    return prefix[: 63 - 1 - 8 - 3] + "-" + f"{h:08X}" + "..."


FONT_CASES = [
    ("SourceSans3-Regular.ttf", ["一"], []),
    ("SourceSans3-Regular.otf", ["一"], []),
    ("NotoSansJP-Regular.otf", ["一", "、", "ま"], []),
    ("NotoSans[wdth,wght].ttf", ["A"], [
        ([], None),
        ([("wght", 700.0), ("wdth", 100.0)], "NotoSans-Bold"),
        ([("wght", 550.0)], "NotoSans_550wght"),
    ]),
    ("MonaSansVF[wdth,wght,opsz,ital].ttf", ["A"], [
        ([], None),
        ([("wght", 700.0), ("wdth", 100.0), ("opsz", 72.0), ("ital", 0.0)], None),
        ([("wght", 550.0), ("wdth", 100.0), ("opsz", 72.0), ("ital", 0.0)], None),
    ]),
]

def ruby_round(x):
    """Round half away from zero (Ruby Float#round), as canonical units do."""
    return int(math.floor(x + 0.5)) if x >= 0 else int(math.ceil(x - 0.5))


def canonical_units(v):
    return None if v is None else ruby_round(float(v))


def box_units(pair):
    return None if pair is None else [ruby_round(float(pair[0])), ruby_round(float(pair[1]))]


def coverage_ranges(t):
    cps = sorted(t.getBestCmap())
    ranges = []
    for cp in cps:
        if ranges and ranges[-1][1] + 1 == cp:
            ranges[-1][1] = cp
        else:
            ranges.append([cp, cp])
    return ranges


def canonical_facts(t, fmt, names, kind, group, line, vert, feats):
    o = t["OS/2"]
    h = t["head"]
    post = t["post"]
    style = names["style"] or ""
    weight = o.usWeightClass if o.usWeightClass > 0 else (700 if (h.macStyle & 0x0001) else 400)
    if weight == 400:
        # style_weight fallback for a missing OS/2 weight
        sw = 400
        norm = "".join(ch for ch in style.lower() if ch.isalnum())
        for key, val in [("extralight", 200), ("ultralight", 200), ("semibold", 600),
                         ("demibold", 600), ("extrabold", 800), ("ultrabold", 800),
                         ("hairline", 100), ("thin", 100), ("light", 300), ("medium", 500),
                         ("bold", 700), ("black", 900), ("heavy", 900)]:
            if key in norm:
                sw = val
                break
        if o.usWeightClass <= 0:
            weight = sw
    italic = bool(o.fsSelection & 0x0001 or o.fsSelection & 0x0200) or bool(h.macStyle & 0x0002) or bool(post.italicAngle) or (
        "italic" in style.lower() or "oblique" in style.lower() or "".join(ch for ch in style.lower() if ch.isalnum()) == "it"
    )
    fvar = t["fvar"] if "fvar" in t else None
    axes = []
    if fvar:
        for a in fvar.axes:
            axes.append({
                "tag": a.axisTag,
                "min_raw": ruby_round(a.minValue * 65536),
                "default_raw": ruby_round(a.defaultValue * 65536),
                "max_raw": ruby_round(a.maxValue * 65536),
                "name_id": a.axisNameID,
            })
    return {
        "index": 0,
        "format": fmt,
        "names": names,
        "traits": {"weight": int(weight), "italic": italic},
        "kind": kind,
        "group": group,
        "line_metrics": {
            k: canonical_units(v) for k, v in line.items()
        },
        "vertical": {
            "em_box": box_units(vert["em_box"]),
            "em_box_source": vert["em_box_source"],
            "declared_em_box": box_units(vert["declared_em_box"]),
            "ideographic_em_box": box_units(vert["ideographic_em_box"]),
            "icf_box": box_units(vert["icf_box"]),
        },
        "features": feats,
        "variable": fvar is not None,
        "axes": axes,
        "named_instance_count": len(fvar.instances) if fvar else 0,
        "coverage": {
            "codepoints": len(t.getBestCmap()),
            "ranges": coverage_ranges(t),
        },
    }


out = []
for font, vchars, pscoords in FONT_CASES:
    t = TTFont(os.path.join(FONTS, font))
    names = face_names(t)
    fmt, panose, ibm, fixed = read_kind(t)
    entry = {
        "font": font,
        "names": names,
        "kind": {
            "format": fmt,
            "class": classify(panose, ibm, fixed, names["family"]),
            "panose": panose,
        },
        "group": group_info(t, names["family"]),
        "line_metrics": line_metrics(t),
        "vertical": vertical(t, names["family"]),
        "features": features(t),
    }
    ext = font.rsplit(".", 1)[-1]
    fmt_name = {"ttf": "ttf", "otf": "otf", "ttc": "ttc", "otc": "otc"}.get(ext, ext)
    entry["canonical"] = canonical_facts(
        t, fmt_name, names, entry["kind"], entry["group"],
        entry["line_metrics"], entry["vertical"], entry["features"],
    )
    entry["vmetrics"] = {c: vmetric(t, c) for c in vchars}
    ps = []
    for coords, expected in pscoords:
        got = psname(t, coords)
        ps.append({"coords": [[k, v] for k, v in coords], "expected": got if expected is None else expected})
    entry["instance_postscript_names"] = ps
    out.append(entry)

path = os.path.join(HERE, "expected.json")
with open(path, "w") as f:
    json.dump({"fonts": out}, f, indent=1, ensure_ascii=False)
    f.write("\n")
print(f"wrote {len(out)} font cases to {path}")
