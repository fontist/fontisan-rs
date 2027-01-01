#!/usr/bin/env python3
"""Generate text_shape/expected.json from HarfBuzz (hb-shape).

Run from the repository root with the corpus fetched:

    FONTISAN_CORPUS_DIR=/path/to/fontisan/.corpus/fontisan \
        python3 crates/fontisan/tests/text_shape/gen_expected.py

Requires hb-shape on PATH. Each case records the hb-shape invocation inputs
(font, text, features, language, direction) and the expected glyphs (gid,
byte cluster, offsets, advances). Horizontal cases are compared directly.
Vertical cases compare gids/clusters/advances directly; their offsets are
HarfBuzz's from-origin offsets, and the Rust test adds the glyph's vertical
origin back (as the designcraft consumer contract does).
"""
import json
import os
import subprocess

HERE = os.path.dirname(os.path.abspath(__file__))
CORPUS = os.environ.get(
    "FONTISAN_CORPUS_DIR",
    os.path.join(HERE, "..", "..", "..", "..", ".corpus", "fontisan"),
)
FONTS = os.path.join(CORPUS, "corpus", "fonts")

CASES = [
    # (font, text, features, language, direction)
    ("SourceSans3-Regular.ttf", "Hello world", [], None, "ltr"),
    ("SourceSans3-Regular.ttf", "AVATAR office", [], None, "ltr"),
    ("SourceSans3-Regular.ttf", "AVATAR office", ["-liga"], None, "ltr"),
    ("SourceSans3-Regular.ttf", "abc", ["smcp"], None, "ltr"),
    ("SourceSans3-Regular.ttf", "I l", ["ss01"], None, "ltr"),
    ("SourceSans3-Regular.ttf", "i", [], "tr", "ltr"),
    ("NotoSans-Regular.ttf", "AV fi office", [], None, "ltr"),
    ("NotoSans-Regular.ttf", "fi fi", ["liga[0:2]=0"], None, "ltr"),
    ("NotoSansJP-Regular.otf", "一、", [], "ja", "ltr"),
    ("NotoSansJP-Regular.otf", "一、", [], "ja", "ttb"),
    ("NotoSansJP-Regular.otf", "ま", ["vpal", "vkrn"], "ja", "ttb"),
    ("NotoSans[wdth,wght].ttf", "AV fi office", [], None, "ltr"),
]

out = []
for font, text, features, language, direction in CASES:
    cmd = [
        "hb-shape",
        "--utf8-clusters",
        "--no-glyph-names",
        "--output-format=json",
        "--font-funcs=ot",
        "--shapers=ot",
    ]
    if features:
        cmd.append("--features=" + ",".join(features))
    if language:
        cmd.append("--language=" + language)
    if direction != "ltr":
        cmd.append("--direction=" + direction)
    cmd += [os.path.join(FONTS, font), text]
    raw = subprocess.check_output(cmd, text=True)
    glyphs = json.loads(raw)
    out.append(
        {
            "font": font,
            "text": text,
            "features": features,
            "language": language,
            "direction": direction,
            "expected": glyphs,
        }
    )

path = os.path.join(HERE, "expected.json")
with open(path, "w") as f:
    json.dump({"cases": out}, f, indent=1, ensure_ascii=False)
    f.write("\n")
print(f"wrote {len(out)} cases to {path}")
