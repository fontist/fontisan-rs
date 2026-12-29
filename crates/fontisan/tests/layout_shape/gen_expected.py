#!/usr/bin/env python3
"""Generate layout_shape/expected.json from HarfBuzz (hb-shape).

Run from the repository root with the corpus fetched:

    FONTISAN_CORPUS_DIR=/path/to/fontisan/.corpus/fontisan \
        python3 crates/fontisan/tests/layout_shape/gen_expected.py

Requires hb-shape (HarfBuzz) on PATH. The entries are the input glyph runs
resolved through the font's cmap (the same mapping the Rust test performs) and
the HarfBuzz shaping result with --shapers=ot --script=latn --cluster-level=1.
The test strings avoid HarfBuzz normalization/mark-reordering differences
(ASCII, non-composing base+mark sequences, or precomposed characters), so the
glyph run from the cmap is the same run HarfBuzz shapes from text.
"""
import json
import os
import subprocess
import sys
from fontTools.ttLib import TTFont

HERE = os.path.dirname(os.path.abspath(__file__))
CORPUS = os.environ.get(
    "FONTISAN_CORPUS_DIR",
    os.path.join(HERE, "..", "..", "..", "..", ".corpus", "fontisan"),
)
FONTS = os.path.join(CORPUS, "corpus", "fonts")

CASES = [
    # (font, text, features)
    ("SourceSans3-Regular.ttf", "AVATAR fi ffi office", []),
    ("SourceSans3-Regular.ttf", "AVATAR fi ffi office", [("-liga",)]),
    ("SourceSans3-Regular.ttf", "abc", [("+smcp",)]),
    ("SourceSans3-Regular.ttf", "a", [("+aalt",)]),
    ("SourceSans3-Regular.ttf", "ffi", [("+dlig",)]),
    ("SourceSans3-Regular.ttf", "q\u0301", []),
    ("SourceSans3-Regular.ttf", "q\u0301\u0308", []),
    ("SourceSans3-Regular.ttf", "AV", []),
    ("SourceSans3-Regular.otf", "AVATAR fi ffi office", []),
    ("SourceSans3-Regular.otf", "q\u0301\u0308", []),
    ("NotoSans-Regular.ttf", "AVATAR fi ffi office", []),
    ("NotoSans-Regular.ttf", "AVATAR fi ffi office", [("-liga",)]),
    ("NotoSans-Regular.ttf", "abc", [("+smcp",)]),
    ("NotoSans-Regular.ttf", "ffi", [("+dlig",)]),
    ("NotoSans-Regular.ttf", "q\u0301", []),
    ("NotoSans-Regular.ttf", "q\u0301\u0308", []),
    ("NotoSans-Regular.ttf", "AV", []),
    ("NotoSans[wdth,wght].ttf", "AVATAR fi ffi office", []),
    ("NotoSans[wdth,wght].ttf", "q\u0301\u0308", []),
    ("NotoSans[wdth,wght].ttf", ":Ж", []),
    ("NotoSansJP-Regular.otf", "AVATAR fi ffi office", []),
    ("NotoSansJP-Regular.otf", "AV", []),
    ("NotoSansJP-Regular.otf", "q\u0301", []),
    ("NotoSansJP-Regular.otf", "一二", [("+palt",)]),
    ("NotoSansJP-Regular.otf", "フィ", [("+vert",)]),
    ("SourceSans3VF-Upright.ttf", "AVATAR fi ffi office", []),
    ("SourceSans3VF-Upright.ttf", "q\u0301\u0308", []),
    ("MonaSansVF[wdth,wght,opsz,ital].ttf", "AVATAR fi ffi office", []),
    ("MonaSansVF[wdth,wght,opsz,ital].ttf", "Ja", []),
    ("MonaSansVF[wdth,wght,opsz,ital].ttf", "q\u0301\u0308", []),
]


def cmap_glyphs(path, text):
    font = TTFont(path)
    cmap = font.getBestCmap()
    return [font.getGlyphID(cmap.get(ord(ch), ".notdef")) for ch in text]


def hb_shape(path, text, features):
    # HarfBuzz shapes text, not glyph runs (`--glyphs` only decodes an already
    # shaped glyph string without calling hb_shape). The test strings are
    # chosen so HarfBuzz's normalization and mark handling are the identity
    # (ASCII, non-composing base+mark sequences, or precomposed characters),
    # and --cluster-level=1 keeps clusters per input character.
    cmd = [
        "hb-shape",
        "--shapers=ot",
        "--script=latn",
        "--cluster-level=1",
        "--no-glyph-names",
        "--output-format=json",
        "--unicodes=" + ",".join(f"{ord(ch):04x}" for ch in text),
    ]
    for (f,) in features:
        cmd.append("--features=" + f)
    cmd.append(path)
    out = subprocess.check_output(cmd, text=True)
    return json.loads(out)


def main():
    version = subprocess.check_output(["hb-shape", "--version"], text=True).strip()
    cases = []
    for font, text, features in CASES:
        path = os.path.join(FONTS, font)
        glyphs = cmap_glyphs(path, text)
        shaped = hb_shape(path, text, features)
        cases.append(
            {
                "font": font,
                "text": text,
                "glyphs": glyphs,
                "features": [f for (f,) in features],
                "expected": shaped,
            }
        )
    out = {"generator": version, "cases": cases}
    with open(os.path.join(HERE, "expected.json"), "w") as fh:
        json.dump(out, fh, ensure_ascii=False, indent=1)
        fh.write("\n")
    print(f"wrote {len(cases)} cases")


if __name__ == "__main__":
    sys.exit(main())
