# Changelog

## 0.1.9

### Complex-script shaping (own engine)

* Arabic joining: Unicode Joining_Type state machine (`ArabicShaping.txt`
  U/R/D/C/L/T, with Syriac Alaph and Dalath Rish groups) assigning the
  `isol`/`init`/`medi`/`fina` (and `fin2`/`fin3`/`med2`) features as
  per-glyph masks over the GSUB engine; lam-alef and other `rlig` ligatures
  form from the font's own lookups; joining reads `ShapeContext::before`/
  `after`; `safe_tatweel_before` comes from the joining machine.
* Mark reordering: canonical combining-class ordering by the standard
  modified combining class (Hebrew, Arabic Shadda, Telugu, Thai, Lao,
  Tibetan permutations) plus the Arabic TR53 modifier-mark and Hebrew meteg
  reorderings; cluster formation with `split_marks` support.
* Indic reordering: syllable machine and initial/final reordering using UCD
  Indic syllabic/positional categories, `rphf`/`pref`/`blwf`/`pstf`/`vatu`
  would-substitute checks, and the basic Indic feature sequence over ordered
  masked lookup stages (`nukt`, `akhn`, `rphf`, `rkrf`, `pref`, `blwf`,
  `abvf`, `half`, `pstf`, `vatu`, `cjct`, then `init`, `pres`, `abvs`,
  `blws`, `psts`, `haln`; `liga` off).
* AAT: `morx` chains and subtables (rearrangement, contextual, ligature,
  non-contextual, insertion) over extended state tables, with chain feature
  flags, direction/reversal coverage and deleted-glyph cluster merging;
  Apple `kern` version 1 format-1 state machines (horizontal and
  cross-stream). `mort` chains (legacy state tables) are supported too.
  AAT-only fonts (GeezaPro) shape through this path.
* Complex-script runs shape through `ShapeOptions` (variations/limits) and
  the best-Unicode cmap.
* Generated UCD 17.0.0 tables (joining types, combining classes, modified
  combining classes, Indic categories/positions, general category) in
  `sfnt::shape::unicode_data`; generator in
  `scripts/gen_unicode_shaping_tables.py`.
* Limits: no Unicode normalization decomposition/recomposition, no
  Khmer/Myanmar/USE, horizontal complex shaping only, no `kerx` or `kern`
  formats 0/2/3, no AAT `feat`/`ltag` feature mapping, `stch` stretching;
  dual-layout fonts use OpenType layout rather than `morx`.

### Shaping quick wins

* `ShapeLimits::for_input` scales the work budget with run length;
  `shape_text_with_options` / `shape_text_vertical_with_options` expose
  options.
* Best Unicode cmap selection: format 12 `(3,10)`/`(0,4)` preferred over
  format 4 `(3,1)` for shaping, `glyph_for`, `codepoint_count` and coverage
  ranges.
* Variation coordinates threaded through the text layer, including HVAR
  advance-width and VVAR advance-height deltas.
* Shaping performance work (lookup/subtable/ClassDef caches) and
  `BENCHMARKS.md`.
