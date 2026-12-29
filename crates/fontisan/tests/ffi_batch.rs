//! Bounded parallel batch API (`fontisan_batch`): byte-for-byte parity with
//! the sequential stateless scan/audit_dir ops for every worker count,
//! deterministic ordering, bounded workers and the existing error-row model.
mod common;

use common::corpus;
use fontisan::ffi::*;
use std::path::{Path, PathBuf};
use std::ptr;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Outcome {
    status: i32,
    payload: Vec<u8>,
    error: String,
    kind: i32,
}

fn capture(status: i32, out: *mut FontisanResult) -> Outcome {
    assert!(!out.is_null(), "a non-null out must receive a result block");
    let r = unsafe { &*out };
    assert_eq!(
        r.status, status,
        "returned status and result.status disagree"
    );
    let payload = if r.payload_len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(r.payload, r.payload_len) }.to_vec()
    };
    let error = if r.error.message_len == 0 {
        String::new()
    } else {
        String::from_utf8(
            unsafe { std::slice::from_raw_parts(r.error.message, r.error.message_len) }.to_vec(),
        )
        .unwrap()
    };
    let kind = r.error_kind;
    let status = r.status;
    unsafe { fontisan_result_free(out) };
    Outcome {
        status,
        payload,
        error,
        kind,
    }
}

fn call(op: u32, flags: u32, input: &[u8]) -> Outcome {
    let req = FontisanRequest {
        header: FontisanHeader::current::<FontisanRequest>(),
        op,
        flags,
        input: input.as_ptr(),
        input_len: input.len(),
    };
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_call(&req, &mut out) };
    capture(status, out)
}

fn batch(op: u32, flags: u32, workers: u32, input: &[u8]) -> Outcome {
    let opts = FontisanBatchOptions {
        header: FontisanHeader::current::<FontisanBatchOptions>(),
        op,
        flags,
        workers,
        reserved: 0,
        input: if input.is_empty() {
            ptr::null()
        } else {
            input.as_ptr()
        },
        input_len: input.len(),
    };
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_batch(&opts, &mut out) };
    capture(status, out)
}

fn profile_prefix(name: &str) -> Vec<u8> {
    let mut v = (name.len() as u32).to_be_bytes().to_vec();
    v.extend_from_slice(name.as_bytes());
    v
}

fn rows(payload: &[u8]) -> Vec<serde_json::Value> {
    let n = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
    let mut at = 4;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let len = u32::from_be_bytes(payload[at..at + 4].try_into().unwrap()) as usize;
        out.push(serde_json::from_slice(&payload[at + 4..at + 4 + len]).unwrap());
        at += 4 + len;
    }
    assert_eq!(at, payload.len());
    out
}

fn corpus_font(corpus: &Path, name: &str) -> Option<PathBuf> {
    for dir in ["fonts", "derived"] {
        let path = corpus.join(dir).join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn mixed_dir(corpus: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("fontisan-batch-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let mut copied = 0;
    for (name, sub) in [
        ("TestTTF.ttf", ""),
        ("TestOTF.otf", "sub/"),
        ("TestTTC.ttc", ""),
        ("TestDFONT.dfont", ""),
        ("TestT1-Regular.pfb", "sub/"),
        ("SourceSans3-Regular.otf.woff2", ""),
    ] {
        if let Some(src) = corpus_font(corpus, name) {
            std::fs::copy(src, dir.join(sub).join(name)).unwrap();
            copied += 1;
        }
    }
    for name in [
        "malformed-truncated-half.ttf",
        "malformed-bad-table-offset.ttf",
        "malformed-woff-zero-table-dir.woff",
        "malformed-woff2-zero-table-dir.woff2",
        "ttc-4members-shared.ttc",
        "woff2-collection-4members.woff2",
    ] {
        if let Some(src) = corpus_font(corpus, name) {
            std::fs::copy(src, dir.join(name)).unwrap();
            copied += 1;
        }
    }
    // A truncated real font is a row, never an abort.
    if let Some(src) = corpus_font(corpus, "TestTTF.ttf") {
        let mut bad = std::fs::read(src).unwrap();
        bad.truncate(100);
        std::fs::write(dir.join("broken.ttf"), bad).unwrap();
        copied += 1;
    }
    std::fs::write(dir.join("README.txt"), b"not a font").unwrap();
    assert!(copied >= 4, "mixed dir needs the corpus");
    dir
}

#[test]
fn batch_scan_and_audit_dir_match_stateless_and_are_deterministic() {
    let Some(corpus) = corpus() else { return };
    let dir = mixed_dir(&corpus);
    let path = dir.to_str().unwrap().as_bytes().to_vec();

    let stateless_scan = call(OP_SCAN, 0, &path);
    assert_eq!(stateless_scan.status, 0, "{:?}", stateless_scan.error);
    let scan_rows = rows(&stateless_scan.payload);
    assert!(scan_rows.len() >= 5, "{}", scan_rows.len());
    let paths: Vec<&str> = scan_rows
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted, "sequential scan is path-sorted");

    for workers in [0u32, 1, 2, 3, 8, MAX_BATCH_WORKERS, 10_000] {
        let got = batch(OP_SCAN, 0, workers, &path);
        assert_eq!(got.status, 0, "workers={workers}: {}", got.error);
        assert_eq!(got.payload, stateless_scan.payload, "workers={workers}");
    }
    // Repeated parallel runs are byte-identical (deterministic ordering).
    let a = batch(OP_SCAN, 0, 8, &path);
    let b = batch(OP_SCAN, 0, 8, &path);
    assert_eq!(a, b);

    for (flags, profile) in [
        (0u32, ""),
        (AUDIT_FLAG_VALIDATE, ""),
        (AUDIT_FLAG_FONTSPECTOR, ""),
        (AUDIT_FLAG_PROFILE, "basic"),
    ] {
        let mut input = Vec::new();
        if flags & AUDIT_FLAG_PROFILE != 0 {
            input.extend(profile_prefix(profile));
        }
        input.extend_from_slice(&path);
        let want = call(OP_AUDIT_DIR, flags, &input);
        assert_eq!(
            want.status, 0,
            "stateless audit_dir flags={flags:#x}: {}",
            want.error
        );
        assert!(rows(&want.payload).len() >= 4);
        for workers in [0u32, 1, 2, 4, 8, MAX_BATCH_WORKERS, 10_000] {
            let got = batch(OP_AUDIT_DIR, flags, workers, &input);
            assert_eq!(
                got.status, 0,
                "audit_dir flags={flags:#x} workers={workers}: {}",
                got.error
            );
            assert_eq!(
                got.payload, want.payload,
                "audit_dir flags={flags:#x} workers={workers}"
            );
        }
        let a = batch(OP_AUDIT_DIR, flags, 8, &input);
        let b = batch(OP_AUDIT_DIR, flags, 8, &input);
        assert_eq!(a, b);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn batch_matches_stateless_for_single_files_missing_paths_and_empty_dirs() {
    let Some(corpus) = corpus() else { return };
    let Some(font) = corpus_font(&corpus, "TestTTF.ttf") else {
        return;
    };
    let file = font.to_str().unwrap().as_bytes().to_vec();
    for op in [OP_SCAN, OP_AUDIT_DIR] {
        let want = call(op, 0, &file);
        assert_eq!(want.status, 0);
        let got = batch(op, 0, 4, &file);
        assert_eq!(got, want, "op {op} single file");
    }

    let missing = b"/nonexistent/fontisan/batch/none.ttf";
    for op in [OP_SCAN, OP_AUDIT_DIR] {
        let want = call(op, 0, missing);
        let got = batch(op, 0, 4, missing);
        assert_eq!(got, want, "op {op} missing path");
        assert_eq!(got.status, 0, "missing path is a row, not an abort");
        if op == OP_SCAN {
            assert_eq!(rows(&got.payload)[0]["status"], "ok");
        } else {
            assert_eq!(rows(&got.payload)[0]["status"], "error");
        }
    }

    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let empty =
        std::env::temp_dir().join(format!("fontisan-batch-empty-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let path = empty.to_str().unwrap().as_bytes().to_vec();
    for op in [OP_SCAN, OP_AUDIT_DIR] {
        let want = call(op, 0, &path);
        let got = batch(op, 0, 8, &path);
        assert_eq!(got, want, "op {op} empty dir");
        assert_eq!(got.status, 0);
        assert_eq!(rows(&got.payload).len(), 0);
    }
    std::fs::remove_dir_all(&empty).unwrap();
}

#[test]
fn batch_contains_hostile_directories_with_bounded_workers() {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("fontisan-batch-hostile-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Many tiny fonts/malformed files: deterministic row order and a bounded
    // worker pool even when a caller asks for a million workers.
    for i in 0..80 {
        let name = format!("f{i:03}.ttf");
        let bytes: &[u8] = if i % 3 == 0 {
            // 12-byte empty sfnt directory
            &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        } else if i % 3 == 1 {
            b"not a font at all"
        } else {
            b"ttcf\0\x01\0\0\xff\xff\xff\xffgarbage"
        };
        std::fs::write(dir.join(&name), bytes).unwrap();
    }
    // A hostile collection header claiming a huge face count.
    std::fs::write(
        dir.join("huge.ttc"),
        b"ttcf\0\x01\0\0\x7f\xff\xff\xff\0\0\0\x1c",
    )
    .unwrap();
    let path = dir.to_str().unwrap().as_bytes().to_vec();
    let want = call(OP_SCAN, 0, &path);
    assert_eq!(want.status, 0);
    assert_eq!(rows(&want.payload).len(), 81);
    for workers in [1u32, 2, 8, MAX_BATCH_WORKERS, 1_000_000] {
        let got = batch(OP_SCAN, 0, workers, &path);
        assert_eq!(got.status, 0, "workers={workers}: {}", got.error);
        assert_eq!(got.payload, want.payload, "workers={workers}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn batch_errors_use_the_existing_error_row_model() {
    // out NULL: status only.
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { fontisan_batch(ptr::null(), ptr::null_mut()) },
        FontisanStatus::NullPointer as i32
    );
    let options = FontisanBatchOptions {
        header: FontisanHeader::current::<FontisanBatchOptions>(),
        op: OP_SCAN,
        flags: 0,
        workers: 2,
        reserved: 0,
        input: b"/tmp".as_ptr(),
        input_len: 4,
    };
    let status = unsafe { fontisan_batch(ptr::null(), &mut out) };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::NullPointer as i32);
    assert!(got.error.contains("batch options is null"), "{}", got.error);

    let opts = options;
    for (mutate, want) in [
        (
            (|o: &mut FontisanBatchOptions| o.header.magic = 0) as fn(&mut FontisanBatchOptions),
            FontisanStatus::BadMagic as i32,
        ),
        (
            |o: &mut FontisanBatchOptions| o.header.abi_version += 1,
            FontisanStatus::AbiMismatch as i32,
        ),
        (
            |o: &mut FontisanBatchOptions| o.header.struct_size -= 8,
            FontisanStatus::BadStructSize as i32,
        ),
    ] {
        let mut bad = opts;
        mutate(&mut bad);
        let mut out = ptr::null_mut();
        let status = unsafe { fontisan_batch(&bad, &mut out) };
        let got = capture(status, out);
        assert_eq!(got.status, want, "{got:?}");
    }

    // Unknown / non-batch ops.
    for op in [OP_ECHO, OP_READ, OP_AUDIT] {
        let mut bad = opts;
        bad.op = op;
        let mut out = ptr::null_mut();
        let status = unsafe { fontisan_batch(&bad, &mut out) };
        let got = capture(status, out);
        assert_eq!(got.status, FontisanStatus::UnknownOp as i32, "op {op}");
        assert!(got.error.contains("batch operation"), "{}", got.error);
    }

    // Null input with non-zero length.
    let bad = FontisanBatchOptions {
        input: ptr::null(),
        input_len: 3,
        ..opts
    };
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_batch(&bad, &mut out) };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::InvalidArgument as i32);
    assert!(got.error.contains("input is null"), "{}", got.error);

    // Path and profile errors match the stateless ops.
    for (op, flags, input) in [
        (OP_SCAN, 0u32, vec![0xffu8, 0xfe]),
        (OP_AUDIT_DIR, 0, vec![0xffu8, 0xfe]),
        (OP_AUDIT_DIR, AUDIT_FLAG_PROFILE, vec![0, 0]),
        (OP_AUDIT_DIR, AUDIT_FLAG_PROFILE, vec![0, 0, 0, 2, b'x']),
    ] {
        let want = call(op, flags, &input);
        let got = batch(op, flags, 4, &input);
        assert_eq!(
            got.status,
            FontisanStatus::InvalidArgument as i32,
            "{input:?}"
        );
        assert_eq!(got.status, want.status, "{input:?}");
        assert_eq!(got.error, want.error, "{input:?}");
        assert_eq!(got.kind, want.kind, "{input:?}");
    }
}
