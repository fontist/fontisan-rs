# ISO/IEC 14496-22:2026 (OpenType 5th edition)

The engine implements the four feature families added by the 5th edition of
ISO/IEC 14496-22 (OpenType):

| feature | modules | entry points |
|---|---|---|
| `VARC` variable components | `sfnt/edition5/varc.rs`, `instance/edition5.rs` | `Font::varc`, `edition5::validate`, instancing/read |
| `avar` version 2 | `sfnt/variations/avar.rs` | `Font::avar`, `Avar::apply_v2`, instancing |
| beyond 65,535 glyphs (`MAXP`, `GLYF`, `LOCA`, `HHEA`, `VHEA`, `HMTX`, `VMTX`, `GVAR`, `DMAP`) | `sfnt/edition5/extended.rs`, `sfnt/edition5/mod.rs` | `Font::maxp_profile`, `hhea_profile`, `vhea_profile`, `hmtx_profile`, `vmtx_profile`, `glyph_count`, `gvar_extended`, `dmap`, `Outlines` |
| cubic/conic `glyf` outlines (`CUBIC` flag 0x80) | `sfnt/outlines/points.rs`, `sfnt/edition5/curves.rs` | `Point::cubic`, `Outlines::decode_points`, `edition5::curves::{validate_contour, contour_segments}`, conversions |

## Parsing

* **Typed models.** `sfnt/edition5/` holds cursor-based parsers with the same
  error surface as the legacy 1c tables (`EOFError`/`IOError`/`CorruptedTableError`).
  The uppercase extended tables are parsed by `MaxpExtended` (24-bit
  `numGlyphs`), `HheaExtended`/`VheaExtended` (32-bit metric counts),
  `HmtxProfile`/`VmtxProfile`, `GvarExtended` (24-bit `glyphCount`, `Offset24`
  glyph data headers) and `Dmap` (the `cmap` layout plus format-15 UVS
  subtables with 24-bit glyph ids).
* **Selection.** `Font::maxp_profile`, `hhea_profile`, `hmtx_profile`,
  `vhea_profile`, `vmtx_profile`, `glyph_count`, `gvar_extended`, `dmap`,
  `map_codepoint`, `effective_mappings` and `effective_cmap_formats` prefer
  the uppercase tables (per pair) and fall back to the legacy tables. The
  legacy accessors (`Font::maxp`, `hhea`, `hmtx`, `cmap`, ...) are unchanged,
  so all pre-existing Ruby-parity goldens stay byte-identical.
  `Font::outlines` selects `GLYF`/`LOCA` as a pair (a `GLYF` without `LOCA` is
  an error; it never falls back to legacy `loca`) and slices glyphs with a
  32-bit glyph count. Composite components with `GID_IS_24_BIT` (0x2000) read
  a 24-bit glyph id (`GlyfComponent::glyph_id`).
* **VARC.** `varc.rs` parses the header, coverage (formats 1/2), CFF2 INDEX
  glyph records and axis-indices list, `MultiItemVariationStore` (sparse
  regions, 32-bit packed tuple deltas), `Condition` formats 1–5, and the
  variable component records (uint32var flags, 16/24-bit glyph ids, optional
  condition/axis/transform fields, `F4DOT12`/`F6DOT10` transforms, reserved
  bits). Component transforms build the 2x3 matrix with the fontTools order.
* **avar version 2.** `Avar` gains an optional `v2: Avar2` holding the parsed
  `DeltaSetIndexMap` and `ItemVariationStore`; `Avar::apply_v2` applies step 3
  of the specification's processing to raw F2Dot14 coordinates.
* **Cubic/conic glyf.** `Point` gains `cubic: bool`; the `CUBIC` flag (0x80)
  is decoded on simple-glyph points and preserved through composite
  resolution. `curves::validate_contour` enforces the specification's flag
  restrictions (only off-curve, even linear cubic runs, no cubic/quadratic
  mixing between on-curve points) and `curves::contour_segments` decomposes
  mixed contours into line/quadratic/cubic segments with implied on-curve
  midpoints.

## Validation

`edition5::validate(&Font)` (and the opt-in audit check `check_by_code("edition5")`,
`audit::validate_edition5`) reports:
* consistency of the uppercase tables (`GLYF` requires `LOCA` and `MAXP`, LOCA
  length matches the glyph count, `HMTX` requires `HHEA`, `VMTX` requires
  `VHEA`, GVAR glyph count/offsets, DMAP glyph ids in range, both legacy and
  uppercase tables present);
* avar version 2 version/axis-count/offset checks;
* VARC version, coverage-record count, component glyph/condition/axis/variation
  index ranges, reserved flags and store region indices;
* cubic/conic `CUBIC` flag restrictions per glyph and `head.glyphDataFormat`.

The default audit profile (`validate: true`) also accepts the uppercase
tables: `tables_required` and the basic/opentype model requirements resolve
`maxp`/`hhea`/`glyf`/`cmap` from `MAXP`/`HHEA`/`GLYF`/`DMAP` when present, and
the checks read the selected profiles.

## Instancing

`instance::instance_tables` routes fonts with any 5th-edition feature (VARC,
an uppercase extended table, avar version 2, or cubic `glyf` flags) to
`instance/edition5.rs`, which draws every glyph at the requested location with
skrifa (the substrate's reference outline/VARC/avar2 engine), flattens VARC
composites and composites into simple `glyf` outlines (cubic controls keep the
`CUBIC` flag), and writes a static sfnt:

* `MAXP`/`GLYF`/`LOCA`/`HHEA`/`HMTX` (and `VHEA`/`VMTX`) when the glyph count
  exceeds 65,535; lowercase `maxp`/`glyf`/`loca`/`hhea`/`hmtx` otherwise;
* `fvar`, `gvar`/`GVAR`, `avar`, `HVAR`, `VVAR`, `MVAR`, `STAT`, `cvar`,
  `DSIG` and `VARC` are dropped;
* `OS/2`, `name`, MVAR, cvar and layout variations are updated with the same
  helpers as the legacy instancer (on the skrifa-normalized coordinates, so
  avar version 2 is honoured);
* glyph metrics come from skrifa's `GlyphMetrics` (HVAR/phantom deltas
  applied); outlines are emitted unhinted.

## Conversion

* TTF ↔ WOFF round-trips the 5th-edition tables unchanged; WOFF2 encodes
  them as untransformed tables (uppercase tables are custom WOFF2 tags).
* `glyf` → CFF (TTF → OTF) reads `GLYF`/`LOCA`/`MAXP`, emits cubic charstrings
  for `CUBIC` segments (mixed contours are decomposed by
  `edition5::curves::contour_segments`), and rejects more than 65,535 glyphs
  with a clear transformation error (CFF's CharStrings INDEX count is
  uint16). `HHEA`/`HMTX` sources are rewritten to lowercase `hhea`/`hmtx` for
  the CFF container.
* Variable 5th-edition glyph fonts are not converted to CFF2 (the variable
  CFF2 writer only reads the legacy `glyf`/`gvar` pair); the error asks the
  caller to instance first.

## C ABI and Ruby tier

* Additive op `OP_EDITION5 = 16`: font bytes in, JSON out
  (`features`, `extended_tables`, `glyph_count`, `varc`, `avar`, `validation`).
  Load failures use the `READ_FAILED` JSON surface. `ABI_VERSION` stays 3.
* `OP_READ` adds an `"edition5"` object (only on faces carrying an edition-5
  feature, so legacy read goldens are unchanged) and uses the selected
  profiles for `header_fields`, `cmap`, `outlines` and `hmtx_metrics`.
* `OP_INSTANCE`, `OP_CONVERT`, `OP_OUTLINE_HASHES` and `OP_GLYPH_IDS` (DMAP
  aware) serve edition-5 fonts through the paths above.
* The Ruby face needs a repin to the engine commit once this lands (the
  engine-repin workflow dispatches it); the Ruby FFI/native tiers already
  route read/audit/convert/instance/outline_hashes/glyph_ids through these
  ops and receive the new `"edition5"` key in `read` documents unchanged.

## Tests and fuzzing

* `crates/fontisan/tests/fixtures/edition5/` — `gen_fixtures.py` builds the
  deterministic fixtures (`cubic.ttf`, `avar2.ttf`, `varc.ttf`, `wide.ttf`).
* `crates/fontisan/tests/edition5.rs` — read/audit/convert/instance parity
  over all four fixtures, plus the pinned `golden.json` read summaries.
* `crates/fontisan/tests/edition5_fuzz.rs` — deterministic mutation coverage
  of the parsers and the read/audit/convert/instance paths.
* `fuzz/fuzz_targets/edition5.rs` — a cargo-fuzz target over the direct
  parsers and the same engine paths, seeded with the small fixtures.
