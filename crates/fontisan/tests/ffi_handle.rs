//! Opaque font handles: parity with the stateless ops, source-copy lifetime,
//! concurrent reads on one handle, open/argument errors and header validation.
mod common;

use common::corpus;
use fontisan::ffi::*;
use serde_json::Value;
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

fn request(op: u32, flags: u32, input: &[u8]) -> FontisanRequest {
    FontisanRequest {
        header: FontisanHeader::current::<FontisanRequest>(),
        op,
        flags,
        input: input.as_ptr(),
        input_len: input.len(),
    }
}

fn call(op: u32, flags: u32, input: &[u8]) -> Outcome {
    let req = request(op, flags, input);
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_call(&req, &mut out) };
    capture(status, out)
}

fn handle_call(handle: *const FontisanHandle, op: u32, flags: u32, input: &[u8]) -> Outcome {
    let req = request(op, flags, input);
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_handle_call(handle, &req, &mut out) };
    capture(status, out)
}

fn open_result(bytes: &[u8], face: u32, flags: u32) -> (Outcome, *mut FontisanHandle) {
    let opts = FontisanHandleOptions {
        header: FontisanHeader::current::<FontisanHandleOptions>(),
        source: if bytes.is_empty() {
            ptr::null()
        } else {
            bytes.as_ptr()
        },
        source_len: bytes.len(),
        face_index: face,
        flags,
    };
    let mut handle = ptr::null_mut();
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_handle_open(&opts, &mut handle, &mut out) };
    let outcome = capture(status, out);
    if outcome.status == 0 {
        assert!(!handle.is_null(), "successful open must return a handle");
    } else {
        assert!(handle.is_null(), "failed open must leave the handle null");
    }
    (outcome, handle)
}

fn open_ok(bytes: &[u8], face: u32, flags: u32) -> *mut FontisanHandle {
    let (outcome, handle) = open_result(bytes, face, flags);
    assert_eq!(outcome.status, 0, "open failed: {:?}", outcome);
    handle
}

fn close(handle: *mut FontisanHandle) {
    unsafe { fontisan_handle_close(handle) };
}

fn unpack_raw(payload: &[u8]) -> Vec<Vec<u8>> {
    assert!(payload.len() >= 4, "packed rows need a count");
    let n = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
    let mut at = 4;
    let mut rows = Vec::with_capacity(n);
    for _ in 0..n {
        assert!(at + 4 <= payload.len(), "truncated row length");
        let len = u32::from_be_bytes(payload[at..at + 4].try_into().unwrap()) as usize;
        at += 4;
        assert!(at + len <= payload.len(), "truncated row body");
        rows.push(payload[at..at + len].to_vec());
        at += len;
    }
    assert_eq!(at, payload.len(), "trailing bytes in packed rows");
    rows
}

fn name_prefix(name: &str) -> Vec<u8> {
    let mut v = (name.len() as u32).to_be_bytes().to_vec();
    v.extend_from_slice(name.as_bytes());
    v
}

fn profile_prefix(name: &str) -> Vec<u8> {
    name_prefix(name)
}

fn audit_input(name: &str, font: Option<&[u8]>) -> Vec<u8> {
    let mut v = name_prefix(name);
    if let Some(font) = font {
        v.extend_from_slice(font);
    }
    v
}

fn audit_profile_input(profile: &str, name: &str, font: Option<&[u8]>) -> Vec<u8> {
    let mut v = profile_prefix(profile);
    v.extend(audit_input(name, font));
    v
}

fn glyph_input(name: &str, cps: &[u32], font: Option<&[u8]>) -> Vec<u8> {
    let mut v = name_prefix(name);
    v.extend_from_slice(&(cps.len() as u32).to_be_bytes());
    for cp in cps {
        v.extend_from_slice(&cp.to_be_bytes());
    }
    if let Some(font) = font {
        v.extend_from_slice(font);
    }
    v
}

fn outline_input(index: u32, font: &[u8]) -> Vec<u8> {
    let mut v = index.to_be_bytes().to_vec();
    v.extend_from_slice(&[0u8; 12]);
    v.extend_from_slice(font);
    v
}

fn convert_prefix(target: u32, source_hint: u32, timestamp: i64) -> Vec<u8> {
    let mut v = target.to_be_bytes().to_vec();
    v.extend_from_slice(&source_hint.to_be_bytes());
    v.extend_from_slice(&timestamp.to_be_bytes());
    v
}

fn convert_input(target: u32, source_hint: u32, timestamp: i64, font: &[u8]) -> Vec<u8> {
    let mut v = convert_prefix(target, source_hint, timestamp);
    v.extend_from_slice(font);
    v
}

fn subset_prefix(profile: u32, gids: &[u32]) -> Vec<u8> {
    let mut v = profile.to_be_bytes().to_vec();
    v.extend_from_slice(&(gids.len() as u32).to_be_bytes());
    v.extend_from_slice(&[0u8; 8]);
    for gid in gids {
        v.extend_from_slice(&gid.to_be_bytes());
    }
    v
}

fn subset_input(profile: u32, gids: &[u32], font: &[u8]) -> Vec<u8> {
    let mut v = subset_prefix(profile, gids);
    v.extend_from_slice(font);
    v
}

fn instance_prefix(axes: &[([u8; 4], f64)]) -> Vec<u8> {
    let mut v = (axes.len() as u32).to_be_bytes().to_vec();
    for (tag, value) in axes {
        v.extend_from_slice(tag);
        let raw = (value * 65536.0) as i32;
        v.extend_from_slice(&raw.to_be_bytes());
    }
    v
}

fn instance_input(axes: &[([u8; 4], f64)], font: &[u8]) -> Vec<u8> {
    let mut v = instance_prefix(axes);
    v.extend_from_slice(font);
    v
}

fn assert_same(got: &Outcome, want: &Outcome, what: &str) {
    assert_eq!(
        got.status, want.status,
        "{what}: status {} != {} (got {:?}, want {:?})",
        got.status, want.status, got.error, want.error
    );
    assert_eq!(got.error, want.error, "{what}: error message");
    assert_eq!(got.kind, want.kind, "{what}: error kind");
    assert_eq!(got.payload, want.payload, "{what}: payload bytes");
}

fn corpus_font(corpus: &std::path::Path, name: &str) -> Option<Vec<u8>> {
    for dir in ["fonts", "derived"] {
        let path = corpus.join(dir).join(name);
        if path.is_file() {
            return std::fs::read(path).ok();
        }
    }
    None
}

fn parity_fonts() -> Vec<(String, Vec<u8>)> {
    let Some(corpus) = corpus() else {
        return Vec::new();
    };
    [
        "TestTTF.ttf",
        "TestOTF.otf",
        "TestTTC.ttc",
        "TestTTCv2.ttc",
        "TestDFONT.dfont",
        "SourceSans3-Regular.otf",
        "SourceSans3-Regular.otf.woff",
        "SourceSans3-Regular.otf.woff2",
        "TestWOFF.woff",
        "TestWOFF2.woff2",
        "ttc-4members-shared.ttc",
        "woff2-collection-4members.woff2",
    ]
    .into_iter()
    .filter_map(|name| corpus_font(&corpus, name).map(|bytes| (name.to_string(), bytes)))
    .collect()
}

#[test]
fn handle_ops_match_stateless_results_byte_for_byte() {
    let fonts = parity_fonts();
    if fonts.is_empty() {
        return;
    }
    let mut read_cases = 0;
    let mut op_cases = 0;
    for (name, bytes) in &fonts {
        // Determine the face count from the stateless read, then test each face
        // for read/outlines/audit (capped so a hostile collection stays bounded).
        let want_read = call(OP_READ, 0, bytes);
        assert_eq!(want_read.status, 0, "{name}: stateless read failed");
        let faces = unpack_raw(&want_read.payload).len().min(4);
        assert!(faces >= 1, "{name}: no faces");
        for face in 0..faces {
            let face = face as u32;
            for flags in [
                0,
                READ_FLAG_METADATA,
                READ_FLAG_LAZY,
                READ_FLAG_METADATA | READ_FLAG_LAZY,
            ] {
                let want = call(OP_READ, flags, bytes);
                let mut source = bytes.clone();
                let handle = open_ok(&source, face, flags);
                source.clear();
                source.shrink_to_fit(); // handle copied the bytes at open
                let got = handle_call(handle, OP_READ, 0, &[]);
                let got_with_flags = handle_call(handle, OP_READ, flags, &[]);
                close(handle);
                let want_rows = unpack_raw(&want.payload);
                assert_eq!(want.status, 0, "{name}[{face}] {flags:#x}");
                let got_rows = unpack_raw(&got.payload);
                assert_eq!(got.status, 0, "{name}[{face}] {flags:#x}: {:?}", got.error);
                assert_eq!(got_rows.len(), 1, "{name}[{face}] {flags:#x}");
                assert_eq!(
                    got_rows[0], want_rows[face as usize],
                    "{name}[{face}] {flags:#x} read row"
                );
                assert_same(
                    &got_with_flags,
                    &got,
                    &format!("{name}[{face}] {flags:#x} flags"),
                );
                read_cases += 1;
            }

            let handle = open_ok(bytes, face, 0);
            let want = call(OP_OUTLINE_HASHES, 0, &outline_input(face, bytes));
            let got = handle_call(handle, OP_OUTLINE_HASHES, 0, &[]);
            assert_same(&got, &want, &format!("{name}[{face}] outline_hashes"));
            if let Outcome {
                status: 0, payload, ..
            } = &got
            {
                let row: Value = serde_json::from_slice(payload).unwrap();
                assert!(row.get("kind").is_some() && row.get("hashes").is_some());
            }
            op_cases += 1;

            for (audit_flags, stateless_in, handle_in) in [
                (0, audit_input(name, Some(bytes)), audit_input(name, None)),
                (
                    AUDIT_FLAG_VALIDATE,
                    audit_input(name, Some(bytes)),
                    audit_input(name, None),
                ),
            ] {
                let want = call(OP_AUDIT, audit_flags, &stateless_in);
                let got = handle_call(handle, OP_AUDIT, audit_flags, &handle_in);
                let what = format!("{name}[{face}] audit {audit_flags:#x}");
                assert_eq!(got.status, want.status, "{what}: status");
                assert_eq!(got.error, want.error, "{what}: error");
                assert_eq!(got.kind, want.kind, "{what}: kind");
                if want.status == 0 {
                    let want_rows = unpack_raw(&want.payload);
                    let got_rows = unpack_raw(&got.payload);
                    assert_eq!(got_rows.len(), 1, "{what}");
                    assert_eq!(got_rows[0], want_rows[face as usize], "{what}");
                }
                op_cases += 1;
            }

            // A metadata/lazy handle still serves full/eager outline, glyph and
            // audit results exactly like the stateless ops.
            let meta_handle = open_ok(bytes, face, READ_FLAG_METADATA | READ_FLAG_LAZY);
            let want = call(OP_OUTLINE_HASHES, 0, &outline_input(face, bytes));
            assert_same(
                &handle_call(meta_handle, OP_OUTLINE_HASHES, 0, &[]),
                &want,
                &format!("{name}[{face}] metadata outline_hashes"),
            );
            close(meta_handle);
            close(handle);
        }

        // Glyph ids: stateless ops have no face index, so face 0 is the parity
        // case; a face-0 handle must match status, error and payload bytes.
        let handle = open_ok(bytes, 0, 0);
        let cps = [0x41u32, 0x20AC];
        let want = call(OP_GLYPH_IDS, 0, &glyph_input(name, &cps, Some(bytes)));
        let got = handle_call(handle, OP_GLYPH_IDS, 0, &glyph_input(name, &cps, None));
        assert_same(&got, &want, &format!("{name} glyph_ids"));
        op_cases += 1;

        // Named validation profile and Fontspector checks.
        for (flags, profile) in [(AUDIT_FLAG_PROFILE, "basic"), (AUDIT_FLAG_FONTSPECTOR, "")] {
            let input = |font| {
                if flags & AUDIT_FLAG_PROFILE != 0 {
                    audit_profile_input(profile, name, font)
                } else {
                    audit_input(name, font)
                }
            };
            let want = call(OP_AUDIT, flags, &input(Some(bytes)));
            let got = handle_call(handle, OP_AUDIT, flags, &input(None));
            let what = format!("{name} audit flags={flags:#x} profile={profile}");
            assert_eq!(got.status, want.status, "{what}: status");
            assert_eq!(got.error, want.error, "{what}: error");
            if want.status == 0 {
                let want_rows = unpack_raw(&want.payload);
                let got_rows = unpack_raw(&got.payload);
                assert_eq!(got_rows.len(), 1, "{what}");
                assert_eq!(got_rows[0], want_rows[0], "{what}");
            }
            op_cases += 1;
        }

        // Convert: the handle takes the 16-byte prefix; the payload is the
        // converted font (or the same styled error) as the stateless op.
        for target in [0u32, 2u32] {
            let want = call(OP_CONVERT, 0, &convert_input(target, 0, 0, bytes));
            let got = handle_call(handle, OP_CONVERT, 0, &convert_prefix(target, 0, 0));
            assert_same(&got, &want, &format!("{name} convert target {target}"));
            op_cases += 1;
        }

        // Subset with the glyph ids of 'A' when present, else a fixed list.
        let gids: Vec<u32> = match call(OP_GLYPH_IDS, 0, &glyph_input(name, &[0x41], Some(bytes))) {
            Outcome {
                status: 0, payload, ..
            } if payload.len() % 4 == 0 && !payload.is_empty() => payload
                .chunks_exact(4)
                .map(|c| u32::from_be_bytes(c.try_into().unwrap()))
                .collect(),
            _ => vec![1, 2],
        };
        for (profile_code, layout_flag) in [(1u32, 0u32), (1u32, SUBSET_FLAG_LEGACY)] {
            let want = call(
                OP_SUBSET,
                layout_flag,
                &subset_input(profile_code, &gids, bytes),
            );
            let got = handle_call(
                handle,
                OP_SUBSET,
                layout_flag,
                &subset_prefix(profile_code, &gids),
            );
            assert_same(
                &got,
                &want,
                &format!("{name} subset profile {profile_code} flags {layout_flag:#x}"),
            );
            op_cases += 1;
        }

        // Instance with no axes (defaults) is valid on every font and yields
        // the same answer (static instance or the same error) as stateless.
        let want = call(OP_INSTANCE, 0, &instance_input(&[], bytes));
        let got = handle_call(handle, OP_INSTANCE, 0, &instance_prefix(&[]));
        assert_same(&got, &want, &format!("{name} instance defaults"));
        op_cases += 1;

        close(handle);
    }
    eprintln!("handle parity: {read_cases} read cases, {op_cases} op cases");
    assert!(read_cases >= 8 && op_cases >= 16, "{read_cases}/{op_cases}");
}

fn subset_axes_prefix(profile: u32, gids: &[u32], axes: &[&[u8; 4]]) -> Vec<u8> {
    let mut v = profile.to_be_bytes().to_vec();
    v.extend_from_slice(&(gids.len() as u32).to_be_bytes());
    v.extend_from_slice(&(axes.len() as u32).to_be_bytes());
    v.extend_from_slice(&[0u8; 4]);
    for gid in gids {
        v.extend_from_slice(&gid.to_be_bytes());
    }
    for tag in axes {
        v.extend_from_slice(*tag);
    }
    v
}

#[test]
fn subset_axes_payload_matches_stateless_and_handle() {
    let Some(corpus) = corpus() else { return };
    let Some(bytes) = corpus_font(&corpus, "NotoSans[wdth,wght].ttf") else {
        return;
    };
    let gids = vec![0u32, 1, 2];
    let tags: Vec<&[u8; 4]> = vec![b"wght"];
    let mut input = subset_axes_prefix(1, &gids, &tags);
    input.extend_from_slice(&bytes);
    let want = call(OP_SUBSET, 0, &input);
    assert_eq!(
        want.status, 0,
        "stateless subset axes failed: {}",
        want.error
    );
    let expected =
        fontisan::subset::subset_with_axes(&bytes, &gids, "web", true, &["wght".into()]).unwrap();
    assert_eq!(want.payload, expected);

    let handle = open_ok(&bytes, 0, 0);
    let got = handle_call(handle, OP_SUBSET, 0, &subset_axes_prefix(1, &gids, &tags));
    close(handle);
    assert_same(&got, &want, "subset axes through handle");

    let bad_tags: Vec<&[u8; 4]> = vec![b"xxxx"];
    let mut bad = subset_axes_prefix(1, &gids, &bad_tags);
    bad.extend_from_slice(&bytes);
    let bad_out = call(OP_SUBSET, 0, &bad);
    assert_eq!(bad_out.status, FontisanStatus::ConvertFailed as i32);
    assert!(
        bad_out.error.contains("None of the requested axes"),
        "unexpected error: {}",
        bad_out.error
    );
}

#[test]
fn variable_font_instance_matches_stateless_through_the_handle() {
    let Some(corpus) = corpus() else { return };
    for name in [
        "NotoSans[wdth,wght].ttf",
        "MonaSansVF[wdth,wght,opsz,ital].ttf",
    ] {
        let Some(bytes) = corpus_font(&corpus, name) else {
            continue;
        };
        let axes: &[([u8; 4], f64)] = if name.starts_with("NotoSans") {
            &[(*b"wght", 600.0)]
        } else {
            &[(*b"wght", 700.0), (*b"opsz", 16.0)]
        };
        let want = call(OP_INSTANCE, 0, &instance_input(axes, &bytes));
        assert_eq!(
            want.status, 0,
            "{name}: stateless instance failed: {}",
            want.error
        );
        assert!(!want.payload.is_empty());
        let handle = open_ok(&bytes, 0, 0);
        let got = handle_call(handle, OP_INSTANCE, 0, &instance_prefix(axes));
        close(handle);
        assert_same(&got, &want, &format!("{name} instance"));
    }
}

#[derive(Clone, Copy)]
struct SendHandle(*const FontisanHandle);
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}

impl SendHandle {
    fn ptr(&self) -> *const FontisanHandle {
        self.0
    }
}

#[test]
fn one_handle_serves_concurrent_reads_deterministically() {
    let Some(corpus) = corpus() else { return };
    let Some(bytes) = corpus_font(&corpus, "NotoSans-Regular.ttf") else {
        return;
    };
    let handle = open_ok(&bytes, 0, 0);
    let name = "NotoSans-Regular.ttf";
    let audit = audit_input(name, None);
    let gids = glyph_input(name, &[0x41, 0x42], None);
    let baseline = vec![
        handle_call(handle, OP_READ, 0, &[]),
        handle_call(handle, OP_OUTLINE_HASHES, 0, &[]),
        handle_call(handle, OP_AUDIT, AUDIT_FLAG_VALIDATE, &audit),
        handle_call(handle, OP_GLYPH_IDS, 0, &gids),
    ];
    assert!(baseline.iter().all(|o| o.status == 0), "{baseline:?}");
    let shared = SendHandle(handle);
    let failures = std::sync::Mutex::new(Vec::new());
    let failures = &failures;
    let audit = &audit;
    let gids = &gids;
    let baseline = &baseline;
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(move || {
                for _ in 0..4 {
                    let handle = shared.ptr();
                    let rounds = [
                        (OP_READ, 0, Vec::new()),
                        (OP_OUTLINE_HASHES, 0, Vec::new()),
                        (OP_AUDIT, AUDIT_FLAG_VALIDATE, audit.clone()),
                        (OP_GLYPH_IDS, 0, gids.clone()),
                    ];
                    for (i, (op, flags, input)) in rounds.into_iter().enumerate() {
                        let got = handle_call(handle, op, flags, &input);
                        if got != baseline[i] {
                            failures.lock().unwrap().push(format!("op {op}: {got:?}"));
                        }
                    }
                }
            });
        }
    });
    assert!(failures.lock().unwrap().is_empty(), "{:?}", failures);
    close(handle);
}

#[test]
fn concurrent_open_use_and_close_are_independent() {
    let Some(corpus) = corpus() else { return };
    let Some(bytes) = corpus_font(&corpus, "TestTTC.ttc") else {
        return;
    };
    let baseline = {
        let handle = open_ok(&bytes, 1, 0);
        let out = handle_call(handle, OP_READ, 0, &[]);
        close(handle);
        out
    };
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                for _ in 0..3 {
                    let copy = bytes.clone();
                    let handle = open_ok(&copy, 1, 0);
                    let got = handle_call(handle, OP_READ, 0, &[]);
                    assert_eq!(got, baseline);
                    close(handle);
                }
            });
        }
    });
}

#[test]
fn handle_lifetime_and_argument_errors() {
    let Some(corpus) = corpus() else { return };
    let Some(bytes) = corpus_font(&corpus, "TestTTF.ttf") else {
        return;
    };

    // Null close is a no-op; null result free is a no-op.
    close(ptr::null_mut());
    unsafe { fontisan_result_free(ptr::null_mut()) };

    // A null handle is reported through the error-row model.
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_handle_call(ptr::null(), &request(OP_READ, 0, &[]), &mut out) };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::NullPointer as i32);
    assert!(got.error.contains("handle is null"), "{}", got.error);

    // Null out: no result block, status only.
    assert_eq!(
        unsafe { fontisan_handle_call(ptr::null(), &request(OP_READ, 0, &[]), ptr::null_mut(),) },
        FontisanStatus::NullPointer as i32
    );
    assert_eq!(
        unsafe { fontisan_handle_open(ptr::null(), ptr::null_mut(), ptr::null_mut()) },
        FontisanStatus::NullPointer as i32
    );

    // Open argument validation: null options, null out_handle, bad headers,
    // null source with non-zero length, unknown flags, out-of-range face.
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_handle_open(ptr::null(), ptr::null_mut(), &mut out) };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::NullPointer as i32);

    let opts = FontisanHandleOptions {
        header: FontisanHeader::current::<FontisanHandleOptions>(),
        source: bytes.as_ptr(),
        source_len: bytes.len(),
        face_index: 0,
        flags: 0,
    };
    let mut handle = ptr::null_mut();
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_handle_open(&opts, ptr::null_mut(), &mut out) };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::NullPointer as i32);

    for (mutate, want) in [
        (
            (|o: &mut FontisanHandleOptions| o.header.magic = 0) as fn(&mut FontisanHandleOptions),
            FontisanStatus::BadMagic as i32,
        ),
        (
            |o: &mut FontisanHandleOptions| o.header.abi_version = ABI_VERSION - 1,
            FontisanStatus::AbiMismatch as i32,
        ),
        (
            |o: &mut FontisanHandleOptions| o.header.struct_size -= 8,
            FontisanStatus::BadStructSize as i32,
        ),
    ] {
        let mut bad = opts;
        mutate(&mut bad);
        let status = unsafe { fontisan_handle_open(&bad, &mut handle, &mut out) };
        let got = capture(status, out);
        assert_eq!(got.status, want, "{got:?}");
        assert!(handle.is_null());
    }

    let with = |source: *const u8, len: usize, face: u32, flags: u32| {
        let mut o = opts;
        o.source = source;
        o.source_len = len;
        o.face_index = face;
        o.flags = flags;
        o
    };
    let mut out = ptr::null_mut();
    let status =
        unsafe { fontisan_handle_open(&with(ptr::null(), 4, 0, 0), &mut handle, &mut out) };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::InvalidArgument as i32);
    assert!(got.error.contains("source is null"), "{}", got.error);

    let status = unsafe {
        fontisan_handle_open(
            &with(bytes.as_ptr(), bytes.len(), 0, 99),
            &mut handle,
            &mut out,
        )
    };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::InvalidArgument as i32);
    assert!(got.error.contains("unknown handle flags"), "{}", got.error);

    let status = unsafe {
        fontisan_handle_open(
            &with(bytes.as_ptr(), bytes.len(), 1, 0),
            &mut handle,
            &mut out,
        )
    };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::InvalidArgument as i32);
    assert!(got.error.contains("out of range"), "{}", got.error);

    // Out of range on a collection keeps the Ruby load-error surface.
    if let Some(ttc) = corpus_font(&corpus, "TestTTC.ttc") {
        let status = unsafe {
            fontisan_handle_open(&with(ttc.as_ptr(), ttc.len(), 9, 0), &mut handle, &mut out)
        };
        let got = capture(status, out);
        assert_eq!(got.status, FontisanStatus::ReadFailed as i32, "{got:?}");
        assert!(got.error.contains("out of range"), "{}", got.error);
    }

    // Open with a null result block still returns the handle.
    let mut handle = ptr::null_mut();
    let status = unsafe { fontisan_handle_open(&opts, &mut handle, ptr::null_mut()) };
    assert_eq!(status, 0);
    assert!(!handle.is_null());
    close(handle);

    // A failed open with a null result block still returns the error status
    // and leaves the handle null.
    let mut handle = ptr::null_mut();
    let status = unsafe {
        fontisan_handle_open(
            &with(bytes.as_ptr(), bytes.len(), 1, 0),
            &mut handle,
            ptr::null_mut(),
        )
    };
    assert_eq!(status, FontisanStatus::InvalidArgument as i32);
    assert!(handle.is_null());

    // Handle-call argument validation.
    let handle = open_ok(&bytes, 0, 0);
    let status = handle_call(handle, OP_READ, READ_FLAG_METADATA, &[]);
    assert_eq!(status.status, FontisanStatus::InvalidArgument as i32);
    assert!(status.error.contains("do not match"), "{}", status.error);
    let status = handle_call(handle, OP_READ, 0, b"x");
    assert_eq!(status.status, FontisanStatus::InvalidArgument as i32);
    let status = handle_call(handle, OP_OUTLINE_HASHES, 0, b"x");
    assert_eq!(status.status, FontisanStatus::InvalidArgument as i32);
    let status = handle_call(handle, OP_GLYPH_IDS, 0, &{
        let mut v = glyph_input("x.ttf", &[65], None);
        v.push(0);
        v
    });
    assert_eq!(status.status, FontisanStatus::InvalidArgument as i32);
    assert!(status.error.contains("trailing"), "{}", status.error);
    let status = handle_call(handle, OP_AUDIT, 0, &{
        let mut v = audit_input("x.ttf", None);
        v.push(0);
        v
    });
    assert_eq!(status.status, FontisanStatus::InvalidArgument as i32);
    assert!(status.error.contains("trailing"), "{}", status.error);
    let mut extra_prefix = convert_prefix(0, 0, 0);
    extra_prefix.push(0);
    let status = handle_call(handle, OP_CONVERT, 0, &extra_prefix);
    assert_eq!(status.status, FontisanStatus::InvalidArgument as i32);
    let mut extra_subset = subset_prefix(1, &[1]);
    extra_subset.push(0);
    let status = handle_call(handle, OP_SUBSET, 0, &extra_subset);
    assert_eq!(status.status, FontisanStatus::InvalidArgument as i32);
    let mut extra_instance = instance_prefix(&[]);
    extra_instance.push(0);
    let status = handle_call(handle, OP_INSTANCE, 0, &extra_instance);
    assert_eq!(status.status, FontisanStatus::InvalidArgument as i32);
    for op in [OP_ECHO, OP_SCAN, OP_AUDIT_DIR, OP_WOFF2_ENCODE, OP_EXTRACT] {
        let status = handle_call(handle, op, 0, &[]);
        assert_eq!(status.status, FontisanStatus::UnknownOp as i32, "{op}");
    }

    // Request header validation is identical to fontisan_call.
    let mut bad_req = request(OP_READ, 0, &[]);
    bad_req.header.magic = 0;
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_handle_call(handle, &bad_req, &mut out) };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::BadMagic as i32);
    let mut bad_req = request(OP_READ, 0, &[]);
    bad_req.header.abi_version += 1;
    let status = unsafe { fontisan_handle_call(handle, &bad_req, &mut out) };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::AbiMismatch as i32);
    let mut bad_req = request(OP_READ, 0, &[]);
    bad_req.header.struct_size -= 8;
    let status = unsafe { fontisan_handle_call(handle, &bad_req, &mut out) };
    let got = capture(status, out);
    assert_eq!(got.status, FontisanStatus::BadStructSize as i32);
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { fontisan_handle_call(handle, ptr::null(), &mut out) },
        FontisanStatus::NullPointer as i32
    );
    let got = capture(FontisanStatus::NullPointer as i32, out);
    assert!(got.error.contains("request is null"), "{}", got.error);
    assert_eq!(
        unsafe { fontisan_handle_call(handle, &request(OP_READ, 0, &[]), ptr::null_mut()) },
        FontisanStatus::NullPointer as i32
    );

    close(handle);

    // Type 1 cannot be opened as a parsed sfnt handle; it fails through the
    // read error surface instead of succeeding with a broken handle.
    if let Some(pfb) = corpus_font(&corpus, "TestT1-Regular.pfb") {
        let (outcome, handle) = open_result(&pfb, 0, 0);
        assert_ne!(outcome.status, 0);
        assert!(handle.is_null());
        assert!(
            outcome.error.contains("Fontisan::InvalidFontError"),
            "{}",
            outcome.error
        );
    }
}

#[test]
fn handle_bad_inputs_match_stateless_error_surfaces() {
    let Some(corpus) = corpus() else { return };
    let Some(bytes) = corpus_font(&corpus, "TestTTF.ttf") else {
        return;
    };
    // Malformed copy: both open and stateless read fail with the same JSON.
    let mut broken = bytes.clone();
    broken.truncate(100);
    let want = call(OP_READ, 0, &broken);
    let (outcome, handle) = open_result(&broken, 0, 0);
    assert!(handle.is_null());
    assert_eq!(outcome.status, want.status);
    assert_eq!(outcome.error, want.error);
    assert_eq!(outcome.kind, want.kind);

    // A loaded handle whose source is malformed beyond the directory surfaces
    // the same conversion errors as the stateless ops.
    let handle = open_ok(&bytes, 0, 0);
    let got = handle_call(
        handle,
        OP_GLYPH_IDS,
        0,
        &glyph_input("x.ttf", &[0x10_FFFF], None),
    );
    let want = call(
        OP_GLYPH_IDS,
        0,
        &glyph_input("x.ttf", &[0x10_FFFF], Some(&bytes)),
    );
    assert_same(&got, &want, "no matching codepoint");
    let got = handle_call(handle, OP_GLYPH_IDS, 0, b"\0\0");
    let want = call(OP_GLYPH_IDS, 0, b"\0\0");
    assert_same(&got, &want, "short glyph_ids input");
    let got = handle_call(handle, OP_CONVERT, 0, &[0; 4]);
    let want = call(OP_CONVERT, 0, &[0; 4]);
    assert_same(&got, &want, "short convert prefix");
    let got = handle_call(
        handle,
        OP_AUDIT,
        AUDIT_FLAG_PROFILE,
        &audit_profile_input("nope", "x.ttf", None),
    );
    let want = call(
        OP_AUDIT,
        AUDIT_FLAG_PROFILE,
        &audit_profile_input("nope", "x.ttf", Some(&bytes)),
    );
    assert_same(&got, &want, "unknown audit profile");
    close(handle);
}
