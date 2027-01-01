//! C ABI tests for the IFT ops (FONTISAN_OP_IFT_INSPECT/ENCODE/APPLY).
use fontisan::ffi::*;
use serde_json::Value;

/// Small committed TrueType seed (cmap maps 0x00, 0x0d, 0x20, 0x2e, 0x2026).
const SEED: &[u8] = include_bytes!("../../../fuzz/seeds/names-mac-and-windows-mixed.ttf");

enum Outcome {
    Ok(Vec<u8>),
    Err(i32, String),
}

fn call(op: u32, input: &[u8]) -> Outcome {
    let req = FontisanRequest {
        header: FontisanHeader::current::<FontisanRequest>(),
        op,
        flags: 0,
        input: input.as_ptr(),
        input_len: input.len(),
    };
    let mut out = std::ptr::null_mut();
    let status = unsafe { fontisan_call(&req, &mut out) };
    let r = unsafe { &*out };
    let outcome = if status == 0 {
        Outcome::Ok(unsafe { std::slice::from_raw_parts(r.payload, r.payload_len) }.to_vec())
    } else {
        let m = unsafe { std::slice::from_raw_parts(r.error.message, r.error.message_len) };
        Outcome::Err(status, String::from_utf8(m.to_vec()).unwrap())
    };
    unsafe { fontisan_result_free(out) };
    outcome
}

fn encode_input(base: &[u32], segments: &[&[u32]], font: &[u8]) -> Vec<u8> {
    let mut input = vec![5u8, 0, 0, 0, 0, 0, 0, 0];
    input.extend_from_slice(&(base.len() as u32).to_be_bytes());
    for cp in base {
        input.extend_from_slice(&cp.to_be_bytes());
    }
    input.extend_from_slice(&(segments.len() as u32).to_be_bytes());
    for seg in segments {
        input.extend_from_slice(&(seg.len() as u32).to_be_bytes());
        for cp in *seg {
            input.extend_from_slice(&cp.to_be_bytes());
        }
    }
    input.extend_from_slice(font);
    input
}

fn unpack_encoding(payload: &[u8]) -> (Value, Vec<Vec<u8>>) {
    let mlen = u32::from_be_bytes(payload[0..4].try_into().unwrap()) as usize;
    let manifest: Value = serde_json::from_slice(&payload[4..4 + mlen]).unwrap();
    let mut at = 4 + mlen;
    let count = u32::from_be_bytes(payload[at..at + 4].try_into().unwrap()) as usize;
    at += 4;
    let mut blobs = Vec::new();
    for _ in 0..count {
        let len = u32::from_be_bytes(payload[at..at + 4].try_into().unwrap()) as usize;
        at += 4;
        blobs.push(payload[at..at + len].to_vec());
        at += len;
    }
    assert_eq!(at, payload.len(), "payload has trailing bytes");
    (manifest, blobs)
}

fn hex16(s: &str) -> [u8; 16] {
    let bytes = s.as_bytes();
    assert_eq!(bytes.len(), 32);
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
    }
    out
}

fn apply_input(
    format: u32,
    compatibility_id: [u8; 16],
    url: &str,
    patch: &[u8],
    font: &[u8],
) -> Vec<u8> {
    let mut input = Vec::new();
    input.extend_from_slice(&format.to_be_bytes());
    input.extend_from_slice(&compatibility_id);
    input.extend_from_slice(&(url.len() as u32).to_be_bytes());
    input.extend_from_slice(url.as_bytes());
    input.extend_from_slice(&(patch.len() as u32).to_be_bytes());
    input.extend_from_slice(patch);
    input.extend_from_slice(font);
    input
}

#[test]
fn ift_inspect_encode_apply_roundtrip_through_the_abi() {
    let input = encode_input(&[0x20], &[&[0x2e], &[0x2026]], SEED);
    let payload = match call(OP_IFT_ENCODE, &input) {
        Outcome::Ok(p) => p,
        Outcome::Err(s, m) => panic!("IFT encode failed: status {s}: {m}"),
    };
    let (manifest, blobs) = unpack_encoding(&payload);
    assert_eq!(manifest["patch_count"], 4);
    assert_eq!(blobs.len(), 5);
    assert_eq!(
        manifest["initial_font_size"].as_u64().unwrap() as usize,
        blobs[0].len()
    );
    assert_eq!(
        manifest["initial_codepoint_ranges"],
        serde_json::json!([[0x20, 0x20]])
    );
    assert_eq!(manifest["patches"].as_array().unwrap().len(), 4);

    // Inspect the initial font through the ABI.
    let inspect = match call(OP_IFT_INSPECT, &blobs[0]) {
        Outcome::Ok(p) => p,
        Outcome::Err(s, m) => panic!("IFT inspect failed: status {s}: {m}"),
    };
    let json: Value = serde_json::from_slice(&inspect).unwrap();
    assert_eq!(json["incremental"], true);
    assert_eq!(json["valid"], true);
    let entries = json["tables"][0]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let url = entries[0]["urls"][0].as_str().unwrap().to_string();
    assert!(url.starts_with("ift/") && url.ends_with(".ift_tk"));

    // Find the manifest patch for the first listed URL and apply it.
    let patches = manifest["patches"].as_array().unwrap();
    let index = patches
        .iter()
        .position(|p| p["url"].as_str() == Some(url.as_str()))
        .expect("manifest lists the entry URL");
    assert_eq!(patches[index]["format"], 2);
    assert_eq!(
        patches[index]["size"].as_u64().unwrap() as usize,
        blobs[index + 1].len()
    );
    assert_eq!(patches[index]["id_type"], "numeric");
    let compat = hex16(manifest["compatibility_id"].as_str().unwrap());
    let extended = match call(
        OP_IFT_APPLY,
        &apply_input(2, compat, &url, &blobs[index + 1], &blobs[0]),
    ) {
        Outcome::Ok(p) => p,
        Outcome::Err(s, m) => panic!("IFT apply failed: status {s}: {m}"),
    };
    let json: Value =
        serde_json::from_slice(&call(OP_IFT_INSPECT, &extended).ok().unwrap()).unwrap();
    assert_eq!(json["valid"], true);
    assert_eq!(json["tables"][0]["entry_count"], 1);
    let target = manifest["patches"].as_array().unwrap()[index]["target_codepoint_count"]
        .as_u64()
        .unwrap();
    assert_eq!(target, 2);
}

#[test]
fn ift_ops_report_errors_in_the_standard_error_surface() {
    // Inspect a non-incremental font: valid JSON, incremental false.
    let json: Value = serde_json::from_slice(&match call(OP_IFT_INSPECT, SEED) {
        Outcome::Ok(p) => p,
        Outcome::Err(s, m) => panic!("inspect failed: {s}: {m}"),
    })
    .unwrap();
    assert_eq!(json["incremental"], false);
    assert_eq!(json["valid"], true);

    // Garbage font bytes fail with the Ruby-style class prefix.
    match call(OP_IFT_INSPECT, b"not a font") {
        Outcome::Err(status, msg) => {
            assert_eq!(status, FontisanStatus::ConvertFailed as i32);
            assert!(msg.contains(": "), "{msg}");
        }
        Outcome::Ok(_) => panic!("garbage must fail"),
    }

    // Short encode prefix is an invalid argument.
    match call(OP_IFT_ENCODE, &[0u8; 4]) {
        Outcome::Err(status, _) => assert_eq!(status, FontisanStatus::InvalidArgument as i32),
        Outcome::Ok(_) => panic!("short prefix must fail"),
    }

    // Apply with unknown format number.
    match call(OP_IFT_APPLY, &9u32.to_be_bytes()) {
        Outcome::Err(status, _) => assert_eq!(status, FontisanStatus::InvalidArgument as i32),
        Outcome::Ok(_) => panic!("short apply input must fail"),
    }

    // Apply with a mismatched compatibility ID is a ConvertFailed error.
    let input = encode_input(&[0x20], &[&[0x2e]], SEED);
    let payload = match call(OP_IFT_ENCODE, &input) {
        Outcome::Ok(p) => p,
        Outcome::Err(s, m) => panic!("encode failed: {s}: {m}"),
    };
    let (manifest, blobs) = unpack_encoding(&payload);
    let url = manifest["patches"][0]["url"].as_str().unwrap();
    let wrong = [0u8; 16];
    match call(
        OP_IFT_APPLY,
        &apply_input(2, wrong, url, &blobs[1], &blobs[0]),
    ) {
        Outcome::Err(status, msg) => {
            assert_eq!(status, FontisanStatus::ConvertFailed as i32);
            assert!(msg.contains("compatibility ID"), "{msg}");
        }
        Outcome::Ok(_) => panic!("wrong compatibility id must fail"),
    }
}

trait OkExt {
    fn ok(self) -> Option<Vec<u8>>;
}

impl OkExt for Outcome {
    fn ok(self) -> Option<Vec<u8>> {
        match self {
            Outcome::Ok(p) => Some(p),
            Outcome::Err(_, _) => None,
        }
    }
}
