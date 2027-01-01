//! C ABI coverage for the additive ABI 3 ops: `OP_FACE_FACTS` (17),
//! `OP_INSTANCE_PSNAME` (18), `OP_SCAN_META` (19) and `OP_SHAPE_TEXT` (20),
//! stateless and through font handles.
mod common;

use common::*;
use fontisan::ffi::*;
use serde_json::Value;
use std::ptr;

fn request(op: u32, flags: u32, input: &[u8]) -> FontisanRequest {
    FontisanRequest {
        header: FontisanHeader::current::<FontisanRequest>(),
        op,
        flags,
        input: input.as_ptr(),
        input_len: input.len(),
    }
}

fn call_raw(req: &FontisanRequest) -> (i32, Vec<u8>) {
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_call(req, &mut out) };
    let r = unsafe { out.as_ref() }.expect("result block is always allocated");
    let payload = if r.payload.is_null() || r.payload_len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(r.payload, r.payload_len) }.to_vec()
    };
    unsafe { fontisan_result_free(out) };
    (status, payload)
}

fn call(op: u32, input: &[u8]) -> (i32, Vec<u8>) {
    call_raw(&request(op, 0, input))
}

fn parse_packed_rows(payload: &[u8]) -> Vec<Value> {
    let mut at = 0usize;
    let u32_at = |at: &mut usize| -> u32 {
        let v = u32::from_be_bytes([
            payload[*at],
            payload[*at + 1],
            payload[*at + 2],
            payload[*at + 3],
        ]);
        *at += 4;
        v
    };
    let count = u32_at(&mut at) as usize;
    let mut rows = Vec::with_capacity(count);
    for _ in 0..count {
        let len = u32_at(&mut at) as usize;
        let text = std::str::from_utf8(&payload[at..at + len]).unwrap();
        rows.push(serde_json::from_str::<Value>(text).unwrap());
        at += len;
    }
    assert_eq!(at, payload.len(), "packed rows cover the payload");
    rows
}

fn facts_input(index: u32, bytes: &[u8]) -> Vec<u8> {
    let mut input = vec![0u8; 16];
    input[..4].copy_from_slice(&index.to_be_bytes());
    input.extend_from_slice(bytes);
    input
}

fn shape_input(
    font: &[u8],
    flags: u32,
    features: &[([u8; 4], u32, u32, u32)],
    language: &str,
    map_mode: u32,
    text: &str,
) -> Vec<u8> {
    let mut input = Vec::new();
    input.extend_from_slice(&(font.len() as u32).to_be_bytes());
    input.extend_from_slice(&0u32.to_be_bytes());
    input.extend_from_slice(font);
    input.extend_from_slice(&flags.to_be_bytes());
    input.extend_from_slice(&(features.len() as u32).to_be_bytes());
    input.extend_from_slice(&(language.len() as u32).to_be_bytes());
    input.extend_from_slice(&map_mode.to_be_bytes());
    for (tag, start, end, enabled) in features {
        input.extend_from_slice(tag);
        input.extend_from_slice(&start.to_be_bytes());
        input.extend_from_slice(&end.to_be_bytes());
        input.extend_from_slice(&enabled.to_be_bytes());
    }
    input.extend_from_slice(language.as_bytes());
    input.extend_from_slice(text.as_bytes());
    input
}

fn psname_input(index: u32, coords: &[([u8; 4], i32)], font: &[u8]) -> Vec<u8> {
    let mut input = Vec::new();
    input.extend_from_slice(&index.to_be_bytes());
    input.extend_from_slice(&(coords.len() as u32).to_be_bytes());
    for (tag, raw) in coords {
        input.extend_from_slice(tag);
        input.extend_from_slice(&raw.to_be_bytes());
    }
    input.extend_from_slice(font);
    input
}

#[test]
fn face_facts_op_reports_names_kind_metrics_boxes_and_features() {
    let Some(corpus) = corpus() else { return };
    let bytes = std::fs::read(font_path(&corpus, "SourceSans3-Regular.ttf")).unwrap();
    let (status, payload) = call(OP_FACE_FACTS, &facts_input(0, &bytes));
    assert_eq!(status, 0);
    let doc: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(doc["names"]["family"], "Source Sans 3");
    assert_eq!(doc["names"]["style"], "Regular");
    assert_eq!(doc["names"]["postscript_name"], "SourceSans3-Regular");
    assert_eq!(doc["names"]["legacy_family_split"], false);
    assert_eq!(doc["kind"]["format"], "truetype");
    assert_eq!(doc["kind"]["class"], "sans_serif");
    assert_eq!(doc["kind"]["panose"][0], 2);
    assert_eq!(doc["group"]["group"], "western");
    assert_eq!(doc["group"]["native"], Value::Null);
    assert_eq!(doc["line_metrics"]["units_per_em"], 1000.0);
    assert_eq!(doc["line_metrics"]["cap_height"], 660.0);
    assert_eq!(doc["vertical"]["em_box"][0], 830.0);
    assert_eq!(doc["vertical"]["em_box"][1], -170.0);
    assert_eq!(doc["vertical"]["em_box_source"], "ideographic");
    assert_eq!(doc["vertical"]["icf_box"][0], 780.0);
    assert_eq!(doc["vertical"]["icf_box"][1], -120.0);
    assert_eq!(doc["features"]["stylistic_sets"]["1"], "Serifed I (▲ i)");
    assert!(
        doc["features"]["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "liga")
    );
    assert_eq!(doc["variable"], false);
    assert_eq!(doc["axes"].as_array().unwrap().len(), 0);

    // A variable face reports axes and named-instance count.
    let vf = std::fs::read(font_path(&corpus, "NotoSans[wdth,wght].ttf")).unwrap();
    let (status, payload) = call(OP_FACE_FACTS, &facts_input(0, &vf));
    assert_eq!(status, 0);
    let doc: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(doc["variable"], true);
    assert_eq!(doc["axes"].as_array().unwrap().len(), 2);
    assert_eq!(doc["axes"][0]["tag"], "wght");
    assert_eq!(doc["named_instance_count"], 9);
    assert_eq!(doc["kind"]["format"], "variable");

    // Short input is rejected without loading anything.
    let (status, _) = call(OP_FACE_FACTS, &[0u8; 8]);
    assert_eq!(status, FontisanStatus::InvalidArgument as i32);
}

#[test]
fn instance_psname_op_uses_tn_5902() {
    let Some(corpus) = corpus() else { return };
    let vf = std::fs::read(font_path(&corpus, "NotoSans[wdth,wght].ttf")).unwrap();
    let (status, payload) = call(
        OP_INSTANCE_PSNAME,
        &psname_input(0, &[(*b"wght", 700 << 16)], &vf),
    );
    assert_eq!(status, 0);
    assert_eq!(String::from_utf8(payload).unwrap(), "NotoSans-Bold");
    let (status, payload) = call(
        OP_INSTANCE_PSNAME,
        &psname_input(
            0,
            &[(*b"wght", (550.0f32 as f64 * 65536.0).round() as i32)],
            &vf,
        ),
    );
    assert_eq!(status, 0);
    assert_eq!(String::from_utf8(payload).unwrap(), "NotoSans_550wght");
    // Default point: the named Regular instance.
    let (status, payload) = call(OP_INSTANCE_PSNAME, &psname_input(0, &[], &vf));
    assert_eq!(status, 0);
    assert_eq!(String::from_utf8(payload).unwrap(), "NotoSans-Regular");
    // Static font: empty payload (None).
    let static_font = std::fs::read(font_path(&corpus, "SourceSans3-Regular.ttf")).unwrap();
    let (status, payload) = call(OP_INSTANCE_PSNAME, &psname_input(0, &[], &static_font));
    assert_eq!(status, 0);
    assert!(payload.is_empty());
    // A count larger than the input is rejected.
    let (status, _) = call(OP_INSTANCE_PSNAME, &[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]);
    assert_eq!(status, FontisanStatus::InvalidArgument as i32);
}

#[test]
fn scan_meta_op_returns_light_face_rows() {
    let Some(corpus) = corpus() else { return };
    let path = font_path(&corpus, "SourceSans3-Regular.ttf");
    let (status, payload) = call(OP_SCAN_META, path.to_string_lossy().as_bytes());
    assert_eq!(status, 0);
    let rows = parse_packed_rows(&payload);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["family"], "Source Sans 3");
    assert_eq!(rows[0]["style"], "Regular");
    assert_eq!(rows[0]["postscript_name"], "SourceSans3-Regular");
    assert_eq!(rows[0]["group"], "western");
    assert_eq!(rows[0]["format"], "truetype");
    assert_eq!(rows[0]["class"], "sans_serif");
    assert_eq!(rows[0]["variable"], false);
    assert_eq!(rows[0]["index"], 0);

    // A collection returns one row per face with its index.
    let ttc = font_path(&corpus, "TestTTC.ttc");
    let (status, payload) = call(OP_SCAN_META, ttc.to_string_lossy().as_bytes());
    assert_eq!(status, 0);
    let rows = parse_packed_rows(&payload);
    assert!(!rows.is_empty());
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["index"].as_u64().unwrap() as usize, i);
    }

    // Unreadable path and non-UTF-8 input are argument errors.
    let (status, _) = call(OP_SCAN_META, b"/no/such/font.ttf");
    assert_eq!(status, FontisanStatus::InvalidArgument as i32);
    let (status, _) = call(OP_SCAN_META, &[0xFF, 0xFE]);
    assert_eq!(status, FontisanStatus::InvalidArgument as i32);
}

#[test]
fn shape_text_op_shapes_horizontal_and_vertical_runs() {
    let Some(corpus) = corpus() else { return };
    let sans = std::fs::read(font_path(&corpus, "SourceSans3-Regular.ttf")).unwrap();
    let input = shape_input(&sans, 0, &[], "", 0, "AV fi office");
    let (status, payload) = call(OP_SHAPE_TEXT, &input);
    assert_eq!(status, 0);
    let doc: Value = serde_json::from_slice(&payload).unwrap();
    let glyphs = doc["glyphs"].as_array().unwrap();
    assert!(!glyphs.is_empty());
    assert_eq!(glyphs[0]["cluster"], 0);
    assert_eq!(glyphs[0]["gid"].as_u64().unwrap(), 2);
    assert_eq!(glyphs[0]["rtl"], false);

    // -liga turns ligatures off: "ffi" becomes three glyphs.
    let input = shape_input(&sans, 0, &[(*b"liga", 0, u32::MAX, 0)], "", 0, "ffi");
    let (status, payload) = call(OP_SHAPE_TEXT, &input);
    assert_eq!(status, 0);
    let doc: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(doc["glyphs"].as_array().unwrap().len(), 3);

    // Vertical Noto Sans JP: vert forms, negative y_advance from vmtx.
    let jp = std::fs::read(font_path(&corpus, "NotoSansJP-Regular.otf")).unwrap();
    let input = shape_input(&jp, 1, &[], "ja", 0, "一、");
    let (status, payload) = call(OP_SHAPE_TEXT, &input);
    assert_eq!(status, 0);
    let doc: Value = serde_json::from_slice(&payload).unwrap();
    let glyphs = doc["glyphs"].as_array().unwrap();
    assert_eq!(glyphs.len(), 2);
    assert_eq!(glyphs[0]["gid"], 2388);
    assert_eq!(glyphs[1]["gid"], 15257);
    assert_eq!(glyphs[0]["y_advance"], -1000);
    assert_eq!(glyphs[0]["x_advance"], 0);
    assert_eq!(glyphs[1]["cluster"], 3);

    // Uppercase map keeps clusters; malformed headers are rejected.
    let input = shape_input(&sans, 0, &[], "", 1, "ab");
    let (status, payload) = call(OP_SHAPE_TEXT, &input);
    assert_eq!(status, 0);
    let doc: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(doc["glyphs"][0]["gid"].as_u64().unwrap(), 2);
    let (status, _) = call(OP_SHAPE_TEXT, &[0, 0, 0, 100, 0, 0, 0, 0]);
    assert_eq!(status, FontisanStatus::InvalidArgument as i32);
    let mut bad = shape_input(&sans, 0, &[], "", 0, "a");
    let map_at = 8 + sans.len() + 12;
    bad[map_at..map_at + 4].copy_from_slice(&9u32.to_be_bytes());
    let (status, _) = call(OP_SHAPE_TEXT, &bad);
    assert_eq!(status, FontisanStatus::InvalidArgument as i32);
}

#[test]
fn handle_ops_match_stateless_payloads() {
    let Some(corpus) = corpus() else { return };
    let bytes = std::fs::read(font_path(&corpus, "NotoSans[wdth,wght].ttf")).unwrap();
    let mut handle: *mut FontisanHandle = ptr::null_mut();
    let mut out: *mut FontisanResult = ptr::null_mut();
    let options = FontisanHandleOptions {
        header: FontisanHeader::current::<FontisanHandleOptions>(),
        source: bytes.as_ptr(),
        source_len: bytes.len(),
        face_index: 0,
        flags: 0,
    };
    let status = unsafe { fontisan_handle_open(&options, &mut handle, &mut out) };
    assert_eq!(status, 0);
    assert!(!handle.is_null());
    unsafe { fontisan_result_free(out) };

    let handle_call = |op: u32, input: &[u8]| -> (i32, Vec<u8>) {
        let req = request(op, 0, input);
        let mut out: *mut FontisanResult = ptr::null_mut();
        let status = unsafe { fontisan_handle_call(handle, &req, &mut out) };
        let r = unsafe { out.as_ref() }.expect("result block is always allocated");
        let payload = if r.payload.is_null() || r.payload_len == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(r.payload, r.payload_len) }.to_vec()
        };
        unsafe { fontisan_result_free(out) };
        (status, payload)
    };

    // Face facts: handle takes no input; payload equals the stateless op.
    let (status, payload) = handle_call(OP_FACE_FACTS, &[]);
    assert_eq!(status, 0);
    let (_, stateless) = call(OP_FACE_FACTS, &facts_input(0, &bytes));
    assert_eq!(payload, stateless);
    let (status, _) = handle_call(OP_FACE_FACTS, &[1, 2, 3]);
    assert_eq!(status, FontisanStatus::InvalidArgument as i32);

    // Instance PostScript name: coordinate list only.
    let mut coords = Vec::new();
    coords.extend_from_slice(&1u32.to_be_bytes());
    coords.extend_from_slice(b"wght");
    coords.extend_from_slice(&(700i32 << 16).to_be_bytes());
    let (status, payload) = handle_call(OP_INSTANCE_PSNAME, &coords);
    assert_eq!(status, 0);
    assert_eq!(String::from_utf8(payload).unwrap(), "NotoSans-Bold");

    // Shape text: shape parameters only (no font length / face index / font).
    let mut shape = Vec::new();
    shape.extend_from_slice(&0u32.to_be_bytes()); // flags
    shape.extend_from_slice(&0u32.to_be_bytes()); // feature count
    shape.extend_from_slice(&0u32.to_be_bytes()); // language length
    shape.extend_from_slice(&0u32.to_be_bytes()); // map mode
    shape.extend_from_slice(b"AV fi");
    let (status, payload) = handle_call(OP_SHAPE_TEXT, &shape);
    assert_eq!(status, 0);
    let (_, stateless) = call(OP_SHAPE_TEXT, &shape_input(&bytes, 0, &[], "", 0, "AV fi"));
    assert_eq!(payload, stateless);

    unsafe { fontisan_handle_close(handle) };
}
