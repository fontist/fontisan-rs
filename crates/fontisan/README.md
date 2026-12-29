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

Minimum supported Rust version: 1.85. License: BSD-3-Clause.
