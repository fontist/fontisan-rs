//! Subset parity (card 1i-subset) against the `subset:*` cases of the Ruby
//! convert goldens (`Reference.subset`, profile "web").
//!
//! Goldens: `FONTISAN_CONVERT_GOLDENS`, else `<corpus>/goldens/convert`. Missing
//! goldens or corpus skip (and say so). The golden holds the facade inputs
//! (text or codepoints), so the unicode to gid step runs here, as the facade
//! does it. A case Rust cannot yet produce comes back as `fontisan::Unsupported`
//! and is tallied, never counted as a pass.
mod common;

use common::{corpus, font_path, hex};
use fontisan::subset::{self, UNSUPPORTED_CLASS};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn goldens_dir(corpus: &std::path::Path) -> Option<PathBuf> {
    let d = std::env::var_os("FONTISAN_CONVERT_GOLDENS")
        .map(PathBuf::from)
        .unwrap_or_else(|| corpus.join("goldens/convert"));
    if d.is_dir() {
        Some(d)
    } else {
        eprintln!("SKIPPED: no convert goldens at {}", d.display());
        None
    }
}

#[derive(Debug)]
enum Got {
    Ok(Vec<u8>),
    Err(String, String),
}

fn codepoints(params: &Value) -> Vec<u32> {
    let mut cps: Vec<u32> = params["unicodes"]
        .as_array()
        .map(|a| a.iter().map(|v| v.as_u64().unwrap() as u32).collect())
        .unwrap_or_default();
    if let Some(t) = params["text"].as_str() {
        cps.extend(t.chars().map(|c| c as u32));
    }
    cps
}

fn via_rust(input: &[u8], gids: &[u32]) -> Got {
    match subset::subset(input, gids, "web") {
        Ok(b) => Got::Ok(b),
        Err(e) => Got::Err(e.class.into(), e.message),
    }
}

#[cfg(feature = "ffi")]
fn via_abi(input: &[u8], gids: &[u32]) -> Got {
    use fontisan::ffi::*;
    let mut buf = vec![0u8; 16];
    buf[0..4].copy_from_slice(&1u32.to_be_bytes());
    buf[4..8].copy_from_slice(&(gids.len() as u32).to_be_bytes());
    for g in gids {
        buf.extend_from_slice(&g.to_be_bytes());
    }
    buf.extend_from_slice(input);
    let req = FontisanRequest {
        header: FontisanHeader::current::<FontisanRequest>(),
        op: OP_SUBSET,
        flags: 0,
        input: buf.as_ptr(),
        input_len: buf.len(),
    };
    let mut out = std::ptr::null_mut();
    let status = unsafe { fontisan_call(&req, &mut out) };
    let r = unsafe { &*out };
    let got = if status == 0 {
        Got::Ok(unsafe { std::slice::from_raw_parts(r.payload, r.payload_len) }.to_vec())
    } else {
        let m = unsafe { std::slice::from_raw_parts(r.error.message, r.error.message_len) };
        let m = String::from_utf8(m.to_vec()).unwrap();
        let (c, msg) = m.split_once(": ").unwrap();
        Got::Err(c.into(), msg.into())
    };
    unsafe { fontisan_result_free(out) };
    got
}

/// The goldens store error messages with every number run replaced by `N`
/// (Ruby `gsub(/\d+\b/, "N")`) and `0x<hex>` by `0x?`.
fn normalize_message(m: &str) -> String {
    let masked = normalize_hex(m);
    let c: Vec<char> = masked.chars().collect();
    let word = |ch: char| ch.is_alphanumeric() || ch == '_';
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i].is_ascii_digit() && (i == 0 || !word(c[i - 1])) {
            let mut j = i;
            while j < c.len() && c[j].is_ascii_digit() {
                j += 1;
            }
            if j == c.len() || !word(c[j]) {
                out.push('N');
                i = j;
                continue;
            }
        }
        out.push(c[i]);
        i += 1;
    }
    out
}

fn normalize_hex(m: &str) -> String {
    let chars: Vec<char> = m.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '0' && i + 1 < chars.len() && chars[i + 1] == 'x' {
            let mut j = i + 2;
            while j < chars.len() && chars[j].is_ascii_hexdigit() {
                j += 1;
            }
            if j > i + 2 {
                out.push_str("0x?");
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn check(case: &Value, got: &Got) -> Result<(), String> {
    match (case["outcome"].as_str().unwrap(), got) {
        ("ok", Got::Ok(bytes)) => {
            let want = case["output"]["sha256"].as_str().unwrap();
            let have = hex(&Sha256::digest(bytes));
            if have == want {
                Ok(())
            } else {
                Err(format!("sha256 {have} != {want}"))
            }
        }
        ("error", Got::Err(class, msg)) => {
            let want = &case["error"];
            if class == want["class"].as_str().unwrap()
                && normalize_message(msg) == want["message"].as_str().unwrap()
            {
                Ok(())
            } else {
                Err(format!("error {class}: {msg}"))
            }
        }
        (want, got) => Err(format!("golden {want}, got {got:?}")),
    }
}

#[test]
fn subset_matches_goldens() {
    let Some(corpus) = corpus() else { return };
    let Some(dir) = goldens_dir(&corpus) else {
        return;
    };
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(corpus.join("manifest.json")).unwrap()).unwrap();
    let file_of = |id: &str| -> String {
        manifest["fonts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == id)
            .unwrap()["file"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (mut matched, mut unsupported, mut failures) = (0, Vec::new(), Vec::new());
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    for p in paths
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
    {
        let g: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
        let id = g["font"].as_str().unwrap();
        let name = file_of(id);
        let input = std::fs::read(font_path(&corpus, &name)).unwrap();
        for (key, case) in g["cases"].as_object().unwrap() {
            if !key.starts_with("subset:") {
                continue;
            }
            let cps = codepoints(&case["params"]);
            let run = |f: &dyn Fn(&[u32]) -> Got| match subset::glyph_ids_for(&input, &cps, &name) {
                Ok(gids) => f(&gids),
                Err(e) => Got::Err(e.class.into(), e.message),
            };
            let got = run(&|gids| via_rust(&input, gids));
            if let Got::Err(c, m) = &got {
                if c == UNSUPPORTED_CLASS {
                    unsupported.push(format!("{id} {key}: {m}"));
                    continue;
                }
            }
            let res = check(case, &got);
            #[cfg(feature = "ffi")]
            let res = if res.is_ok() {
                check(case, &run(&|gids| via_abi(&input, gids)))
            } else {
                res
            };
            match res {
                Ok(()) => matched += 1,
                Err(e) => failures.push(format!("{id} {key}: {e}")),
            }
        }
    }
    eprintln!("matched {matched}");
    eprintln!("out of scope ({}):", unsupported.len());
    for u in &unsupported {
        eprintln!("  {u}");
    }
    assert!(
        failures.is_empty(),
        "parity failures:\n{}",
        failures.join("\n")
    );
    assert!(unsupported.is_empty(), "unsupported subset cases remain");
    assert!(
        matched >= 50,
        "only {matched} cases matched; goldens missing?"
    );
}

fn sha_of(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn sfnt_table(font: &[u8], tag: &[u8; 4]) -> Option<Vec<u8>> {
    let n = usize::from(u16::from_be_bytes([font[4], font[5]]));
    (0..n).find_map(|i| {
        let e = 12 + 16 * i;
        if &font[e..e + 4] != tag {
            return None;
        }
        let off = u32::from_be_bytes(font[e + 8..e + 12].try_into().unwrap()) as usize;
        let len = u32::from_be_bytes(font[e + 12..e + 16].try_into().unwrap()) as usize;
        Some(font[off..off + len].to_vec())
    })
}

#[test]
fn subset_axes_matches_ruby_oracle() {
    let Some(corpus) = corpus() else { return };
    // Hashes of Reference.subset(..., profile: "web", axes: ...) from the
    // Ruby tier at fontisan#545/#549 (alphabetical variable tables).
    let cases = [
        (
            "NotoSans[wdth,wght].ttf",
            "Hamburgefonstiv 0123",
            &["wght"][..],
            "fa2f2a8ba4c4b33e376f6febec7d5a4ad18f3ecc6ff2c3bbeaf3df5da6d453f3",
        ),
        (
            "NotoSans[wdth,wght].ttf",
            "Hamburgefonstiv 0123",
            &["wdth"][..],
            "1b2ed9ae846fc9f4c61660030c21904e2a8ca7b1e48c3e5b8e2cf27438f4a3fa",
        ),
        (
            "MonaSansVF[wdth,wght,opsz,ital].ttf",
            "Hamburgefonstiv 0123",
            &["wght"][..],
            "9f658f019c4e03cf956c52c30f43eaae974c27d8caf7c6823cabb8138a26858c",
        ),
        (
            "MonaSansVF[wdth,wght,opsz,ital].ttf",
            "Hamburgefonstiv 0123",
            &["wdth", "wght"][..],
            "35e2937ae6f66f2ec33696e58bb697fe8be85b254aaea3dd51b51579045f1a3b",
        ),
        (
            "SourceSans3VF-Upright.ttf",
            "Hamburgefonstiv 0123",
            &["wght"][..],
            "36ac4349ba570eb847d699bd6e50a0fc0b019ac1dee9e834ccc2decbb7b0b5b8",
        ),
        (
            "SourceSans3VF-Upright.otf",
            "Hamburgefonstiv 0123",
            &["wght"][..],
            "8aec7b9da35ba0293888f2017253e7415e2dcd9f3fbec41bbde34df57fcf042f",
        ),
    ];
    for (file, text, axes, want) in cases {
        let input = std::fs::read(font_path(&corpus, file)).unwrap();
        let cps: Vec<u32> = text.chars().map(|c| c as u32).collect();
        let gids = subset::glyph_ids_for(&input, &cps, file).unwrap();
        let axes: Vec<String> = axes.iter().map(|a| a.to_string()).collect();
        let out = subset::subset_with_axes(&input, &gids, "web", true, &axes).unwrap();
        assert_eq!(sha_of(&out), want, "{file} axes {axes:?}");
    }
}

#[test]
fn simplify_regions_matches_ruby_oracle() {
    let Some(corpus) = corpus() else { return };
    let noto = std::fs::read(font_path(&corpus, "NotoSans[wdth,wght].ttf")).unwrap();
    let (out, dropped) = subset::simplify_variation_regions(&noto, 10.0).unwrap();
    assert_eq!(dropped, 12);
    assert_eq!(
        sha_of(&sfnt_table(&out, b"HVAR").unwrap()),
        "3a66a1e1e3a65894a6d559cda940d99e47ecee035ed422556f5a13f5b98b3311"
    );
    assert_eq!(
        sha_of(&sfnt_table(&out, b"MVAR").unwrap()),
        "95c57e324ad17c1797e6b9293d2f050d97a405e01840ef7ae18db1d74fe9b9ca"
    );
    // No merging at the default threshold leaves every table unchanged.
    let (same, dropped) = subset::simplify_variation_regions(&noto, 0.01).unwrap();
    assert_eq!(dropped, 0);
    assert_eq!(sfnt_table(&same, b"HVAR"), sfnt_table(&noto, b"HVAR"));
    assert_eq!(sfnt_table(&same, b"MVAR"), sfnt_table(&noto, b"MVAR"));

    // CFF2 region merging can conflict across shared subroutine contexts;
    // Ruby leaves the CFF2 table untouched and keeps the other tables' work.
    let cff2 = std::fs::read(font_path(&corpus, "SourceSans3VF-Upright.otf")).unwrap();
    let (out, dropped) = subset::simplify_variation_regions(&cff2, 10.0).unwrap();
    assert_eq!(dropped, 3);
    assert_eq!(sfnt_table(&out, b"CFF2"), sfnt_table(&cff2, b"CFF2"));
}
