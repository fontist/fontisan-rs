# Incremental Font Transfer (IFT)

`fontisan` implements the W3C **Incremental Font Transfer** Candidate
Recommendation Draft of 18 November 2025 (<https://www.w3.org/TR/ift/>). The
feature lives in the new `fontisan::ift` module and is additive: fonts without
`IFT `/`IFTX` tables behave exactly as before.

## What is implemented

| Area | API | Spec |
|---|---|---|
| `IFT ` / `IFTX` Patch Map Tables (format 2) | `ift::PatchMap::parse`, `encode`, `matching_entries`, `mark_ignored_by_url`; `ift::IftTables::from_font` / `from_bytes` | §5.3, §5.3.1, §5.3.2 |
| Sparse Bit Set code points | `ift::sparse::decode` / `encode` (branch factors 2, 4, 8, 32; height limits; bias; U+10FFFF clamp) | §5.3.3 |
| URL templates and entry IDs | `ift::url_template::{expand, validate, UrlTemplateBuilder, EntryId}`; base32hex and URL-encoded padded base64url; `d1..d4` | §5.3.4 |
| Table Keyed patches (`iftk`, formats 1 and 2) | `ift::TableKeyedPatch::{parse, encode, diff, apply, apply_tables}`, `TablePatch` | §6.2, §6.2.1 |
| Glyph Keyed patches (`ifgk`, format 3) | `ift::GlyphKeyedPatch::{parse, encode, apply}`, `GlyphPatches` | §6.3, §6.3.1 |
| Encoder | `ift::encode` → `IftEncoding { initial_font, patches }` | §7 |
| Inspection | `ift::inspect_bytes` (canonical JSON) | — |
| Validation | `ift::validate_font`; audit check `ift`; `strict` profile | §4.1, §5.2, §5.3, §6 |

Error surface: `ift::IftError` carries a Ruby-style `class` (`Fontisan::IftError`
for malformed IFT data, `ArgumentError` for bad arguments) and a message;
`IftError::kind()` maps to the crate's `ErrorKind`.

### Parsing and interpretation

`PatchMap::parse` implements *Interpret Patch Map* and *Interpret Patch Map
Entry* exactly: `format == 2`, reserved bytes 0, flags bits 0–1 only,
`defaultPatchFormat` in 1..=3, entry count limit (100 000, a DoS guard),
features and design space segments (rejecting `start > end`), child entry
indices restricted to prior entries, numeric entry-ID deltas
(`id + 1 + floor(delta / 2)`, signed 24-bit) or string IDs with 23-bit lengths,
multi-URL entries (first URL primary, the rest preload URLs), patch format
overrides, bias (none / uint16 / uint24) with sparse bit sets, the ignored bit,
and URL template expansion for every generated URL.

Entry intersection follows *Check entry intersection*: an empty set on the
entry side is a wildcard; an empty set on the target side only intersects an
empty entry set; child entries combine conjunctively or disjunctively and may
themselves have children. `matching_entries` evaluates the DAG in one forward
pass (children always reference prior entries).

`PatchMap::encode` is the inverse. It always writes explicit entry IDs (bit 2)
for a lossless round trip and rejects every invariant the decoder enforces,
including that each stored URL equals the template expansion of its ID.
Numeric and string IDs cannot be mixed in one table.

### Patches

* **Table Keyed** (`iftk`): header `format`, reserved 0, 16-byte
  `compatibilityId`, `patchesCount`, sorted offset array, `TablePatch`
  records (`tag`, flags replace/drop, `maxUncompressedLength`, Brotli stream).
  Delta streams are compressed with the base table as the shared LZ77
  dictionary; replacements use no dictionary. Decompression enforces
  `maxUncompressedLength` and rejects trailing bytes after the Brotli stream.
  Applying checks the compatibility ID and requires the base font to have an
  `IFT ` or `IFTX` table; duplicate-tag patches after the first are ignored;
  tables not mentioned are copied from the base font.
* **Glyph Keyed** (`ifgk`): header plus Brotli-compressed `GlyphPatches`
  (ascending unique glyph IDs and table tags, sorted `glyphDataOffsets`).
  Applying synthesises:
  * `glyf` → rebuilt glyph records plus rebuilt `loca` (short or long as
    `head.indexToLocFormat` says; short-loca overflow is an error);
  * `gvar` → glyph variation data replaced, shared tuples preserved, offset
    width widened to uint32 when needed;
  * `CFF `/`CFF2` → CharStrings INDEX replaced at the patch map's
    `cffCharStringsOffset` / `cff2CharStringsOffset` (the INDEX must be the
    last element, followed only by 4-byte zero padding; the offSize is
    re-minimised);
  * any other table tag in a glyph keyed patch is ignored, per §6.3.1.
  After synthesising, the patch map table whose `compatibilityId` matches is
  updated with *Remove Entries from a Patch Map* (the applied URL's entry is
  marked ignored) and copied into the extended font.

### Encoder

`ift::encode(font_bytes, base_codepoints, segments, &IftEncodeOptions)`
converts a font into an incremental font:

1. It builds the patch graph over distinct subset definitions: the base
   definition plus every union of the requested segments. Each edge adds one
   not-yet-covered segment; its entry's subset definition is the newly added
   code points. The graph is capped (`max_nodes`, default 64 — 2^n nodes for n
   independent segments).
2. Each node is subset through the existing `web` profile (layout-aware, GSUB
   closure, composite closure) and re-assembled alphabetically with an `IFT `
   table whose entries point at its child patches. Compatibility IDs are
   derived deterministically (SHA-256 over a font-derived seed and the node
   definition) and are unique per node.
3. Patch IDs are sequential numeric IDs; URLs come from the URL template
   (default `ift/<id32>.ift_tk`, RFC 4648 base32hex, per the spec's `.ift_tk`
   file-extension recommendation).
4. Every edge becomes a `TableKeyedPatch::diff(parent_tables, child_tables)`
   at Brotli quality 5 by default (`brotli_quality` 0..=11). The IFT table
   change (new compatibility ID, new entries) is part of each patch, so
   applying a patch obeys the invalidation mode.
5. The result is `IftEncoding { initial_font, initial_definition,
   compatibility_id, patches }`, where each `IftPatchFile` carries its URL, ID,
   format, compatibility ID, bytes and source/added/target subset definitions.

`IftEncodeOptions::patch_format` selects Table Keyed full invalidation (1) or
partial invalidation (2, the default). Glyph Keyed encoding is not produced by
the encoder (glyph keyed *decoding/validation/application* is complete).

**CFF/CFF2 limitation:** §5.2 requires the CharStrings INDEX to be the last
element of CFF/CFF2 tables. The existing subsetter emits Private DICT/local
subroutine blocks after the CharStrings INDEX, so `ift::encode` rejects
CFF/CFF2 fonts with an `ArgumentError` rather than emitting a non-conformant
incremental font. Table Keyed encoding is available for `glyf` fonts (the
corpus TTFs), and validation still checks the §5.2 CFF/CFF2 rules.

## Validation

* `ift::validate_font(font)` returns `IftIssue { table, kind, message }`:
  parse errors, `IFTX` without `IFT `, equal compatibility IDs between
  `IFT ` and `IFTX`, and the §5.2 CFF/CFF2 CharStrings rules (offset present,
  matches the CFF Top DICT CharStrings operator, INDEX is last with only 0
  padding). Non-incremental fonts produce no issues.
* Audit check code `ift` (`audit::IFT_REGISTRY`, resolved by
  `audit::check_by_code("ift")`) emits the same findings as `Issue`s of
  category `ift` with locations `ift.<kind>`. It is kept out of the default
  audit registry so existing parity goldens are unchanged.
* The `strict` validation profile now runs the IFT rules through
  `strict_spec` (`ift.patch_map`, `ift.iftx_without_ift`,
  `ift.compatibility_id`, `ift.charstrings`, `ift.structure`). Fonts without
  IFT tables emit nothing new, so the profile's existing output is unchanged.
* `ift::inspect_bytes(bytes)` returns JSON with `incremental`, `valid`,
  `tables` (parsed header, entries, codepoint ranges, feature tags, design
  space, IDs, URLs) and `issues`.

No validation profile YAML was added or changed: the profile files are
byte-identical to the fontisan Ruby mirror, and adding a profile requires a
matching Ruby check code. Extending `strict_spec` and the opt-in `ift` check
updates the profile behavior without changing the shared YAML.

## Browser and format interoperability

* **Opt-in:** Browsers only treat a font as incremental when the page opts in
  with the CSS Fonts 4 `tech(incremental)` keyword, for example
  `src: url("Font-Incremental.ttf") tech(incremental);` or
  `@when font-tech(incremental) { ... }`. Without the opt-in the whole file is
  fetched and used as a normal font; the `IFT `/`IFTX` tables are not in the
  OpenType standard and are harmless unknown tables to other consumers. Use
  `unicode-range` to match the fully expanded font's coverage so clients avoid
  loading the incremental font for unsupported characters.
* **Patch URL resolution:** entry URLs expand from the table's URL template
  (relative URLs resolve against the initial font URL). Servers should allow
  the initial font's CORS settings to cover patch requests; browsers send
  `mode: cors`, `destination: font` and the initial font as referrer.
* **WOFF2:** IFT fonts may be WOFF2-compressed as long as the decoded table
  bytes are unchanged. A WOFF2 encoder may Brotli-compress `IFT `/`IFTX`
  like any table. If WOFF2's transformed `glyf`/`loca` is used, Table Keyed
  patches must not modify `glyf` or `loca` (§5.1); Glyph Keyed patches are
  the compatible option there. For Table Keyed encodings, disable the
  WOFF2 glyf/loca transform (or ship uncompressed sfnt/WOFF 1).
* **Patch file extensions:** the spec recommends `.ift_tk` for Table Keyed
  patches; the default encoder template uses `.ift_tk`.
* **Request limits:** clients cap a single extension run at 100 invalidating
  patches and 2000 patches total (§4 step 9) and never request the same URL
  twice. The encoder's default `max_nodes` of 64 keeps patch graphs well
  inside those limits for typical segmentations.
* **Offline/fully expanded:** §4.7 lets a client fully expand an incremental
  font; `ift::PatchMap::matching_entries` with a definition covering the whole
  font lists every remaining patch, and `ift::apply_patch` applies them in
  order.

### C ABI (`fontisan.h`, ABI 3, additive ops 13–15)

| Op | Input | Payload |
|---|---|---|
| `FONTISAN_OP_IFT_INSPECT` (13) | font bytes (ttf/otf/woff/woff2) | inspection JSON (`inspect_bytes`) |
| `FONTISAN_OP_IFT_ENCODE` (14) | 8-byte options header (`u8` quality 0=default, `u8` format 0=default/1/2, 6 reserved 0), `u32 BE` base count + base code points, `u32 BE` segment count + per-segment (`u32 BE` count + code points), font bytes | `u32 BE` manifest length, manifest JSON, `u32 BE` blob count, blobs (`u32 BE` length + bytes): blob 0 = initial font, blobs 1.. = patches in manifest order |
| `FONTISAN_OP_IFT_APPLY` (15) | `u32 BE` format (1/2/3), 16-byte compatibility ID, `u32 BE` URL length + UTF-8 URL, `u32 BE` patch length + patch bytes, base font bytes | extended sfnt |

Failures use status `FONTISAN_E_CONVERT_FAILED` with the message
`<ruby class>: <message>` and a matching `error_kind`.

### Ruby tiers

The fontisan Ruby gem's `:ffi` tier calls any op through
`Fontisan::Ffi::Client#call(op, input, flags)`. Wrapping these three ops on the
Ruby side is a thin `serve_ift_*` layer:

* `Fontisan.ift_inspect(path)` → `OP_IFT_INSPECT` over the file bytes, parse
  the JSON payload;
* `Fontisan.ift_encode(path, base:, segments:)` → build the prefix, call
  `OP_IFT_ENCODE`, split the manifest and blobs (write the initial font and
  each patch to the URL path);
* `Fontisan.ift_apply(font_bytes, patch_bytes, format:, compatibility_id:,
  url:)` → `OP_IFT_APPLY`.

The native (magnus) tier has no IFT entry point in this crate; the engine API
above is the single source of truth for both tiers.

## Conformance fixtures

The Rust tests (`crates/fontisan/tests/ift_conformance.rs` and the module unit
tests) pin:

* the spec's sparse bit set examples (`{2, 33, 323}` at B=8/H=3 → `0E 21 11 01
  04 02 08`, empty set `00`, `{0..=17}` at B=4/H=3 → `0D 03 31`);
* every URL template expansion example (and all four expected failures) from
  §5.3.4;
* patch map parse/encode round trips across numeric deltas, string IDs,
  preload URLs, features, design space, child entries (conjunctive and
  disjunctive), ignored entries and bias;
* the *Check entry intersection* table from §4.3;
* a full encode → inspect → apply → compare round trip over corpus fonts,
  including a multi-segment graph and validation through the `strict` profile;
* C ABI round trips through `fontisan_call` (inspect, encode, apply).
