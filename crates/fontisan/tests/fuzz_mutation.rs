//! Stable stand-in for the nightly cargo-fuzz job (`fuzz/`, card 1j-parsers).
//!
//! Runs the very same target bodies (`fuzz/bodies.rs`) over the committed seeds
//! (`fuzz/seeds/`) plus deterministic mutations: truncations, byte flips,
//! u16/u32 field smashes and chunk splices. A panic in any parser fails the
//! test and names the target, seed and mutation, with the input saved under
//! `$CARGO_TARGET_TMPDIR` for replay. Lengthen the run with
//! `FONTISAN_FUZZ_ROUNDS=<mutations per seed>` (default 250).
//!
//! `FONTISAN_FUZZ_WRITE_SEEDS=1 cargo test --test fuzz_mutation write_seeds -- --ignored`
//! regenerates the derived seeds (WOFF/WOFF2 wrappers, table-capped corpus fonts).
mod common;

#[path = "../../../fuzz/bodies.rs"]
mod bodies;

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

fn seeds_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds")
}

fn read_seeds() -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<_> = fs::read_dir(seeds_dir())
        .expect("fuzz/seeds missing")
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                fs::read(&p).unwrap(),
            )
        })
        .collect();
    v.sort();
    v
}

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// (label, bytes) mutations of `seed`, always the same for the same inputs.
fn mutations(name: &str, seed: &[u8], rounds: usize) -> Vec<(String, Vec<u8>)> {
    let mut rng = Rng(name.bytes().fold(0x9E37_79B9_7F4A_7C15, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3)
    }));
    let mut out = Vec::with_capacity(rounds + 80);
    let len = seed.len();
    // Truncations: every byte of the first 128, then ~64 points across the rest.
    for n in (0..len.min(128)).chain((0..64).map(|i| 128 + (len.saturating_sub(128)) * i / 64)) {
        out.push((format!("truncate-{n}"), seed[..n.min(len)].to_vec()));
    }
    if len == 0 {
        return out;
    }
    for i in 0..rounds {
        let mut m = seed.to_vec();
        let edits = 1 + rng.below(4);
        let mut label = String::new();
        for _ in 0..edits {
            // Bias towards headers and directories, where counts and offsets live.
            let pos = if rng.below(2) == 0 {
                rng.below(len.min(512))
            } else {
                rng.below(len)
            };
            match rng.below(5) {
                0 => {
                    m[pos] ^= 1 << rng.below(8);
                    label += &format!(" flip@{pos}");
                }
                1 => {
                    m[pos] = rng.next() as u8;
                    label += &format!(" set@{pos}");
                }
                2 => {
                    let v: [u8; 2] = [[0, 0], [0xFF, 0xFF], [0x7F, 0xFF], [0x80, 0]][rng.below(4)];
                    for (k, b) in v.iter().enumerate() {
                        if let Some(d) = m.get_mut(pos + k) {
                            *d = *b;
                        }
                    }
                    label += &format!(" u16@{pos}");
                }
                3 => {
                    let v: [u8; 4] = [
                        [0, 0, 0, 0],
                        [0xFF; 4],
                        [0x7F, 0xFF, 0xFF, 0xFF],
                        [0x80, 0, 0, 0],
                    ][rng.below(4)];
                    for (k, b) in v.iter().enumerate() {
                        if let Some(d) = m.get_mut(pos + k) {
                            *d = *b;
                        }
                    }
                    label += &format!(" u32@{pos}");
                }
                _ => {
                    let to = (pos + rng.below(64)).min(len);
                    let from = rng.below(len);
                    let chunk: Vec<u8> = seed[from..(from + (to - pos)).min(len)].to_vec();
                    m.splice(pos..pos + chunk.len().min(len - pos), chunk);
                    label += &format!(" splice@{pos}");
                }
            }
        }
        out.push((format!("mut-{i}{label}"), m));
    }
    out
}

/// Hang guard: the run that has been going longer than `HANG_SECS` is saved for
/// replay and the whole test process exits non-zero (a hang is a finding too).
const HANG_SECS: u64 = 20;
type Current = std::sync::Mutex<Option<(std::time::Instant, String, Vec<u8>)>>;
static CURRENT: Current = std::sync::Mutex::new(None);

fn start_watchdog() {
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if let Some((t, what, input)) = CURRENT.lock().unwrap().as_ref() {
                if t.elapsed().as_secs() >= HANG_SECS {
                    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("hang-input");
                    let _ = fs::write(&file, input);
                    eprintln!(
                        "HANG (> {HANG_SECS}s): {what}; input saved to {}",
                        file.display()
                    );
                    std::process::exit(101);
                }
            }
        }
    });
}

/// Big seeds cost proportionally more per run; scale their share down (min 100).
fn rounds_for(rounds: usize, len: usize) -> usize {
    (rounds * 8192 / len.max(1)).clamp(100.min(rounds), rounds)
}

fn run(target: &str, body: fn(&[u8]), seed: &str, label: &str, input: &[u8]) -> Option<String> {
    *CURRENT.lock().unwrap() = Some((
        std::time::Instant::now(),
        format!("{target} on {seed} [{label}]"),
        input.to_vec(),
    ));
    let r = catch_unwind(AssertUnwindSafe(|| body(input)));
    *CURRENT.lock().unwrap() = None;
    r.err().map(|p| {
        let msg = p
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let file = dir.join(format!("crash-{target}-{}", seed.replace('/', "_")));
        let _ = fs::write(&file, input);
        format!(
            "{target} on {seed} [{label}]: {msg} (input: {})",
            file.display()
        )
    })
}

#[test]
fn seeds_are_committed_and_cover_every_target() {
    let seeds = read_seeds();
    assert!(seeds.len() >= 15, "only {} seeds", seeds.len());
    for ext in [".ttf", ".ttc", ".woff", ".woff2"] {
        assert!(seeds.iter().any(|(n, _)| n.ends_with(ext)), "no {ext} seed");
    }
    // Every cargo-fuzz target has a body here, and vice versa.
    let mut on_disk: Vec<String> =
        fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/fuzz_targets"))
            .unwrap()
            .map(|e| {
                e.unwrap()
                    .path()
                    .file_stem()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
    on_disk.sort();
    let mut listed: Vec<String> = bodies::TARGETS.iter().map(|(n, _)| n.to_string()).collect();
    listed.sort();
    assert_eq!(on_disk, listed);
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rust_sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Words following `needle` at the start of each non-comment line's match.
fn idents_after(src: &str, needle: &str) -> Vec<String> {
    src.lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .filter_map(|l| l.split_once(needle).map(|(_, r)| r))
        .map(|r| {
            r.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect()
        })
        .collect()
}

/// 1j-abi: every `extern "C"` function and every `OP_*` constant is fuzzed by a
/// listed target, every listed target exists in all three places (TARGETS, the
/// cargo-fuzz bin list, the CI matrix), and the tables name nothing stale.
#[test]
fn every_extern_symbol_and_op_is_fuzzed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_sources(&root.join("../../crates"), &mut files);
    files.sort();
    files.dedup();
    let mut symbols = Vec::new();
    let mut ops = Vec::new();
    for f in &files {
        let src = fs::read_to_string(f).unwrap();
        symbols.extend(idents_after(&src, "extern \"C\" fn "));
        if f.ends_with("src/ffi/mod.rs") {
            ops.extend(
                idents_after(&src, "pub const ")
                    .into_iter()
                    .filter(|n| n.starts_with("OP_")),
            );
        }
    }
    symbols.sort();
    symbols.dedup();
    ops.sort();
    ops.dedup();
    let mut listed: Vec<&str> = bodies::EXTERN_SYMBOLS.iter().map(|(n, _)| *n).collect();
    listed.sort();
    assert_eq!(
        symbols, listed,
        "extern \"C\" symbols in the crate vs EXTERN_SYMBOLS"
    );
    assert!(symbols.len() >= 3, "symbol scan found {symbols:?}");
    let mut listed_ops: Vec<&str> = bodies::OPS.iter().map(|(n, _, _)| *n).collect();
    listed_ops.sort();
    assert_eq!(ops, listed_ops, "OP_* constants in ffi/mod.rs vs OPS");
    let mut values: Vec<u32> = bodies::OPS.iter().map(|(_, v, _)| *v).collect();
    values.sort();
    values.dedup();
    assert_eq!(values.len(), bodies::OPS.len(), "two ops share a value");

    let cargo = fs::read_to_string(root.join("../../fuzz/Cargo.toml")).unwrap();
    let ci = fs::read_to_string(root.join("../../.github/workflows/ci.yml")).unwrap();
    let matrix = ci
        .lines()
        .find(|l| l.trim_start().starts_with("target: ["))
        .expect("fuzz matrix line");
    let matrix: Vec<&str> = matrix
        .split(['[', ']', ','])
        .skip(1)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    let mut want: Vec<&str> = bodies::TARGETS.iter().map(|(n, _)| *n).collect();
    want.sort();
    let mut got = matrix.clone();
    got.sort();
    assert_eq!(got, want, "CI fuzz matrix vs TARGETS");
    for name in &want {
        assert!(
            cargo.contains(&format!("name = \"{name}\"")),
            "{name} missing from fuzz/Cargo.toml"
        );
    }
    let in_targets = |t: &str| bodies::TARGETS.iter().any(|(n, _)| *n == t);
    for (sym, targets) in bodies::EXTERN_SYMBOLS {
        assert!(!targets.is_empty(), "{sym} has no fuzz target");
        for t in *targets {
            assert!(in_targets(t), "{sym} names unknown target {t}");
        }
    }
    for (op, _, t) in bodies::OPS {
        assert!(in_targets(t), "{op} names unknown target {t}");
    }
}

#[test]
fn no_parser_panics_on_seeds_or_mutations() {
    let rounds: usize = std::env::var("FONTISAN_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(250);
    // Panics are reported below with context; keep the default hook's backtraces quiet.
    std::panic::set_hook(Box::new(|_| {}));
    start_watchdog();
    let mut failures = Vec::new();
    let mut runs = 0usize;
    for (name, seed) in read_seeds() {
        let started = std::time::Instant::now();
        let inputs = std::iter::once(("seed".to_string(), seed.clone())).chain(mutations(
            &name,
            &seed,
            rounds_for(rounds, seed.len()),
        ));
        for (label, input) in inputs {
            for (target, body) in bodies::TARGETS {
                runs += 1;
                if let Some(f) = run(target, *body, &name, &label, &input) {
                    failures.push(f);
                }
            }
        }
        eprintln!(
            "fuzz_mutation: {name} ({} bytes) {:.1?}",
            seed.len(),
            started.elapsed()
        );
    }
    let _ = std::panic::take_hook();
    let oks: Vec<usize> = bodies::OK_BY_OP
        .iter()
        .map(|c| c.load(std::sync::atomic::Ordering::Relaxed))
        .collect();
    eprintln!("fuzz_mutation: successful calls per op {oks:?}");
    for (name, value, target) in bodies::OPS {
        assert!(
            oks[*value as usize] > 0,
            "{target}: {name} never succeeded, its well-formed request is broken"
        );
    }
    eprintln!(
        "fuzz_mutation: {runs} target runs, {} failures",
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{} panics, first 10:\n{}",
        failures.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Rebuild an sfnt with every table capped at `cap` bytes (keeps structure
/// prefixes of big corpus fonts small enough to commit and to mutate).
fn cap_tables(sfnt: &[u8], cap: usize) -> Option<Vec<u8>> {
    let n = u16::from_be_bytes(sfnt.get(4..6)?.try_into().ok()?) as usize;
    let mut tables = Vec::new();
    for i in 0..n {
        let r = sfnt.get(12 + 16 * i..12 + 16 * i + 16)?;
        let off = u32::from_be_bytes(r[8..12].try_into().ok()?) as usize;
        let len = u32::from_be_bytes(r[12..16].try_into().ok()?) as usize;
        let data = sfnt.get(off..off.checked_add(len)?)?;
        tables.push((r[0..4].to_vec(), data[..data.len().min(cap)].to_vec()));
    }
    let mut out = sfnt[..12].to_vec();
    let mut off = 12 + 16 * n;
    let mut body = Vec::new();
    for (tag, d) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&((off + body.len()) as u32).to_be_bytes());
        out.extend_from_slice(&(d.len() as u32).to_be_bytes());
        body.extend_from_slice(d);
        body.resize(body.len() + (4 - d.len() % 4) % 4, 0);
    }
    let _ = &mut off;
    out.extend(body);
    Some(out)
}

fn be16(d: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes(d.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn be32_at(d: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// Reassembles an sfnt (header copied from `src`) from `(tag, data)` tables.
fn assemble(src: &[u8], tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let n = tables.len();
    let mut out = src[..4].to_vec();
    out.extend((n as u16).to_be_bytes());
    out.extend([0u8; 6]); // searchRange/entrySelector/rangeShift: the loader ignores them
    let mut body = Vec::new();
    for (tag, d) in tables {
        out.extend_from_slice(tag);
        out.extend(0u32.to_be_bytes());
        out.extend(((12 + 16 * n + body.len()) as u32).to_be_bytes());
        out.extend((d.len() as u32).to_be_bytes());
        body.extend_from_slice(d);
        body.resize(body.len() + (4 - d.len() % 4) % 4, 0);
    }
    out.extend(body);
    out
}

/// A glyf-flavoured variable font cut to its first `keep` glyphs: glyf, loca, hmtx,
/// gvar, maxp, hhea and post rewritten to match, fvar/avar/head/OS/2 kept, the
/// per-glyph-indexed (HVAR, MVAR) and bulky (cmap, name, STAT) tables dropped.
fn mini_vf(sfnt: &[u8], keep: usize) -> Option<Vec<u8>> {
    let n = be16(sfnt, 4)?;
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for i in 0..n {
        let r = sfnt.get(12 + 16 * i..28 + 16 * i)?;
        let (off, len) = (be32_at(r, 8)?, be32_at(r, 12)?);
        tables.push((r[0..4].try_into().ok()?, sfnt.get(off..off + len)?.to_vec()));
    }
    let get = |t: &[u8; 4]| tables.iter().find(|(g, _)| g == t).map(|(_, d)| d.clone());
    let (head, hhea, hmtx, loca, glyf, gvar) = (
        get(b"head")?,
        get(b"hhea")?,
        get(b"hmtx")?,
        get(b"loca")?,
        get(b"glyf")?,
        get(b"gvar")?,
    );
    let long_loca = be16(&head, 50)? == 1;
    let loc = |i: usize| -> Option<usize> {
        if long_loca {
            be32_at(&loca, 4 * i)
        } else {
            be16(&loca, 2 * i).map(|v| v * 2)
        }
    };
    let new_glyf = glyf.get(..loc(keep)?)?.to_vec();
    let new_loca: Vec<u8> = (0..=keep)
        .flat_map(|i| (loc(i).unwrap() as u32).to_be_bytes())
        .collect();
    let mut head = head;
    head[50..52].copy_from_slice(&1u16.to_be_bytes()); // loca is rewritten long
    let nh = be16(&hhea, 34)?;
    let metric = |i: usize| -> Option<(usize, usize)> {
        if i < nh {
            Some((be16(&hmtx, 4 * i)?, be16(&hmtx, 4 * i + 2)?))
        } else {
            Some((
                be16(&hmtx, 4 * (nh - 1))?,
                be16(&hmtx, 4 * nh + 2 * (i - nh))?,
            ))
        }
    };
    let mut new_hmtx = Vec::new();
    for i in 0..keep {
        let (adv, lsb) = metric(i)?;
        new_hmtx.extend((adv as u16).to_be_bytes());
        new_hmtx.extend((lsb as u16).to_be_bytes());
    }
    let mut hhea = hhea;
    hhea[34..36].copy_from_slice(&(keep as u16).to_be_bytes());
    let mut maxp = get(b"maxp")?;
    maxp[4..6].copy_from_slice(&(keep as u16).to_be_bytes());
    let mut post = get(b"post")?.get(..32)?.to_vec();
    post[..4].copy_from_slice(&0x0003_0000u32.to_be_bytes()); // format 3: no glyph names
    // gvar: long offsets for the first `keep` glyphs, shared tuples kept.
    let (axes, shared) = (be16(&gvar, 4)?, be16(&gvar, 6)?);
    let (shared_off, count, flags, data_off) = (
        be32_at(&gvar, 8)?,
        be16(&gvar, 12)?,
        be16(&gvar, 14)?,
        be32_at(&gvar, 16)?,
    );
    let goff = |i: usize| -> Option<usize> {
        if flags & 1 == 1 {
            be32_at(&gvar, 20 + 4 * i)
        } else {
            be16(&gvar, 20 + 2 * i).map(|v| v * 2)
        }
    };
    if keep > count {
        return None;
    }
    let tuples = gvar.get(shared_off..shared_off + shared * axes * 2)?;
    let first = goff(0)?;
    let mut g = gvar[..20].to_vec();
    let new_shared_off = 20 + 4 * (keep + 1);
    let new_data_off = new_shared_off + tuples.len();
    g[8..12].copy_from_slice(&(new_shared_off as u32).to_be_bytes());
    g[12..14].copy_from_slice(&(keep as u16).to_be_bytes());
    g[14..16].copy_from_slice(&1u16.to_be_bytes());
    g[16..20].copy_from_slice(&(new_data_off as u32).to_be_bytes());
    for i in 0..=keep {
        g.extend(((goff(i)? - first) as u32).to_be_bytes());
    }
    g.extend_from_slice(tuples);
    g.extend_from_slice(gvar.get(data_off + first..data_off + goff(keep)?)?);
    let keep_tags: [&[u8; 4]; 12] = [
        b"OS/2", b"avar", b"fvar", b"glyf", b"gvar", b"head", b"hhea", b"hmtx", b"loca", b"maxp",
        b"post", b"cvt ",
    ];
    let mut out: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for (tag, data) in &tables {
        let new = match tag {
            b"head" => head.clone(),
            b"hhea" => hhea.clone(),
            b"hmtx" => new_hmtx.clone(),
            b"loca" => new_loca.clone(),
            b"glyf" => new_glyf.clone(),
            b"gvar" => g.clone(),
            b"maxp" => maxp.clone(),
            b"post" => post.clone(),
            t if keep_tags.contains(&t) => data.clone(),
            _ => continue,
        };
        out.push((*tag, new));
    }
    Some(assemble(sfnt, &out))
}

#[test]
#[ignore = "maintenance: regenerates fuzz/seeds"]
fn write_seeds() {
    use fontisan::convert::{Target, convert};
    let dir = seeds_dir();
    fs::create_dir_all(&dir).unwrap();
    let corpus = common::corpus().expect("corpus needed to write seeds");
    let put = |name: &str, bytes: &[u8]| fs::write(dir.join(name), bytes).unwrap();
    for f in fs::read_dir(corpus.join("derived")).unwrap() {
        let p = f.unwrap().path();
        let bytes = fs::read(&p).unwrap();
        if bytes.is_empty() {
            continue;
        }
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        put(&name, &bytes);
        if name.ends_with(".ttf") && !name.starts_with("malformed") {
            for (t, ext) in [(Target::Woff, "woff"), (Target::Woff2, "woff2")] {
                if let Ok(w) = convert(&bytes, t, fontisan::convert::SourceType::Ttc, 0) {
                    put(&format!("{}.{ext}", name.trim_end_matches(".ttf")), &w);
                }
            }
        }
    }
    // Structure prefixes of the big corpus fonts: glyf, CFF, CFF2, fvar/gvar/HVAR/MVAR/STAT, GSUB/GPOS.
    for name in [
        "NotoSans[wdth,wght].ttf",
        "SourceSans3VF-Upright.otf",
        "SourceSans3-Regular.otf",
        "MonaSansVF[wdth,wght,opsz,ital].ttf",
        "TestDFONT.dfont",
    ] {
        let Ok(bytes) = fs::read(corpus.join("fonts").join(name)) else {
            continue;
        };
        if let Some(c) = cap_tables(&bytes, 6 * 1024) {
            let safe: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
                .collect();
            put(&format!("capped-{safe}"), &c);
        }
    }
    // A complete small variable font (fvar/avar/gvar intact) so OP_INSTANCE can succeed:
    // the engine's subset drops the variation tables, so cut a corpus VF down by hand.
    let vf = fs::read(corpus.join("fonts/SourceSans3VF-Upright.ttf")).expect("VF source font");
    let mut mini = mini_vf(&vf, 4).expect("cut the VF");
    // ffi_instance reads its request from the END of the input: 10 selector bytes then
    // the mode byte. All zero = zero axes, structured: the default instance, which succeeds.
    mini.extend([0u8; 11]);
    put("vf-mini-SourceSans3VF-Upright.ttf", &mini);
}

// ---------------------------------------------------------------------------
// Seeded property regressions (issue #52): the semantic checks reject a bad
// subset output, a lost glyph, and a leftover/dangling variation reference.
// ---------------------------------------------------------------------------

fn seed(name: &str) -> Vec<u8> {
    fs::read(seeds_dir().join(name)).unwrap_or_else(|e| panic!("seed {name}: {e}"))
}

fn sfnt_dir_entry(sfnt: &[u8], tag: &[u8; 4]) -> usize {
    let n = u16::from_be_bytes([sfnt[4], sfnt[5]]) as usize;
    (0..n)
        .map(|i| 12 + 16 * i)
        .find(|&p| &sfnt[p..p + 4] == tag)
        .unwrap_or_else(|| panic!("table {} missing", String::from_utf8_lossy(tag)))
}

fn sfnt_u32(sfnt: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(sfnt[at..at + 4].try_into().unwrap())
}

fn sfnt_tables(sfnt: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let n = u16::from_be_bytes([sfnt[4], sfnt[5]]) as usize;
    (0..n)
        .map(|i| {
            let e = &sfnt[12 + 16 * i..28 + 16 * i];
            let tag = [e[0], e[1], e[2], e[3]];
            let off = u32::from_be_bytes([e[8], e[9], e[10], e[11]]) as usize;
            let len = u32::from_be_bytes([e[12], e[13], e[14], e[15]]) as usize;
            (tag, sfnt[off..off + len].to_vec())
        })
        .collect()
}

fn word_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    for c in data.chunks(4) {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        sum = sum.wrapping_add(u32::from_be_bytes(w));
    }
    sum
}

/// Recompute every table checksum and the head checkSumAdjustment of `sfnt`
/// (whose table data `assemble` has already laid out sequentially).
fn fix_checksums(mut sfnt: Vec<u8>) -> Vec<u8> {
    let n = u16::from_be_bytes([sfnt[4], sfnt[5]]) as usize;
    let mut head_off = None;
    for i in 0..n {
        let p = 12 + 16 * i;
        let tag = [sfnt[p], sfnt[p + 1], sfnt[p + 2], sfnt[p + 3]];
        let off = sfnt_u32(&sfnt, p + 8) as usize;
        let len = sfnt_u32(&sfnt, p + 12) as usize;
        if &tag == b"head" {
            head_off = Some(off);
            if sfnt.len() >= off + 12 {
                sfnt[off + 8..off + 12].fill(0);
            }
        }
        let sum = word_checksum(&sfnt[off..off + len]);
        sfnt[p + 4..p + 8].copy_from_slice(&sum.to_be_bytes());
    }
    // The whole-file sum is taken with the adjustment zeroed; table padding
    // after the head adjustment is already zero from `assemble`.
    if let Some(h) = head_off {
        sfnt[h + 8..h + 12].fill(0);
        let adj = 0xB1B0_AFBAu32.wrapping_sub(word_checksum(&sfnt));
        sfnt[h + 8..h + 12].copy_from_slice(&adj.to_be_bytes());
    }
    sfnt
}

#[test]
fn subset_properties_accept_valid_output() {
    let font = seed("names-mac-roman-only.ttf");
    let gids = fontisan::subset::glyph_ids_for(&font, &[0x20], "seed.ttf").expect("space in cmap");
    let mut request = gids.clone();
    request.push(0);
    for profile in ["web", "pdf", "minimal"] {
        let out = fontisan::subset::subset(&font, &request, profile)
            .unwrap_or_else(|e| panic!("subset {profile}: {e}"));
        bodies::check_subset_output(&font, &request, profile, &out)
            .unwrap_or_else(|e| panic!("valid {profile} subset rejected: {e}"));
    }
}

#[test]
fn subset_property_rejects_lost_glyph_and_bad_output() {
    let font = seed("names-mac-roman-only.ttf");
    let gids = fontisan::subset::glyph_ids_for(&font, &[0x20], "seed.ttf").expect("space in cmap");
    let out = fontisan::subset::subset(&font, &gids, "web").expect("subset keeps space");
    bodies::check_subset_output(&font, &gids, "web", &out).expect("kept glyph passes");

    // Lost glyph: an output that only carries .notdef cannot satisfy the request.
    let lost = fontisan::subset::subset(&font, &[0], "web").expect("subset .notdef only");
    let err = bodies::check_subset_output(&font, &gids, "web", &lost)
        .expect_err("lost glyph must fail the property");
    assert!(err.contains("glyph"), "unexpected error: {err}");

    // Bad subset output: a table directory entry past EOF.
    let mut bad = out.clone();
    let p = sfnt_dir_entry(&bad, b"glyf");
    bad[p + 8..p + 12].copy_from_slice(&u32::MAX.to_be_bytes());
    let err = bodies::check_subset_output(&font, &gids, "web", &bad)
        .expect_err("out-of-bounds table must fail the property");
    assert!(
        err.contains("exceeds file") || err.contains("overlaps"),
        "unexpected error: {err}"
    );

    // Bad subset output: maxp disagrees with the rest of the font (checksums
    // recomputed so the glyph-count check is what fails).
    let mut bad = out.clone();
    let maxp = sfnt_dir_entry(&bad, b"maxp");
    let off = sfnt_u32(&bad, maxp + 8) as usize;
    bad[off + 4..off + 6].copy_from_slice(&0u16.to_be_bytes());
    let bad = fix_checksums(bad);
    let err = bodies::check_subset_output(&font, &gids, "web", &bad)
        .expect_err("inconsistent numGlyphs must fail the property");
    assert!(
        err.contains("numGlyphs") || err.contains("maxp"),
        "unexpected error: {err}"
    );
}

#[test]
fn subset_property_rejects_cff2_unsupported_paths() {
    // The web profile includes CFF2, which the subsetter must reject.
    let cff2 = seed("capped-SourceSans3VFUpright.otf");
    // The web profile must reject a CFF2 outline font (it has no glyf/CFF
    // outlines the subsetter supports), never return a font with CFF2 in it.
    let err = fontisan::subset::subset(&cff2, &[0], "web").expect_err("CFF2 is unsupported");
    assert!(
        err.class == fontisan::subset::UNSUPPORTED_CLASS
            || err.message.contains("glyf")
            || err.message.contains("CFF"),
        "{err}"
    );

    // A CFF2 input passed to the property with an apparently successful output
    // must be flagged, not silently accepted.
    let small = seed("names-mac-roman-only.ttf");
    let gids = fontisan::subset::glyph_ids_for(&small, &[0x20], "seed.ttf").expect("space in cmap");
    let out = fontisan::subset::subset(&small, &gids, "web").expect("subset");
    let err = bodies::check_subset_output(&cff2, &gids, "web", &out)
        .expect_err("CFF2 input must not be accepted as a successful subset");
    assert!(err.contains("CFF2"), "unexpected error: {err}");

    // An output that retains a CFF2 table must be flagged too.
    let mut tables = sfnt_tables(&out);
    tables.push((*b"CFF2", vec![0u8; 8]));
    let with_cff2 = fix_checksums(assemble(&out, &tables));
    let err = bodies::check_subset_output(&small, &gids, "web", &with_cff2)
        .expect_err("output retaining CFF2 must fail the property");
    assert!(err.contains("CFF2"), "unexpected error: {err}");
}

#[test]
fn instance_property_rejects_variable_table_and_dangling_variation_reference() {
    let raw = seed("vf-mini-SourceSans3VF-Upright.ttf");
    // ffi_instance reads the font from the body minus the trailing mode byte.
    let font = &raw[..raw.len() - 1];
    let out = fontisan::instance::instance(font, &[]).expect("default instance of vf-mini");
    bodies::check_instance_output(font, &out).expect("valid instance output passes");
    let tables = sfnt_tables(&out);

    // Leftover variable table.
    let mut with_fvar = tables.clone();
    with_fvar.push((*b"fvar", vec![0u8; 16]));
    let bad = fix_checksums(assemble(&out, &with_fvar));
    let err = bodies::check_instance_output(font, &bad).expect_err("leftover fvar must fail");
    assert!(err.contains("fvar"), "unexpected error: {err}");

    // Dangling GDEF v1.3 ItemVariationStore offset.
    let mut gdef = vec![0u8; 18];
    gdef[0..2].copy_from_slice(&1u16.to_be_bytes());
    gdef[2..4].copy_from_slice(&3u16.to_be_bytes());
    gdef[14..18].copy_from_slice(&0xFFFFu32.to_be_bytes());
    let mut with_gdef = tables.clone();
    with_gdef.push((*b"GDEF", gdef));
    let bad = fix_checksums(assemble(&out, &with_gdef));
    let err = bodies::check_instance_output(font, &bad).expect_err("dangling GDEF store must fail");
    assert!(
        err.contains("dangling") || err.contains("ItemVariationStore"),
        "unexpected error: {err}"
    );

    // Dangling GSUB 1.1 FeatureVariations reference.
    let mut gsub = vec![0u8; 14];
    gsub[0..2].copy_from_slice(&1u16.to_be_bytes());
    gsub[2..4].copy_from_slice(&1u16.to_be_bytes());
    gsub[10..14].copy_from_slice(&0xFFFFu32.to_be_bytes());
    let mut with_gsub = tables;
    with_gsub.push((*b"GSUB", gsub));
    let bad = fix_checksums(assemble(&out, &with_gsub));
    let err = bodies::check_instance_output(font, &bad)
        .expect_err("dangling FeatureVariations must fail");
    assert!(
        err.contains("dangling") || err.contains("FeatureVariations"),
        "unexpected error: {err}"
    );
}

#[test]
fn woff_roundtrip_properties_accept_valid_outputs_and_reject_mismatch() {
    // WOFF1: re-encode/decode preserves every table byte-for-byte.
    let woff1 = seed("names-mac-roman-only.woff");
    let sfnt = fontisan::woff::decode_woff(&woff1).expect("decode woff1");
    let re = fontisan::convert::convert(
        &sfnt,
        fontisan::convert::Target::Woff,
        fontisan::convert::SourceType::Ttc,
        0,
    )
    .expect("re-encode woff1");
    bodies::check_woff1_roundtrip(&sfnt, &re).expect("valid woff1 roundtrip");
    let other = fontisan::woff::decode_woff(&seed("names-mac-and-windows-mixed.woff"))
        .expect("decode other woff1");
    let err =
        bodies::check_woff1_roundtrip(&other, &re).expect_err("mismatched woff1 tables must fail");
    assert!(err.contains("tables differ"), "unexpected error: {err}");

    // WOFF2: a valid encode/decode round trip passes; a changed source table or
    // a wrong timestamp fails.
    const TS: i64 = 1_735_689_600;
    let woff2 = seed("names-mac-roman-only.woff2");
    let sfnt2 = fontisan::woff::decode_woff2(&woff2).expect("decode woff2");
    let re2 = fontisan::convert::woff2::encode_woff2_with_quality(&sfnt2, Some(TS), 4)
        .expect("re-encode woff2");
    bodies::check_woff2_roundtrip(&sfnt2, &re2, Some(TS)).expect("valid woff2 roundtrip");
    let mut bad_src = sfnt2.clone();
    let p = sfnt_dir_entry(&bad_src, b"maxp");
    let off = sfnt_u32(&bad_src, p + 8) as usize;
    bad_src[off + 5] ^= 0x01;
    let err = bodies::check_woff2_roundtrip(&bad_src, &re2, Some(TS))
        .expect_err("changed source table must fail");
    assert!(
        err.contains("changed") || err.contains("differs") || err.contains("loca"),
        "unexpected error: {err}"
    );
    let err = bodies::check_woff2_roundtrip(&sfnt2, &re2, Some(TS + 1))
        .expect_err("wrong timestamp must fail");
    assert!(err.contains("modified"), "unexpected error: {err}");

    // WOFF2 collection: re-encode/decode preserves each member's tables.
    let coll = seed("woff2-collection-4members.woff2");
    let ttc = fontisan::woff::decode_woff2_collection(&coll).expect("decode woff2 collection");
    let re_coll = fontisan::convert::convert(
        &ttc,
        fontisan::convert::Target::Woff2,
        fontisan::convert::SourceType::Ttc,
        TS,
    )
    .expect("re-encode collection");
    bodies::check_woff2_collection_roundtrip(&ttc, &re_coll).expect("valid collection roundtrip");
}

#[test]
fn instance_property_accepts_zero_glyph_crash_input() {
    // The exact cargo-fuzz crash artifact (mutated vf-mini with maxp.numGlyphs 0).
    let raw = seed("malformed-vf-zero-glyphs.ttf");
    bodies::ffi_instance(&raw);
    let font = &raw[..raw.len() - 1]; // ffi_instance reads the font from the body
    let out =
        fontisan::instance::instance(font, &[]).expect("the instancer accepts the degenerate font");
    bodies::check_instance_output(font, &out).expect("zero-glyph output is self-consistent");
    let dir = sfnt_dir_entry(&out, b"maxp");
    let off = sfnt_u32(&out, dir + 8) as usize;
    assert_eq!(u16::from_be_bytes([out[off + 4], out[off + 5]]), 0);
}

#[test]
fn instance_property_accepts_inherited_gdef_variation_store_crash_input() {
    // The exact cargo-fuzz crash artifact: mutated vf-mini whose GDEF v1.3
    // ItemVariationStore is malformed and copied through unchanged because the
    // Rust instancer does not resolve GDEF variation stores yet.
    let raw = seed("malformed-gdef-dangling-itemvar.ttf");
    bodies::ffi_instance(&raw);
    let font = &raw[..raw.len() - 1]; // ffi_instance reads the font from the body
    let out = fontisan::instance::instance(font, &[]).expect("the instancer accepts the font");
    bodies::check_instance_output(font, &out)
        .expect("inherited GDEF ItemVariationStore must not fail the property");

    // A mutated GDEF variation store that differs from the source is still
    // checked and rejected.
    let mut tables = sfnt_tables(&out);
    let mut mutated = false;
    for (tag, data) in tables.iter_mut() {
        if tag == b"GDEF" && data.len() >= 18 {
            data[14..18].copy_from_slice(&0xFFFFu32.to_be_bytes());
            mutated = true;
        }
    }
    assert!(mutated, "instanced output kept GDEF");
    let bad = fix_checksums(assemble(&out, &tables));
    let err = bodies::check_instance_output(font, &bad)
        .expect_err("a modified GDEF variation store must fail");
    assert!(
        err.contains("dangling") || err.contains("ItemVariationStore"),
        "unexpected error: {err}"
    );
}

#[test]
fn woff2_property_accepts_cff_with_invalid_head_loc_format() {
    // CFF fonts ignore head.indexToLocFormat, so the encoder copies the field;
    // the round-trip property must not reject a junk source value (> 1).
    let mut head = vec![0u8; 54];
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[50..52].copy_from_slice(&750u16.to_be_bytes());
    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&1u16.to_be_bytes());
    let tables = vec![
        (*b"CFF ", vec![1u8, 0, 4, 4]),
        (*b"head", head),
        (*b"hhea", vec![0u8; 36]),
        (*b"maxp", maxp),
    ];
    let w2 = fontisan::convert::woff2::encode_woff2_tables(tables, Some(0)).expect("encode");
    let source = fontisan::woff::decode_woff2(&w2).expect("decode");
    bodies::check_woff2_roundtrip(&source, &w2, Some(0))
        .expect("CFF round trip passes with a junk head.indexToLocFormat");
}

#[test]
fn collection_encoder_rejects_member_without_required_tables() {
    // The woff2_collection fuzz crash decoded to a collection whose glyf members
    // had lost maxp; re-encoding must reject it instead of emitting a collection
    // the decoder refuses.
    let seed_woff2 = seed("woff2-collection-4members.woff2");
    let ttc = fontisan::woff::decode_woff2_collection(&seed_woff2).expect("decode collection");
    let first_off = sfnt_u32(&ttc, 12) as usize;
    let n = u16::from_be_bytes([ttc[first_off + 4], ttc[first_off + 5]]) as usize;

    let mut broken = ttc.clone();
    let mut renamed = false;
    for i in 0..n {
        let p = first_off + 12 + 16 * i;
        if &broken[p..p + 4] == b"maxp" {
            broken[p..p + 4].copy_from_slice(b"Glat");
            renamed = true;
            break;
        }
    }
    assert!(renamed, "maxp tag present in member 0");
    let err = fontisan::convert::convert(
        &broken,
        fontisan::convert::Target::Woff2,
        fontisan::convert::SourceType::Ttc,
        1_735_689_600,
    )
    .expect_err("a member without maxp must reject");
    assert!(err.to_string().contains("missing required table"), "{err}");

    let mut broken = ttc;
    let mut renamed = false;
    for i in 0..n {
        let p = first_off + 12 + 16 * i;
        if &broken[p..p + 4] == b"loca" {
            broken[p..p + 4].copy_from_slice(b"locx");
            renamed = true;
            break;
        }
    }
    assert!(renamed, "loca tag present in member 0");
    let err = fontisan::convert::convert(
        &broken,
        fontisan::convert::Target::Woff2,
        fontisan::convert::SourceType::Ttc,
        1_735_689_600,
    )
    .expect_err("unpaired glyf/loca must reject");
    assert!(err.to_string().contains("both glyf and loca"), "{err}");
}
