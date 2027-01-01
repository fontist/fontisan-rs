# Shaping benchmarks

Text-shaping throughput of `fontisan` (`Font::shape_text`), the workload of
`crates/fontisan/benches/shape.rs` (criterion 0.5.1):

```
cargo bench -p fontisan --bench shape --locked
```

The corpus benches read `SourceSans3-Regular.ttf` and `NotoSansJP-Regular.otf`
from the fetched corpus (`cargo xtask corpus-fetch`, or `FONTISAN_CORPUS_DIR`)
and skip with a message when it is absent.

## Workloads

| Bench | Text | Font |
|---|---|---|
| `shape/text_45_chars` | 45-byte sentence (`The quick brown fox jumps over the lazy dogs.`) | Source Sans 3 Regular |
| `shape/text_4_5kb` | the sentence repeated 100× (4,500 bytes) | Source Sans 3 Regular |
| `shape/text_45kb` | the sentence repeated 1000× (45,000 bytes) | Source Sans 3 Regular |
| `shape_cjk/text_cjk_45kb` | 160× a Japanese sentence, shaped vertically (`vert`/`vmtx`) | Noto Sans JP Regular |

## Numbers

Measured on macOS 14.1.1 (Apple Silicon) with Rust 1.94.0. The audit-run host
was heavily loaded (load average 39–135 from concurrent builds), so wall-clock
criterion numbers are noisy; the CPU-time column is `/usr/bin/time -l` user CPU
per `shape_text` call over the iterations criterion reports (process startup
subtracted), which is stable across load changes.

| Bench | Audit baseline (0.1.8) | Criterion wall (after) | CPU / call (after) | HarfBuzz 14.2.1 CPU / call |
|---|---|---|---|---|
| 45 chars | 771–862 µs | 50–98 µs | ~50–57 µs | ~9 µs (`hb-shape -n 10000`) |
| 4.5 KB | 52–90 ms | 2.0–3.0 ms | ~2.2–2.4 ms | ~0.88 ms (`hb-shape -n 2000`) |
| 45 KB | — | 20–42 ms | ~21–25 ms | ~8.6 ms (`hb-shape -n 100`) |
| CJK 45 KB vertical | — | ~2.1 ms | — | — |

The audit baseline is the DesignCraft competitive audit's measurement on the
same host class (45-char 771–862 µs vs 35–85 µs reference; 4.5 KB 52–90 ms vs
0.95–1.87 ms reference). The criterion wall ranges span repeated runs on a
heavily loaded host (load average 39–135); the CPU/call column is
`/usr/bin/time -l` user CPU divided by the iteration count criterion reports
(process startup subtracted), and HarfBuzz was measured with
`hb-shape -n N --shapers=ot --font-funcs=ot` on the same text file and font.
After the changes the long-run CPU cost is ~2.5–3× HarfBuzz on the same font
and machine and the 45-character call ~5.5–6×; the remaining difference is
per-call setup (table parsing, layout resolution) and the text layer's
bidi/script splitting, which HarfBuzz avoids for a single script run.

## What changed

* `BestCmap` / `HmtxAdvance`: the text shaper no longer builds a
  `HashMap<u32, u16>` from the whole decoded cmap or parses the full `hmtx`
  table on every call; a borrowed best-Unicode cmap lookup and a direct-mapped
  char→glyph cache answer per-character lookups, and the glyph engine reads
  advances from the raw `hmtx` bytes.
* Lookup resolution runs once per lookup pass: extension lookups (GSUB 7 /
  GPOS 9) are unwrapped and the subtable offset array is built once instead of
  re-read from every glyph; `resolve_layout` no longer allocates a `Vec` per
  enabled feature or a candidate list per script.
* GPOS pair (class matrix) and contextual `ClassDef` parsing is cached per
  shape call (`class_defs`), not re-parsed per glyph.
* Coverage lookups go through a direct-mapped cache (`(coverage pointer, glyph)`
  → index); contextual format 3 matching uses stack arrays and a fixed
  `ContextPositions` buffer instead of three `Vec` allocations per matched
  glyph and a `Vec` per input position; multi-subtable lookups build a union
  first-coverage gate for runs >= 128 glyphs so glyphs no lookup subtable
  accepts skip the subtable scan; lookups with no skip flags skip the
  per-glyph `LookupProps` check.
* `safe_tatweel_before` is computed only for Arabic runs instead of calling
  `joined_at` per glyph of every script.

Profiling was done with `sample` on the criterion benchmark binary
(`--bench --profile-time N`).
