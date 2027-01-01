# fontisan

Pure-Rust font engine: read, scan, audit and convert fonts (TTF, OTF, TTC,
WOFF, WOFF2). It is the engine behind the [fontisan](https://github.com/fontist/fontisan)
Ruby gem and has no C dependencies. An optional, versioned C ABI is available
behind the `ffi` feature (header: `include/fontisan.h`).

```toml
[dependencies]
fontisan = "0.1"
```

```rust
// Scanning never panics on bad input: a failure becomes a row with an error.
let rows = fontisan::scan::scan_bytes(b"not a font", "broken.ttf");
assert_eq!(rows.len(), 1);
```

## C ABI handles and bounded parallel batches

The C ABI (`include/fontisan.h`, `ffi` feature) gained an opaque handle API and a bounded
parallel batch API additively in ABI version 3; existing struct layouts and call semantics are
unchanged.

* `fontisan_handle_open` copies the source bytes, loads the requested face once (mode/lazy flags,
  collection face index) and caches the parsed font, read row, outline hashes, glyph map and
  audit reports per validation profile. Repeated `fontisan_handle_call` queries reuse that cached
  state and are safe for concurrent reads; `fontisan_handle_close` frees the handle.
* Handle operations reuse the stateless op codes with the input stripped of the font bytes:
  `OP_READ`, `OP_OUTLINE_HASHES`, `OP_GLYPH_IDS`, `OP_AUDIT`, `OP_CONVERT`, `OP_SUBSET` and
  `OP_INSTANCE`. Their payloads and errors match the stateless ops byte-for-byte (face 0 for
  collection-scoped ops; read/outlines/glyph_ids/audit follow the handle's face).
* `fontisan_batch` runs `OP_SCAN` or `OP_AUDIT_DIR` over a directory with a configured worker
  count (clipped to `FONTISAN_MAX_BATCH_WORKERS`), deterministic path ordering identical to the
  sequential ops, per-item panic containment and the existing error-row model. Handle magic
  mismatches report the appended `FONTISAN_E_INVALID_HANDLE` status.

## COLR v1 colour glyphs

`Font::colr()` returns the typed `Colr` model: the v0 base glyph/layer records
and the v1 header offsets, `BaseGlyphList`, `LayerList`, `ClipList` (ClipBox
formats 1/2), `DeltaSetIndexMap` (`Colr::var_index_map`) and the resolved
paint graph for every format 1-32 (`Colr::paint_for_glyph` /
`Colr::paint_for_layer`) under cycle, depth and node budgets.

* `Colr::validate_references(num_glyphs, palette_entries)` reports glyph IDs at
  or past `maxp.numGlyphs`, palette indices at or past
  `CPAL.numPaletteEntries` (`0xFFFF` is the text foreground colour), base glyph
  layer ranges past the layer records, unsorted base glyph / clip records,
  overlapping clip ranges, paint graphs or LayerList entries that fail to
  resolve, and `varIndexBase` sequences that overflow `u32`. The `strict`
  validation profile surfaces these as `colr.glyph_id`, `colr.palette_index`,
  `colr.var_index`, `colr.paint`, `colr.clip` and `colr.order` issues from the
  `strict_spec` check.
* Static instancing resolves every `PaintVar*` paint, `VarColorLine` stop,
  `VarAffine2x3` transform and `ClipBoxFormat2` box at the instance's
  normalized location (DeltaSetIndexMap lookup, `0xFFFFFFFF` / `0xFFFF`/`0xFFFF`
  meaning no variation, `ot_round` deltas, alpha clamped to `[0, 1]`, floating
  clip boxes expanded outward) and rewrites COLR v1 into its static form with
  no `DeltaSetIndexMap` or `ItemVariationStore`.
* The read document carries the parsed COLR table in a `colr` section when the
  table is available (version, colour glyph IDs, v0 records, resolved v1 paint
  graphs and clip boxes, variation-offset flags); the Ruby tier emits the same
  document. `Instance` over the C ABI (`OP_INSTANCE`) applies the same COLR v1
  instancing.

## Error kinds

Every engine error reports the Ruby class and message (the Ruby tier is the contract) and a
stable `ErrorKind` (`InvalidFont`, `InvalidAxis`, `InvalidCoordinates`, `Io`, `Unsupported`,
`Subsetting`, `CorruptedTable`, `MissingTable`, `InvalidArgument`, `Truncated`, `Other`).
Map errors by kind, not by message: `sfnt::Error::kind()`, `convert::ConvertError::kind()`,
`subset::SubsetError::kind()`. Over the C ABI the kind is `fontisan_result.error_kind`
(`FONTISAN_KIND_*`). The field was appended to the result block without an ABI bump: the block
is engine-allocated and read-only, so callers built against the earlier 64-byte layout are
unaffected; `header.struct_size >= 72` (64-bit) says the field is present. Values are append
only.

## Face facts and text shaping

Pure per-face facts from font bytes (DesignCraft split; adapted code carries
its MIT notice in `NOTICE`; details in `docs/face_facts.md` in the repository):

* `Font::face_names()` — typographic over legacy names, WWS names, localized
  family/style aliases, legacy family split, full and PostScript names;
  `sfnt::names::{norm, base_style, same_style, style_weight, style_italic}`.
* `Font::traits()` — weight and italic (`FaceTraits`); `Font::codepoint_count()`.
* `Font::face_facts_json()` — the canonical `Reference.facts` per-face JSON
  document (index, format, names, traits, kind, group, line metrics, vertical
  boxes, features, axes with raw 16.16 values, coverage `{ codepoints, ranges }`
  with bounded inclusive ranges from the best Unicode cmap — format 12
  preferred over format 4); shared by the C ABI `OP_FACE_FACTS` and native
  bindings.
* `Font::kind()` — format, class (`FontClass`) and PANOSE; `panose_distance`.
* `Font::group(family)` — menu group (`FontGroup`) and native CJK family name.
* `Font::line_metrics()`, `Font::v_advance(gid)`, `Font::v_origin(gid)`,
  `Font::em_box()`, `Font::icf_box()` — line and vertical metrics, ideographic
  em box (`BASE`/OS/2/cap-height/assumed) and ICF box.
* `Font::features()` — GSUB+GPOS feature tags and `ss01`..`ss20` UI names.
* `Font::instance_postscript_name(coords)` — Adobe TN #5902 instance names.
* `scan::scan_meta_path(path)` / `scan::scan_meta_bytes(bytes)` — light
  table-directory scan (`name`/`OS/2`/`meta`/`post`, `cmap` only when needed)
  returning `MetaFace` rows.
* `Font::shape_text` / `Font::shape_text_vertical` (and the
  `_with_options` forms taking `ShapeOptions` for variations and scaled/
  custom `ShapeLimits`) — text-level shaping over the GSUB/GPOS glyph-run
  engine: UTF-8 byte clusters, bidi/script runs, ranged features, BCP 47
  `locl` languages, presentation-ligature fallback, vertical (`vert`,
  `vmtx`/VVAR) shaping, HVAR advance deltas and FeatureVariations/GPOS
  variation data at normalized coordinates (`Font::normalize_variations`
  maps user-space `fvar` coordinates). Complex-script shaping runs on the
  same own engine: Arabic joining (`isol`/`init`/`medi`/`fina`, lam-alef via
  `rlig`, joining across run context, `safe_tatweel_before`), canonical
  combining-mark reordering (modified combining classes, Arabic TR53 / Hebrew
  reordering), Indic syllable segmentation with initial/final reordering and
  the Indic feature sequence, and AAT `morx` + Apple `kern` format-1 state
  machines for AAT-only fonts (GeezaPro). HarfBuzz-free; limits (no Unicode
  decomposition, no Khmer/Myanmar/USE, horizontal complex shaping only, no
  `mort`/`kerx`, OpenType preferred over `morx` on dual-layout fonts) are
  documented in `sfnt::shape::text`.
* `sfnt::testing` (feature `testing`) — synthetic font builders for tests.

C ABI additions (ABI version 3, additive op codes): `OP_FACE_FACTS` (17),
`OP_INSTANCE_PSNAME` (18), `OP_SCAN_META` (19) and `OP_SHAPE_TEXT` (20), also
available on font handles (except the path-based `OP_SCAN_META`).

Minimum supported Rust version: 1.85. License: BSD-3-Clause.
