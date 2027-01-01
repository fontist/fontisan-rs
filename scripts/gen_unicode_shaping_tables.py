#!/usr/bin/env python3
"""Generate `crates/fontisan/src/sfnt/shape/unicode_data.rs` from UCD 17.0.0.

Usage:

    python3 scripts/gen_unicode_shaping_tables.py <ucd-dir> [out.rs]

`<ucd-dir>` holds the Unicode Character Database files:
  ArabicShaping.txt, Blocks.txt, DerivedCombiningClass.txt,
  DerivedGeneralCategory.txt, IndicPositionalCategory.txt,
  IndicSyllabicCategory.txt

The tables are the Unicode properties the complex-script shapers need:

* Joining_Type (ArabicShaping.txt): U, L, R, D (C is folded into D as in
  HarfBuzz), T, and the two Syriac joining groups (Alaph, Dalath Rish) that
  the joining state machine distinguishes. Characters not listed in
  ArabicShaping.txt take T when their General_Category is Mn, Me or Cf and U
  otherwise (the HarfBuzz "X" resolution).
* Canonical_Combining_Class (DerivedCombiningClass.txt), plus the standard
  "modified" combining class permutation used for mark reordering (Hebrew
  classes reordered per the SBL Hebrew manual, Shadda before the Arabic
  vowels, Telugu length marks zeroed, Thai/Lao/Tibetan tweaks).
* Indic syllabic categories and positions (IndicSyllabicCategory.txt,
  IndicPositionalCategory.txt and Blocks.txt), mapped the way the OpenType
  Indic shaper expects (the HarfBuzz gen-indic-table.py mapping).

The source files are pinned to Unicode 17.0.0:
  https://www.unicode.org/Public/17.0.0/ucd/ArabicShaping.txt
  https://www.unicode.org/Public/17.0.0/ucd/Blocks.txt
  https://www.unicode.org/Public/17.0.0/ucd/extracted/DerivedCombiningClass.txt
  https://www.unicode.org/Public/17.0.0/ucd/extracted/DerivedGeneralCategory.txt
  https://www.unicode.org/Public/17.0.0/ucd/IndicPositionalCategory.txt
  https://www.unicode.org/Public/17.0.0/ucd/IndicSyllabicCategory.txt
"""

import os
import sys

UCD_VERSION = "17.0.0"


def parse_ucd(path):
    """Parse `codepoint[..codepoint] ; value # comment` lines into {cp: value}."""
    data = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            if "#" in line:
                line = line[: line.index("#")]
            fields = [x.strip() for x in line.split(";")]
            if len(fields) < 2:
                continue
            rng = fields[0].split("..")
            start = int(rng[0], 16)
            end = int(rng[1], 16) if len(rng) > 1 else start
            for cp in range(start, end + 1):
                data[cp] = fields[1]
    return data


def file_header(path):
    with open(path, encoding="utf-8") as f:
        first = f.readline().strip()
        second = f.readline().strip()
    return first.lstrip("# ").strip(), second.lstrip("# ").strip()


# --- Joining types ---------------------------------------------------------

JOIN_U, JOIN_L, JOIN_R, JOIN_D, JOIN_ALAPH, JOIN_DALATH_RISH, JOIN_T = range(7)


def build_joining(ucd):
    gc = parse_ucd(os.path.join(ucd, "DerivedGeneralCategory.txt"))
    # ArabicShaping lines: codepoint; name; Joining_Type; Joining_Group.
    listed = {}
    with open(os.path.join(ucd, "ArabicShaping.txt"), encoding="utf-8") as f:
        for line in f:
            if "#" in line:
                line = line[: line.index("#")]
            fields = [x.strip() for x in line.split(";")]
            if len(fields) < 3:
                continue
            cp = int(fields[0], 16)
            type_of = {
                "U": JOIN_U,
                "L": JOIN_L,
                "R": JOIN_R,
                "D": JOIN_D,
                "C": JOIN_D,
                "T": JOIN_T,
            }
            listed[cp] = type_of[fields[2]]
            if len(fields) >= 4:
                if fields[3] == "ALAPH":
                    listed[cp] = JOIN_ALAPH
                elif fields[3] == "DALATH RISH":
                    listed[cp] = JOIN_DALATH_RISH
    transparent_gc = {"Mn", "Me", "Cf"}
    out = {}
    for cp in range(0x110000):
        if cp in listed:
            out[cp] = listed[cp]
        else:
            out[cp] = JOIN_T if gc.get(cp, "Cn") in transparent_gc else JOIN_U
    return out


# --- General category -----------------------------------------------------

GC_CODES = {
    "Cc": 0, "Cf": 1, "Cn": 2, "Co": 3, "Cs": 4, "Ll": 5, "Lm": 6, "Lo": 7,
    "Lt": 8, "Lu": 9, "Mc": 10, "Me": 11, "Mn": 12, "Nd": 13, "Nl": 14,
    "No": 15, "Pc": 16, "Pd": 17, "Pe": 18, "Pf": 19, "Pi": 20, "Po": 21,
    "Ps": 22, "Sc": 23, "Sk": 24, "Sm": 25, "So": 26, "Zl": 27, "Zp": 28,
    "Zs": 29,
}


def build_gc(ucd):
    raw = parse_ucd(os.path.join(ucd, "DerivedGeneralCategory.txt"))
    return {cp: GC_CODES.get(v, 2) for cp, v in raw.items()}


# --- Combining classes ----------------------------------------------------


def build_ccc(ucd):
    raw = parse_ucd(os.path.join(ucd, "DerivedCombiningClass.txt"))
    return {cp: int(v) for cp, v in raw.items() if int(v) != 0}


def build_modified_ccc():
    """The standard modified combining class permutation (HarfBuzz)."""
    perm = list(range(256))
    # Hebrew 10..26, reordered per the SBL Hebrew manual.
    for ccc, was in zip(
        range(10, 27),
        [22, 15, 16, 17, 23, 18, 19, 20, 21, 14, 24, 12, 25, 13, 10, 11, 26],
    ):
        perm[ccc] = was
    # Arabic 27..35: Shadda (33) before the vowel marks.
    for ccc, was in zip(range(27, 36), [28, 29, 30, 31, 32, 33, 27, 34, 35]):
        perm[ccc] = was
    # Telugu length marks (84, 91) are zeroed.
    perm[84] = 0
    perm[91] = 0
    # Thai 103 -> 3 (before Virama 9); 107, 118, 122 unchanged.
    perm[103] = 3
    # Tibetan vowel signs: use u before i / aa.
    perm[130] = 132
    perm[132] = 130
    return perm


# --- Indic categories and positions ---------------------------------------


def build_indic(ucd):
    syllabic = parse_ucd(os.path.join(ucd, "IndicSyllabicCategory.txt"))
    positional = parse_ucd(os.path.join(ucd, "IndicPositionalCategory.txt"))
    blocks = parse_ucd(os.path.join(ucd, "Blocks.txt"))

    allowed_singles = {0x00A0, 0x25CC}
    allowed_blocks = {
        "Basic Latin",
        "Latin-1 Supplement",
        "Devanagari",
        "Bengali",
        "Gurmukhi",
        "Gujarati",
        "Oriya",
        "Tamil",
        "Telugu",
        "Kannada",
        "Malayalam",
        "Myanmar",
        "Khmer",
        "Vedic Extensions",
        "General Punctuation",
        "Superscripts and Subscripts",
        "Devanagari Extended",
        "Myanmar Extended-B",
        "Myanmar Extended-A",
        "Myanmar Extended-C",
        "Devanagari Extended-A",
        "Bengali Supplement",
    }

    category_map = {
        "Other": "X",
        "Avagraha": "Symbol",
        "Bindu": "SM",
        "Brahmi_Joining_Number": "PLACEHOLDER",
        "Cantillation_Mark": "A",
        "Consonant": "C",
        "Consonant_Dead": "C",
        "Consonant_Final": "CM",
        "Consonant_Head_Letter": "C",
        "Consonant_Initial_Postfixed": "C",
        "Consonant_Killer": "M",
        "Consonant_Medial": "CM",
        "Consonant_Placeholder": "PLACEHOLDER",
        "Consonant_Preceding_Repha": "Repha",
        "Consonant_Prefixed": "X",
        "Consonant_Subjoined": "CM",
        "Consonant_Succeeding_Repha": "CM",
        "Consonant_With_Stacker": "CS",
        "Gemination_Mark": "SM",
        "Invisible_Stacker": "H",
        "Joiner": "ZWJ",
        "Modifying_Letter": "X",
        "Non_Joiner": "ZWNJ",
        "Nukta": "N",
        "Number": "PLACEHOLDER",
        "Number_Joiner": "PLACEHOLDER",
        "Pure_Killer": "M",
        "Register_Shifter": "RS",
        "Syllable_Modifier": "SM",
        "Tone_Letter": "X",
        "Tone_Mark": "N",
        "Virama": "H",
        "Visarga": "SM",
        "Vowel": "V",
        "Vowel_Dependent": "M",
        "Vowel_Independent": "V",
    }
    position_map = {
        "Not_Applicable": "END",
        "Left": "PRE_C",
        "Top": "ABOVE_C",
        "Bottom": "BELOW_C",
        "Right": "POST_C",
        "Bottom_And_Right": "POST_C",
        "Left_And_Right": "POST_C",
        "Top_And_Bottom": "BELOW_C",
        "Top_And_Bottom_And_Left": "BELOW_C",
        "Top_And_Bottom_And_Right": "POST_C",
        "Top_And_Left": "ABOVE_C",
        "Top_And_Left_And_Right": "POST_C",
        "Top_And_Right": "POST_C",
        "Overstruck": "AFTER_MAIN",
        "Visual_order_left": "PRE_M",
    }
    category_overrides = {
        0xFE00: "VS",
        0xFE01: "VS",
        0xFE02: "VS",
        0xFE03: "VS",
        0xFE04: "VS",
        0xFE05: "VS",
        0xFE06: "VS",
        0xFE07: "VS",
        0xFE08: "VS",
        0xFE09: "VS",
        0xFE0A: "VS",
        0xFE0B: "VS",
        0xFE0C: "VS",
        0xFE0D: "VS",
        0xFE0E: "VS",
        0xFE0F: "VS",
        0x2015: "PLACEHOLDER",
        0x2022: "PLACEHOLDER",
        0x25FB: "PLACEHOLDER",
        0x25FC: "PLACEHOLDER",
        0x25FD: "PLACEHOLDER",
        0x25FE: "PLACEHOLDER",
        0x0930: "Ra",
        0x09B0: "Ra",
        0x09F0: "Ra",
        0x0A30: "Ra",
        0x0AB0: "Ra",
        0x0B30: "Ra",
        0x0BB0: "Ra",
        0x0C30: "Ra",
        0x0CB0: "Ra",
        0x0D30: "Ra",
        0x0953: "SM",
        0x0954: "SM",
        0x0A40: "MPst",
        0x0A72: "C",
        0x0A73: "C",
        0x1CE2: "A",
        0x1CE3: "A",
        0x1CE4: "A",
        0x1CE5: "A",
        0x1CE6: "A",
        0x1CE7: "A",
        0x1CE8: "A",
        0x1CED: "A",
        0xA8F2: "Symbol",
        0xA8F3: "Symbol",
        0xA8F4: "Symbol",
        0xA8F5: "Symbol",
        0xA8F6: "Symbol",
        0xA8F7: "Symbol",
        0x1CE9: "Symbol",
        0x1CEA: "Symbol",
        0x1CEB: "Symbol",
        0x1CEC: "Symbol",
        0x1CEE: "Symbol",
        0x1CEF: "Symbol",
        0x1CF0: "Symbol",
        0x1CF1: "Symbol",
        0x0A51: "M",
        0x11301: "SM",
        0x11302: "SM",
        0x11303: "SM",
        0x1133B: "N",
        0x1133C: "N",
        0x0AFB: "N",
        0x0B55: "N",
        0x09FC: "PLACEHOLDER",
        0x0C80: "PLACEHOLDER",
        0x0D04: "PLACEHOLDER",
        0x25CC: "DOTTEDCIRCLE",
        0x179A: "Ra",
        0x17CC: "Robatic",
        0x17C9: "Robatic",
        0x17CA: "Robatic",
        0x17C6: "Xgroup",
        0x17CB: "Xgroup",
        0x17CD: "Xgroup",
        0x17CE: "Xgroup",
        0x17CF: "Xgroup",
        0x17D0: "Xgroup",
        0x17D1: "Xgroup",
        0x17C7: "Ygroup",
        0x17C8: "Ygroup",
        0x17DD: "Ygroup",
        0x17D3: "Ygroup",
        0x17D9: "PLACEHOLDER",
        0x104E: "C",
        0x1004: "Ra",
        0x101B: "Ra",
        0x105A: "Ra",
        0x1032: "A",
        0x1036: "A",
        0x103A: "As",
        0x103E: "MH",
        0x1060: "ML",
        0x103C: "MR",
        0x103D: "MW",
        0x1082: "MW",
        0x103B: "MY",
        0x105E: "MY",
        0x105F: "MY",
        0x1063: "PT",
        0x1064: "PT",
        0x1069: "PT",
        0x106A: "PT",
        0x106B: "PT",
        0x106C: "PT",
        0x106D: "PT",
        0xAA7B: "PT",
        0x1038: "SM",
        0x1087: "SM",
        0x1088: "SM",
        0x1089: "SM",
        0x108A: "SM",
        0x108B: "SM",
        0x108C: "SM",
        0x108D: "SM",
        0x108F: "SM",
        0x109A: "SM",
        0x109B: "SM",
        0x109C: "SM",
        0x104A: "PLACEHOLDER",
    }
    position_overrides = {0x0A51: "BELOW_C", 0x0B01: "BEFORE_SUB"}

    def matra_pos_left(u, block):
        return "PRE_M"

    def matra_pos_right(u, block):
        if block == "Devanagari":
            return "AFTER_SUB"
        if block in ("Bengali", "Gurmukhi", "Gujarati", "Oriya", "Tamil"):
            return "AFTER_POST"
        if block == "Telugu":
            return "BEFORE_SUB" if u <= 0x0C42 else "AFTER_SUB"
        if block == "Kannada":
            return "BEFORE_SUB" if u < 0x0CC3 or u > 0x0CD6 else "AFTER_SUB"
        if block == "Malayalam":
            return "AFTER_POST"
        return "AFTER_SUB"

    def matra_pos_top(u, block):
        if block == "Devanagari":
            return "AFTER_SUB"
        if block == "Gurmukhi":
            return "AFTER_POST"
        if block == "Gujarati":
            return "AFTER_SUB"
        if block == "Oriya":
            return "AFTER_MAIN"
        if block == "Tamil":
            return "AFTER_SUB"
        if block in ("Telugu", "Kannada"):
            return "BEFORE_SUB"
        return "AFTER_SUB"

    def matra_pos_bottom(u, block):
        if block in ("Devanagari", "Bengali", "Oriya"):
            return "AFTER_SUB"
        if block in ("Gurmukhi", "Gujarati", "Tamil", "Malayalam"):
            return "AFTER_POST"
        if block in ("Telugu", "Kannada"):
            return "BEFORE_SUB"
        return "AFTER_SUB"

    def indic_matra_position(u, pos, block):
        return {
            "PRE_C": matra_pos_left,
            "POST_C": matra_pos_right,
            "ABOVE_C": matra_pos_top,
            "BELOW_C": matra_pos_bottom,
        }[pos](u, block)

    def position_to_category(pos):
        return {
            "PRE_C": "VPre",
            "ABOVE_C": "VAbv",
            "BELOW_C": "VBlw",
            "POST_C": "VPst",
        }[pos]

    defaults = ("Other", "Not_Applicable", "No_Block")
    combined = {}
    for cp, v in syllabic.items():
        if cp in allowed_singles or blocks.get(cp, "No_Block") in allowed_blocks:
            combined.setdefault(cp, list(defaults))[0] = v
    for cp, v in positional.items():
        if cp in allowed_singles or blocks.get(cp, "No_Block") in allowed_blocks:
            combined.setdefault(cp, list(defaults))[1] = v
    for cp in allowed_singles:
        combined.setdefault(cp, list(defaults))
    for cp in combined:
        combined[cp][2] = blocks.get(cp, "No_Block")
    defaults = (category_map[defaults[0]], position_map[defaults[1]], defaults[2])

    indic_data = {}
    for k, (cat, pos, block) in combined.items():
        cat = category_map[cat]
        raw_pos = pos
        if cat == "SM" and raw_pos == "Not_Applicable":
            cat = "SMPst"
        pos = position_map[pos]
        indic_data[k] = (cat, pos, block)
    for k, new_cat in category_overrides.items():
        cat, pos, block = indic_data.get(k, defaults)
        indic_data[k] = (new_cat, pos, blocks.get(k, "No_Block"))

    positioned_categories = ("CM", "SM", "RS", "H", "M", "MPst")
    for k, (cat, pos, block) in list(indic_data.items()):
        if cat not in positioned_categories:
            indic_data[k] = (cat, "END", block)

    consonant_categories = ("C", "CS", "Ra", "CM", "V", "PLACEHOLDER", "DOTTEDCIRCLE")
    matra_categories = ("M", "MPst")
    smvd_categories = ("SM", "SMPst", "VD", "A", "Symbol")
    for k, (cat, pos, block) in list(indic_data.items()):
        if cat in consonant_categories:
            pos = "BASE_C"
        elif cat in matra_categories:
            if block.startswith("Khmer") or block.startswith("Myanmar"):
                cat = position_to_category(pos)
            else:
                pos = indic_matra_position(k, pos, block)
        elif cat in smvd_categories:
            pos = "SMVD"
        indic_data[k] = (cat, pos, block)
    for k, new_pos in position_overrides.items():
        cat, pos, block = indic_data.get(k, ("X", "END", "No_Block"))
        indic_data[k] = (cat, new_pos, blocks.get(k, "No_Block"))

    # Numeric codes match the OpenType Indic shaper's category/position sets.
    OT = {
        "X": 0,
        "C": 1,
        "V": 2,
        "N": 3,
        "H": 4,
        "ZWNJ": 5,
        "ZWJ": 6,
        "M": 7,
        "SM": 8,
        "A": 9,
        "VD": 9,
        "PLACEHOLDER": 10,
        "DOTTEDCIRCLE": 11,
        "RS": 12,
        "MPst": 13,
        "Repha": 14,
        "Ra": 15,
        "CM": 16,
        "Symbol": 17,
        "CS": 18,
        "VAbv": 20,
        "VBlw": 21,
        "VPre": 22,
        "VPst": 23,
        "Robatic": 25,
        "Xgroup": 26,
        "Ygroup": 27,
        "As": 32,
        "MH": 35,
        "MR": 36,
        "MW": 37,
        "MY": 38,
        "PT": 39,
        "VS": 40,
        "ML": 41,
        "SMPst": 57,
    }
    POS = {
        "START": 0,
        "RA_TO_BECOME_REPH": 1,
        "PRE_M": 2,
        "PRE_C": 3,
        "BASE_C": 4,
        "AFTER_MAIN": 5,
        "ABOVE_C": 6,
        "BEFORE_SUB": 7,
        "BELOW_C": 8,
        "AFTER_SUB": 9,
        "BEFORE_POST": 10,
        "POST_C": 11,
        "AFTER_POST": 12,
        "SMVD": 13,
        "END": 14,
    }
    default = OT["X"] | (POS["END"] << 8)
    out = {}
    for cp in range(0x110000):
        cat, pos, _ = indic_data.get(cp, ("X", "END", "No_Block"))
        out[cp] = OT[cat] | (POS[pos] << 8)
    return out, default


# --- Rust emission ---------------------------------------------------------


def runs(values, default):
    """Compact `(start, value)` change points over 0..0x110000."""
    out = []
    prev = None
    for cp in range(0x110000):
        v = values.get(cp, default)
        if v != prev:
            out.append((cp, v))
            prev = v
    return out


def emit_table(name, typ, entries, doc):
    lines = []
    lines.append(f"/// {doc}")
    lines.append(f"pub(crate) static {name}: &[(u32, {typ})] = &[")
    row = []
    for start, value in entries:
        row.append(f"(0x{start:04X}, {value})")
        if len(row) == 6:
            lines.append("    " + ", ".join(row) + ",")
            row = []
    if row:
        lines.append("    " + ", ".join(row) + ",")
    lines.append("];")
    return "\n".join(lines)


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    ucd = sys.argv[1]
    out_path = (
        sys.argv[2]
        if len(sys.argv) > 2
        else os.path.join(
            os.path.dirname(__file__),
            "..",
            "crates",
            "fontisan",
            "src",
            "sfnt",
            "shape",
            "unicode_data.rs",
        )
    )

    headers = []
    for fn in (
        "ArabicShaping.txt",
        "DerivedCombiningClass.txt",
        "DerivedGeneralCategory.txt",
        "IndicSyllabicCategory.txt",
        "IndicPositionalCategory.txt",
        "Blocks.txt",
    ):
        headers.append(file_header(os.path.join(ucd, fn)))

    joining = build_joining(ucd)
    gc = build_gc(ucd)
    ccc = build_ccc(ucd)
    modified = build_modified_ccc()
    indic, indic_default = build_indic(ucd)

    gc_runs = runs(gc, 2)
    joining_runs = runs(joining, JOIN_U)
    ccc_runs = runs(ccc, 0)
    indic_runs = runs(indic, indic_default)

    out = []
    out.append("//! Unicode shaping properties generated from UCD 17.0.0.")
    out.append("//!")
    out.append("//! Generated by `scripts/gen_unicode_shaping_tables.py`; do not edit.")
    out.append("//!")
    out.append("//! Source files (Unicode 17.0.0, https://www.unicode.org/Public/17.0.0/ucd/):")
    out.append("//!   ArabicShaping.txt, DerivedCombiningClass.txt,")
    out.append("//!   DerivedGeneralCategory.txt, IndicSyllabicCategory.txt,")
    out.append("//!   IndicPositionalCategory.txt, Blocks.txt")
    out.append("//!")
    out.append("//! File headers:")
    for first, second in headers:
        out.append(f"//!   {first}")
        if second:
            out.append(f"//!   {second}")
    out.append("//!")
    out.append("//! Joining_Type codes: U=0, L=1, R=2, D=3 (Join_Causing C folded into D),")
    out.append("//! Syriac Alaph=4, Syriac Dalath Rish=5, T=6. Characters not listed in")
    out.append("//! ArabicShaping.txt are T when General_Category is Mn, Me or Cf, else U.")
    out.append("//! Modified combining classes follow the standard shaper permutation")
    out.append("//! (Hebrew classes 10-26, Shadda before Arabic vowels, Telugu length marks")
    out.append("//! zeroed, Thai/Lao/Tibetan tweaks).")
    out.append("//! Indic categories/positions use the OpenType Indic shaper codes.")
    out.append("")
    out.append("#![allow(clippy::unreadable_literal)]")
    out.append("")
    out.append("pub(crate) const JOIN_U: u8 = 0;")
    out.append("pub(crate) const JOIN_L: u8 = 1;")
    out.append("pub(crate) const JOIN_R: u8 = 2;")
    out.append("pub(crate) const JOIN_D: u8 = 3;")
    out.append("pub(crate) const JOIN_ALAPH: u8 = 4;")
    out.append("pub(crate) const JOIN_DALATH_RISH: u8 = 5;")
    out.append("pub(crate) const JOIN_T: u8 = 6;")
    out.append("")
    out.append(
        "fn range_lookup_u8(table: &[(u32, u8)], cp: u32, default: u8) -> u8 {"
    )
    out.append("    let mut lo = 0usize;")
    out.append("    let mut hi = table.len();")
    out.append("    while lo < hi {")
    out.append("        let mid = lo + (hi - lo) / 2;")
    out.append("        if table[mid].0 <= cp {")
    out.append("            lo = mid + 1;")
    out.append("        } else {")
    out.append("            hi = mid;")
    out.append("        }")
    out.append("    }")
    out.append("    if lo == 0 {")
    out.append("        default")
    out.append("    } else {")
    out.append("        table[lo - 1].1")
    out.append("    }")
    out.append("}")
    out.append("")
    out.append("fn range_lookup_u16(table: &[(u32, u16)], cp: u32, default: u16) -> u16 {")
    out.append("    let mut lo = 0usize;")
    out.append("    let mut hi = table.len();")
    out.append("    while lo < hi {")
    out.append("        let mid = lo + (hi - lo) / 2;")
    out.append("        if table[mid].0 <= cp {")
    out.append("            lo = mid + 1;")
    out.append("        } else {")
    out.append("            hi = mid;")
    out.append("        }")
    out.append("    }")
    out.append("    if lo == 0 {")
    out.append("        default")
    out.append("    } else {")
    out.append("        table[lo - 1].1")
    out.append("    }")
    out.append("}")
    out.append("")
    out.append(
        emit_table(
            "GENERAL_CATEGORY",
            "u8",
            gc_runs,
            "General_Category (HarfBuzz codes: Cf=1, Lo=7, Mn=12, Zs=29).",
        )
    )
    out.append("")
    out.append("/// General category of `cp` (HarfBuzz's numeric coding: Cn=2 default).")
    out.append("#[inline]")
    out.append("pub(crate) fn general_category(cp: u32) -> u8 {")
    out.append("    range_lookup_u8(GENERAL_CATEGORY, cp, 2)")
    out.append("}")
    out.append("")
    out.append("/// Whether `cp` is a Unicode mark (Mn, Mc or Me).")
    out.append("#[inline]")
    out.append("pub(crate) fn is_mark(cp: u32) -> bool {")
    out.append("    matches!(general_category(cp), 10..=12)")
    out.append("}")
    out.append("")
    out.append(emit_table("JOINING_TYPE", "u8", joining_runs, "Joining_Type by codepoint."))
    out.append("")
    out.append(
        emit_table(
            "COMBINING_CLASS",
            "u8",
            ccc_runs,
            "Canonical_Combining_Class (0 where absent).",
        )
    )
    out.append("")
    out.append("/// Canonical combining class of `cp` (0 = starter).")
    out.append("#[inline]")
    out.append("pub(crate) fn combining_class(cp: u32) -> u8 {")
    out.append("    range_lookup_u8(COMBINING_CLASS, cp, 0)")
    out.append("}")
    out.append("")
    out.append("/// Joining type of `cp` (JOIN_* codes above).")
    out.append("#[inline]")
    out.append("pub(crate) fn joining_type(cp: u32) -> u8 {")
    out.append("    range_lookup_u8(JOINING_TYPE, cp, JOIN_U)")
    out.append("}")
    out.append("")
    out.append(
        emit_table(
            "INDIC_CATEGORIES",
            "u16",
            indic_runs,
            "Indic syllabic category (low byte) and position (high byte).",
        )
    )
    out.append("")
    out.append("/// The OpenType Indic category and position of `cp`.")
    out.append("#[inline]")
    out.append("pub(crate) fn indic_categories(cp: u32) -> (u8, u8) {")
    out.append(f"    let v = range_lookup_u16(INDIC_CATEGORIES, cp, 0x{indic_default:04X});")
    out.append("    ((v & 0xFF) as u8, (v >> 8) as u8)")
    out.append("}")
    out.append("")
    out.append("/// The standard modified combining-class permutation, indexed by ccc.")
    out.append("pub(crate) static MODIFIED_COMBINING_CLASS: [u8; 256] = [")
    for i in range(0, 256, 16):
        out.append("    " + ", ".join(str(v) for v in modified[i : i + 16]) + ",")
    out.append("];")
    out.append("")
    out.append("/// Modified combining class of a canonical class.")
    out.append("#[inline]")
    out.append("pub(crate) fn modified_combining_class(ccc: u8) -> u8 {")
    out.append("    MODIFIED_COMBINING_CLASS[usize::from(ccc)]")
    out.append("}")
    out.append("")

    with open(out_path, "w", encoding="utf-8") as f:
        f.write("\n".join(out))
    print(f"wrote {out_path}")
    print(
        f"joins: {len(joining_runs)} runs, ccc: {len(ccc_runs)} runs, "
        f"indic: {len(indic_runs)} runs"
    )


if __name__ == "__main__":
    main()
