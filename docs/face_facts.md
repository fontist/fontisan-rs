# Face facts and the text-shaping layer (DesignCraft split)

`fontisan-rs` owns the pure per-face facts derived from font bytes and the
text-level shaping helpers over our GSUB/GPOS engine. Fontist owns filesystem
discovery, catalogs, scoped views and fallback/selection policy. The split and
the source material were evaluated from DesignCraft `crates/fonts` at commit
`f141dd47`; the adapted code keeps the upstream MIT notice (see `NOTICE`).

## Per-face facts

All APIs are on `fontisan::sfnt::Font` (re-exported at `fontisan::sfnt`):

| Area | API | Notes |
|---|---|---|
| Names | `Font::face_names() -> Option<FaceNames>` | typographic (IDs 16/17) over legacy (1/2), legacy family split (`legacy_family_split`), WWS (21/22, only when different), localized family/style aliases, full and PostScript names. `FaceNames` also mirrors the legacy pair as `legacy_family`/`legacy_style`. |
| Name helpers | `sfnt::names::{norm, norm_chars, same_style, base_style, style_weight, style_italic}` | style-name normalisation and trait inference (`style_weight` returns 400 when unknown) |
| Kind | `Font::kind() -> FaceKind`, `sfnt::kind::{read_kind, classify, panose_distance, format_from_tags}` | format (`TrueType`/`OpenType`/`Variable`/`Color`), class (`Serif`, `SlabSerif`, `SansSerif`, `Script`, `Monospaced`, `Decorative`, `Symbol`, `Other`), PANOSE. `Font::kind()` falls back to the `l`/`I` outline serif heuristic when the tables and family name say nothing. |
| Menu group | `Font::group(family) -> GroupInfo`, `sfnt::group::{declared_group, covered_group, group_of_language, group_of_tag}` | `FontGroup` (`Western`, `Japanese`, `ChineseSimplified`, `ChineseTraditional`, `Korean`) and the native CJK family name. Precedence: `meta` `dlng`/`slng` → `name` languages → OS/2 code pages (family region tag breaks ties) → cmap coverage. Menu label/sort policy stays in fontist. |
| Line metrics | `Font::line_metrics() -> Option<LineMetrics>` | `units_per_em`, `ascent`, `descent` (negative), `leading`, `typo_ascent`, `cap_height`, `x_height`; OS/2 typo metrics when `USE_TYPO_METRICS`, else hhea (skrifa/FreeType's selection), cap/x measured from the `H`/`x` outlines when undeclared. |
| Vertical metrics | `Font::v_advance(gid)`, `Font::v_origin(gid)`, `Font::em_box()`, `Font::declared_em_box()`, `Font::ideographic_em_box()`, `Font::icf_box()` | `v_advance` from `vmtx` (else one em); `v_origin` from `VORG`, else glyph top + `vmtx` top side bearing, else the em box top. `em_box` is `(top, bottom)` + `EmBoxSource::{Ideographic, CapHeight, Assumed}`: `BASE` `idtp`/`ideo` (Han/kana/DFLT script rank), CJK one-em typo pair, cap-height centred, or 0.88 em assumed. `icf_box` is `BASE` `icft`/`icfb` (one side mirrored) else the em box inset by 5%. |
| Features | `Font::features() -> FontFeatures` | union of GSUB and GPOS feature tags plus the `uiNameID` name of `ss01`..`ss20` (FeatureParams format 1). |
| Instance PostScript name | `Font::instance_postscript_name(&[([u8;4], f32)]) -> Option<String>` | Adobe TN #5902: named instance `postScriptNameID` (used as it stands, legal chars only), else family prefix (ID 25 → 16 → 1) + subfamily; arbitrary point `_<decimal><tag>` per non-default axis; 63-character limit with digest last resort. `None` for a static font. |
| Glyph lookup | `Font::glyph_for(c) -> u32`, `Font::first_glyph(&[char]) -> u32` | 0 = `.notdef`, through the best Unicode cmap subtable (`Cmap::best_mappings`: format 12 `(3,10)`/`(0,4)` preferred over format 4 `(3,1)`, the fontTools/skrifa selection). `Font::cmap()` and `Cmap::mappings()` keep the Ruby reference's `(3,10) -> (3,1) -> platform 0` selection for read goldens. |
| Traits | `Font::traits() -> FaceTraits`, `sfnt::names::face_traits` | `weight` (OS/2 `usWeightClass`, else `head.macStyle` bold → 700, else style-name weight) and `italic` (OS/2 italic/oblique bits, `head.macStyle`, `post` italic angle, else style name). |
| Coverage | `Font::codepoint_count() -> usize`, `Font::coverage_ranges() -> Vec<(u32, u32)>` | mapped non-`.notdef` codepoints and sorted inclusive `(start, end)` coverage ranges (adjacent codepoints merged) in the best Unicode cmap subtable (format 12 preferred over format 4). |
| Facts document | `Font::face_facts_json() -> Json`, `sfnt::face_facts_json(&Font)` (also `fontisan::face_facts_json`) | the canonical Ruby `Reference.facts` per-face schema: `index`, `format` (file format), `names`, `traits`, `kind`, `group`, `line_metrics`, `vertical`, `features`, `variable`, `axes` (raw 16.16 `min_raw`/`default_raw`/`max_raw`/`name_id`), `named_instance_count`, `coverage { codepoints, ranges }`. `coverage.ranges` is additive (index format v5 compatible): sorted inclusive `[start, end]` pairs from the best Unicode cmap, at most `MAX_COVERAGE_RANGES` (8,192) entries; when the face has more, only the first 8,192 ranges are emitted and `coverage.ranges_truncated` is `true` (absent otherwise). Font units are integers rounded half away from zero. Shared by the C ABI and the native bindings. |
| Face index | `Font::face_index() -> usize` | the `font_index` the face was loaded with (collection member index; 0 for a plain font). |
| Light scan | `fontisan::scan::scan_meta_path(path) -> Vec<MetaFace>`, `scan::scan_meta_bytes(&[u8])` | the `file_face_names` strategy: reads only the table directory plus `name`, `OS/2`, `meta`, `post` (and `cmap` only when the font declares no language or code page). Caps: 256 faces, 1 MiB `name`, 64 KiB small tables, 4 MiB `cmap`; faces without `glyf`/`CFF `/`CFF2`/`VARC` are skipped; a TTC is read face by face. `MetaFace` carries names, group/native, kind/PANOSE and `variable` (an `fvar` table exists). |

Loading modes still apply: in `metadata` mode tables outside the metadata set
are gated out (as for every other `Font` accessor), so the fact APIs fall back
to their defaults; call them on a full-mode `Font` (`Font::from_bytes`) for
complete facts.

## Text-shaping layer (`fontisan::sfnt::shape::text`)

Over the existing glyph-run engine (`Font::shape_glyphs`):

* `Font::shape_text(text, features, map, context) -> Result<Vec<TextGlyph>, ShapeError>`
  — UTF-8 to glyphs, clusters are byte offsets in `text`; bidi and script runs
  via `unicode-bidi`/`unicode-script`; OpenType script tag from the ISO 15924
  short name (HarfBuzz's special cases); BCP 47 language → OpenType language
  system tag for `locl` (common language subset); ranged features; the
  InDesign-style presentation-ligature fallback (`ff`, `fi`, `fl`, `ffi`, `ffl`
  via U+FB00–U+FB04, kerning re-probed against the ligature, monospaced and
  Turkish/Azerbaijani dotless-i exemptions); `map` substitutes characters while
  clusters stay byte offsets.
* `Font::shape_text_with_options(text, features, map, context, &ShapeOptions)`
  (and the vertical form `shape_text_vertical_with_options`) — the same text
  layer with explicit options: `ShapeOptions::variations` (normalized `fvar`
  coordinates in `[-1, 1]`, see `Font::normalize_variations` for user-space
  design coordinates through `fvar` + `avar`) reach GSUB FeatureVariations,
  GPOS variation data and HVAR/VVAR advance deltas; `ShapeOptions::limits`
  tunes the work budget. The default limits scale with `text.len()` through
  `ShapeLimits::for_input` (a base budget plus a per-input allowance), so a
  64 KB single run shapes; explicit limits are used as given.
* `Font::shape_text_vertical(text, features, map, context)`
  — upright top-to-bottom: `vert` on by default (with HarfBuzz's global search
  over the FeatureList even when the chosen LangSys omits it), horizontal-only
  defaults off, `vkrn`/`vpal` when the caller turns them on, advances from
  `vmtx` (negative `y_advance`; VVAR advance height deltas when variations are
  given), `x_advance` zero.
* `Font::shape_glyphs(&[ShapeGlyphInput], &ShapeOptions)` — the glyph-run
  engine: GSUB/GPOS (with FeatureVariations and GPOS variation data at the
  normalized coordinates), HVAR horizontal / VVAR vertical advance deltas.
* `Font::normalize_variations(user_coords) -> Vec<f32>` — user-space `fvar`
  coordinates in axis order (defaults for missing axes, clamped to the axis
  range) normalized to `[-1, 1]` with the `avar` segment map (and `avar` v2
  deltas) applied.
* `ShapeContext { before, after, language, split_marks, unjoined }`,
  `RangedFeature { tag, enabled, start, end }`, `feature("liga" | "-kern" |
  "+ss01")`, `features_in(features, range)`.
* Helpers: `is_rtl(c)`, `joins_next(c)`, `joins_prev(c)`, `joined_at(text, at)`.
* `TextGlyph { gid, cluster, x_advance, y_advance, x_offset, y_offset,
  safe_tatweel_before, rtl }` in font units, y up.

### Consumer contract and engine limits

This is the HarfBuzz-free text layer over our own GSUB/GPOS engine; the engine
is not replaced with harfrust. Documented limits:

* Complex-script shaping (own engine, no harfrust/skrifa shaping):
  * **Arabic joining**: the Unicode Joining_Type state machine assigns
    `isol`/`init`/`medi`/`fina` (and Syriac `fin2`/`fin3`/`med2`) as
    per-glyph feature masks over the GSUB engine; lam-alef and the other
    `rlig` ligatures come from the font's lookups once the joining forms are
    in place. `ShapeContext::before`/`after` join across run boundaries;
    `safe_tatweel_before` is the joining machine's flag. `unjoined` turns the
    joining forms, `rlig` and `calt` off.
  * **Mark reordering**: combining marks are stably sorted by the modified
    combining class (the Unicode canonical class with the Hebrew, Arabic
    Shadda, Telugu, Thai, Lao and Tibetan permutations) plus the Arabic TR53
    and Hebrew meteg reorderings. Combining marks share their base
    character's cluster by default (monotone graphemes);
    `ShapeContext::split_marks` gives every character a cluster of its own
    (`MonotoneCharacters`).
  * **Indic reordering**: Indic syllabic/positional categories from UCD, a
    syllable machine, initial reordering (base consonant, matra and reph,
    `rphf`/`pref`/`blwf`/`pstf`/`vatu` would-substitute checks), the basic
    feature sequence (`nukt`, `akhn`, `rphf`, `rkrf`, `pref`, `blwf`, `abvf`,
    `half`, `pstf`, `vatu`, `cjct`), final reordering (pre-base matras,
    reph, pre-base-reordering Ra, `init` for a word-initial left matra) and
    `init`/`pres`/`abvs`/`blws`/`psts`/`haln` with `liga` off.
  * **AAT**: fonts with `morx`/`mort` and no OpenType GSUB/GPOS (GeezaPro
    and the other AAT-only macOS fonts) shape through `morx` (rearrangement,
    contextual, ligature, non-contextual and insertion subtables over
    extended state tables) or `mort` (the same subtables over legacy state
    tables), with chain feature flags, direction/reversal coverage and
    deleted-glyph cluster merging, then Apple `kern` version 1 format-1 state
    machines (horizontal and cross-stream).
* Limits: Unicode normalization (decomposition/recomposition) is not
  performed; Khmer, Myanmar and USE reordering are not implemented;
  complex-script shaping is horizontal only (vertical shaping keeps the
  simple path); fonts with both OpenType layout and `morx`/`mort` use
  OpenType (unlike HarfBuzz's morx-first rule); `feat`/`ltag` feature
  mapping, `kern` formats 0/2/3 and `kerx` are not applied; Arabic fallback
  presentation-form shaping and Unicode mirroring are not performed.
* Ranged features are applied by splitting a run into segments where the active
  feature set is uniform (boundaries snapped to UTF-8 character boundaries); a
  lookup never crosses a segment boundary, so kerning/ligatures can be lost
  where a range ends mid-word. Without ranged features a run is shaped in one
  piece. A feature off for any byte of a segment is off for the segment (matching
  HarfBuzz for features that need every letter, such as `liga`).
* Vertical shaping reads `vmtx`/`vhea` with VVAR advance height deltas at
  non-default variation coordinates; GPOS offsets are relative to the glyph's
  vertical origin as in HarfBuzz's finish step.
* `ShapeContext::language` maps a common subset of BCP 47 tags (plus
  `zh-Hans`/`zh-Hant`, `tr`, `az`, `crh`, `gag`, `kk`, `tt`, …); unknown tags
  leave the default LangSys.

## C ABI (additive, ABI version 3)

New op codes (existing struct layouts and call semantics are unchanged; see
`include/fontisan.h` for the exact byte layouts):

| Op | Code | Input | Payload |
|---|---|---|---|
| `OP_FACE_FACTS` | 17 | 16-byte prefix (u32 BE face index, 12 reserved) + font bytes | the canonical per-face facts JSON of `Font::face_facts_json()`: `index`, `format`, `names`, `traits`, `kind`, `group`, `line_metrics`, `vertical` (em/ICF boxes + source), `features` (tags + stylistic sets), `variable`, `axes` (raw 16.16), `named_instance_count`, `coverage` |
| `OP_INSTANCE_PSNAME` | 18 | u32 BE face index, u32 BE axis count N, N × (tag[4], i32 BE 16.16), font bytes | UTF-8 TN #5902 name (empty = `None`) |
| `OP_SCAN_META` | 19 | UTF-8 path of one font file | packed rows (`read_ops::pack`) of `MetaFace::to_json` |
| `OP_SHAPE_TEXT` | 20 | u32 BE font length F, u32 BE face index, F font bytes, flags u32 (bit 0 vertical, bit 1 unjoined), feature_count u32, language_len u32, map_mode u32 (0 identity, 1 uppercase, 2 lowercase), features × 16 bytes (tag[4], start u32, end u32, enabled u32), language bytes, text bytes | JSON `{"glyphs":[{gid,cluster,x_advance,y_advance,x_offset,y_offset,rtl,safe_tatweel_before},…]}` |

Handles (`fontisan_handle_call`) support `OP_FACE_FACTS` (no input),
`OP_INSTANCE_PSNAME` (coordinate list only) and `OP_SHAPE_TEXT` (shape
parameters only), using the handle's fully parsed face.

## Not ported (on purpose)

Bundled OFL fonts and product defaults (`DEFAULT_FAMILY`, `FALLBACK_FAMILY`),
the process-global `FontDb`, `FaceRef`, outline caches and `BezPath` rendering
helpers, `harfrust` and its
`VerticalFuncs`, document
font loading and filesystem policy (fontist), and editorial substitution tables
(fontist).
