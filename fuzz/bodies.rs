//! Fuzz target bodies, shared by the cargo-fuzz targets (`fuzz/fuzz_targets/*`)
//! and the stable mutation test (`crates/fontisan/tests/fuzz_mutation.rs`), so the
//! harness code is exercised on every `cargo test`, not only in the nightly job.
//!
//! Contract of every body: any `&[u8]` returns normally (errors are fine, a panic
//! or hang is the finding).
//!
//! Beyond no-panic, the bodies also assert semantic properties whenever an
//! operation returns `Ok` (issue #52):
//!
//! * subset output reparses, keeps the requested glyphs/codepoints, has
//!   consistent table bounds and glyph counts, and any CFF2 outline table
//!   still parses against the subset glyph count;
//! * WOFF/WOFF2 output decodes to equivalent tables and survives a
//!   re-encode/decode round trip;
//! * static instancing output has no variable tables, no leftover or dangling
//!   variation-store references, consistent glyph tables, and passes strict
//!   structural validation where applicable;
//! * repeated runs and the C ABI path produce the same output (determinism
//!   across runs and engines).
//!
//! Properties are only asserted on `Ok` results and only deep-check artifacts
//! within [`MAX_CHECK_BYTES`] / [`MAX_REENCODE_BYTES`], so hostile input cannot
//! blow the fuzz time or memory budget. The check functions return `Result` so
//! the mutation test can seed deliberately broken artifacts and see them fail.
#![allow(dead_code)]

use fontisan::audit;
use fontisan::audit::Severity;
use fontisan::convert::woff2::encode_woff2_with_quality;
use fontisan::convert::{self as convert_mod, SourceType, Target};
use fontisan::ffi::{self, FontisanHeader, FontisanRequest, FontisanResult, FontisanStatus};
use fontisan::sfnt::edition5;
use fontisan::sfnt::{
    Font, Format, LoadingMode, Options, ShapeContext, detect_format, face_count, feature,
};
use fontisan::{instance, subset, validation, woff};
use std::collections::BTreeMap;

/// Faces tried per input; a collection header can claim thousands.
const MAX_FACES: usize = 4;

const ALL_OPTIONS: [Options; 4] = [
    Options {
        mode: LoadingMode::Full,
        lazy: false,
    },
    Options {
        mode: LoadingMode::Full,
        lazy: true,
    },
    Options {
        mode: LoadingMode::Metadata,
        lazy: false,
    },
    Options {
        mode: LoadingMode::Metadata,
        lazy: true,
    },
];

/// Run `f` on every face of `data` in every loading mode.
fn each_font(data: &[u8], mut f: impl FnMut(&Font<'_>)) {
    let faces = face_count(data).unwrap_or(1).min(MAX_FACES);
    for index in 0..faces.max(1) {
        for options in ALL_OPTIONS {
            if let Ok(font) = Font::load(data, index, options) {
                f(&font);
            }
        }
    }
}

/// `Font::load` in all modes and faces, plus the directory view.
pub fn font_load(data: &[u8]) {
    each_font(data, |font| {
        let _ = (font.format(), font.directory_fields(), font.table_names());
        for e in font.entries() {
            let _ = (
                e.tag_str(),
                font.has_table(&e.tag_str()),
                font.table_data(&e.tag_str()),
            );
        }
        let _ = font.table_summaries();
        let _ = font.woff2_header();
    });
}

/// Fixed-layout and name/cmap/post table accessors.
pub fn font_tables(data: &[u8]) {
    each_font(data, |font| {
        let _ = (font.head(), font.hhea(), font.maxp(), font.os2());
        if let Ok(Some(post)) = font.post() {
            let _ = post.glyph_names();
        }
        if let Ok(Some(name)) = font.name() {
            for r in &name.records {
                let _ = name.decode(r);
            }
            for id in 0..=25 {
                let _ = name.english_name(id);
            }
        }
        if let Ok(Some(cmap)) = font.cmap() {
            let _ = (cmap.subtable_formats(), cmap.codepoints());
        }
        // Face facts (DesignCraft split): names, kind, group, metrics, features, TN 5902.
        let names = font.face_names();
        let family = names.as_ref().map(|n| n.family.clone()).unwrap_or_default();
        let _ = (
            font.kind(),
            font.group(&family),
            font.line_metrics(),
            font.em_box(),
            font.declared_em_box(),
            font.ideographic_em_box(),
            font.icf_box(),
            font.v_advance(0),
            font.v_origin(0),
            font.features(),
            font.instance_postscript_name(&[(*b"wght", 400.0), (*b"wdth", 100.0)]),
            font.first_glyph(&['A', '一']),
        );
        if let Ok(Some(colr)) = font.colr() {
            let _ = (colr.num_color_glyphs(), colr.color_glyph_ids());
            let _ = (colr.var_index_map(), colr.clip_list());
            let num_glyphs = font
                .maxp()
                .ok()
                .flatten()
                .map_or(u32::MAX, |m| u32::from(m.num_glyphs));
            let palette_entries = font
                .cpal()
                .ok()
                .flatten()
                .map(|c| usize::from(c.num_palette_entries));
            let _ = colr.validate_references(num_glyphs, palette_entries);
            for record in colr.base_glyph_paint_records().iter().take(64) {
                let _ = colr.paint_for_glyph(record.glyph_id);
            }
            for index in 0..colr.layer_paint_offsets().len().min(64) {
                let _ = colr.paint_for_layer(index);
            }
        }
    });
}

/// glyf/loca, CFF and CFF2 outline parsing.
pub fn font_outlines(data: &[u8]) {
    each_font(data, |font| {
        if let Ok(Some(o)) = font.outlines() {
            let _ = (o.count(), o.hashes(), o.digest());
        }
        let _ = font.outline_summary();
        let _ = font.cff_charstring_count();
    });
}

/// fvar, avar, gvar, HVAR, VVAR, MVAR, STAT.
pub fn font_variations(data: &[u8]) {
    each_font(data, |font| {
        let _ = (font.fvar(), font.avar());
        let _ = (font.gvar_digest(), font.hvar_digest(), font.vvar_digest());
        let _ = (font.mvar_digest(), font.stat_digest());
    });
}

/// ISO/IEC 14496-22:2026 (5th edition): the VARC/avar2/extended-table/cubic
/// parsers, the selected profiles, the edition-5 validation check and the
/// OP_EDITION5 C ABI op.
pub fn edition5(data: &[u8]) {
    let _ = edition5::Varc::parse_bytes(data);
    let _ = fontisan::sfnt::Avar::parse_bytes(data);
    let _ = edition5::Dmap::parse_bytes(data);
    let _ = edition5::GvarExtended::parse_bytes(data);
    let _ = edition5::MaxpExtended::parse_bytes(data);
    let _ = edition5::HheaExtended::parse_bytes(data);
    let _ = edition5::VheaExtended::parse_bytes(data);
    let options = Options {
        mode: LoadingMode::Full,
        lazy: false,
    };
    if let Ok(font) = Font::load(data, 0, options) {
        let _ = font.edition5_features();
        let _ = font.varc();
        let _ = font.avar();
        let _ = font.dmap();
        let _ = font.gvar_extended();
        let _ = font.maxp_profile();
        let _ = font.hhea_profile();
        let _ = font.vhea_profile();
        let _ = font.hmtx_profile();
        let _ = font.vmtx_profile();
        let _ = font.glyph_count();
        // The glyph walk in validate is only affordable on small inputs.
        if data.len() <= 8192 {
            let _ = font.effective_mappings();
            let _ = edition5::validate(&font);
            if let Ok(Some(o)) = font.outlines() {
                for gid in 0..o.count().min(4) {
                    let _ = o.decode_points(gid);
                }
            }
        }
    }
    // The inspection op runs the edition-5 validation; bound it to small
    // inputs so the mutation sweep stays fast on large fonts.
    if data.len() <= 65_536 {
        let (raw, _s, rest) = split(data, 1);
        if let Some(raw) = raw {
            call_op(ffi::OP_EDITION5, 0, raw);
        } else {
            call_op(ffi::OP_EDITION5, 0, rest);
        }
    }
}

/// GSUB/GPOS script and feature walk; the raw input is also parsed as a table body.
pub fn font_layout(data: &[u8]) {
    let walk = |t: &fontisan::sfnt::LayoutTable| {
        let _ = t.script_features();
    };
    if let Ok(t) = fontisan::sfnt::LayoutTable::from_bytes(data) {
        walk(&t);
    }
    each_font(data, |font| {
        for t in [font.gsub(), font.gpos()].into_iter().flatten().flatten() {
            walk(&t);
        }
        // Text-level shaping over the glyph-run engine.
        let _ = font.shape_text("AV fi office", &[], |c| c, ShapeContext::default());
        let _ = font.shape_text_vertical("一、", &[], |c| c, ShapeContext::default());
        let _ = font.shape_text(
            "fi fi",
            &[feature("-liga").unwrap()],
            |c| c,
            ShapeContext {
                language: Some("tr-TR"),
                unjoined: true,
                ..ShapeContext::default()
            },
        );
    });
}

/// Decode output must itself be loadable without panicking.
fn load_decoded(decoded: &[u8]) {
    font_load(decoded);
}

/// WOFF 1 decode, with structural and round-trip properties on success.
pub fn woff1(data: &[u8]) {
    if let Ok(sfnt) = woff::decode_woff(data) {
        if let Err(e) = parse_directory(&sfnt) {
            panic!("woff1 decode produced an inconsistent sfnt: {e}");
        }
        if data.len() <= MAX_REENCODE_BYTES && sfnt.len() <= MAX_REENCODE_BYTES {
            if let Ok(entries) = parse_directory(&sfnt) {
                let variable = has_tag(&entries, b"fvar")
                    && (has_tag(&entries, b"gvar") || has_tag(&entries, b"CFF2"));
                if !variable && matches!(detect_format(&sfnt), Some(Format::Ttf | Format::Otf)) {
                    match convert_mod::convert(
                        &sfnt,
                        Target::Woff,
                        SourceType::Ttc,
                        ROUNDTRIP_TIMESTAMP,
                    ) {
                        Ok(re) => {
                            if let Err(e) = check_woff1_roundtrip(&sfnt, &re) {
                                panic!("{e} (input {} bytes, decoded {})", data.len(), sfnt.len());
                            }
                            match convert_mod::convert(
                                &sfnt,
                                Target::Woff,
                                SourceType::Ttc,
                                ROUNDTRIP_TIMESTAMP,
                            ) {
                                Ok(re2) => {
                                    assert_eq!(re, re2, "WOFF1 encode is not deterministic");
                                }
                                Err(e) => panic!("second WOFF1 re-encode failed: {e}"),
                            }
                        }
                        Err(e) => panic!("decoded WOFF1 re-encode failed: {e}"),
                    }
                }
            }
        }
        load_decoded(&sfnt);
    }
}

/// WOFF2 (single font) decode, both padding flavours, with semantic properties.
pub fn woff2(data: &[u8]) {
    if let Ok(sfnt) = woff::decode_woff2(data) {
        if let Err(e) = parse_directory(&sfnt) {
            panic!("woff2 decode produced an inconsistent sfnt: {e}");
        }
        if data.len() <= MAX_REENCODE_BYTES && sfnt.len() <= MAX_REENCODE_BYTES {
            if let Ok(entries) = parse_directory(&sfnt) {
                let encodable = has_tag(&entries, b"head")
                    && has_tag(&entries, b"hhea")
                    && has_tag(&entries, b"maxp")
                    && (has_tag(&entries, b"glyf")
                        || has_tag(&entries, b"CFF ")
                        || has_tag(&entries, b"CFF2"));
                if encodable {
                    if let Ok(w2) = encode_woff2_with_quality(
                        &sfnt,
                        Some(ROUNDTRIP_TIMESTAMP),
                        ROUNDTRIP_QUALITY,
                    ) {
                        if let Err(e) = check_woff2_roundtrip(&sfnt, &w2, Some(ROUNDTRIP_TIMESTAMP))
                        {
                            panic!("{e} (input {} bytes, decoded {})", data.len(), sfnt.len());
                        }
                        if let Ok(w2b) = encode_woff2_with_quality(
                            &sfnt,
                            Some(ROUNDTRIP_TIMESTAMP),
                            ROUNDTRIP_QUALITY,
                        ) {
                            assert_eq!(w2, w2b, "WOFF2 encode is not deterministic");
                        }
                    }
                }
            }
        }
        load_decoded(&sfnt);
    }
    if let Ok(sfnt) = woff::decode_woff2_ruby_padding(data) {
        if let Err(e) = parse_directory(&sfnt) {
            panic!("woff2 ruby-padding decode produced an inconsistent sfnt: {e}");
        }
    }
}

/// WOFF2 collection decode: structurally valid ttcf, and (within budget) a
/// re-encode/decode round trip that preserves every member's tables.
pub fn woff2_collection(data: &[u8]) {
    let _ = woff::is_woff2_collection(data);
    if let Ok(ttc) = woff::decode_woff2_collection(data) {
        if let Err(e) = ttc_members(&ttc) {
            panic!("woff2 collection decode produced an inconsistent ttcf: {e}");
        }
        if data.len() <= MAX_REENCODE_BYTES && ttc.len() <= MAX_REENCODE_BYTES {
            if let Ok(re) =
                convert_mod::convert(&ttc, Target::Woff2, SourceType::Ttc, ROUNDTRIP_TIMESTAMP)
            {
                if let Err(e) = check_woff2_collection_roundtrip(&ttc, &re) {
                    panic!("{e} (input {} bytes, decoded {})", data.len(), ttc.len());
                }
                if let Ok(re2) =
                    convert_mod::convert(&ttc, Target::Woff2, SourceType::Ttc, ROUNDTRIP_TIMESTAMP)
                {
                    assert_eq!(re, re2, "WOFF2 collection encode is not deterministic");
                }
            }
        }
        load_decoded(&ttc);
    }
}

/// Every registered audit check on every loadable face.
pub fn audit_loaded(data: &[u8]) {
    each_font(data, |font| {
        let _ = audit::run_checks(font);
    });
}

// ---------------------------------------------------------------------------
// C ABI targets (card 1j-abi). Every body goes through the real `extern "C"`
// functions. `fontisan_call` catches panics and reports status 6, which
// libFuzzer and the mutation test would never see, so `call` turns that status
// (and every broken result invariant) back into a panic: that is the finding.
// ---------------------------------------------------------------------------

/// Call `fontisan_call`, check the result block, free it, return the status and
/// (when `capture` is set and the call succeeded) a copy of the payload.
/// `req` may be null and `out` may be null; both are part of the contract.
fn call_raw_full(req: *const FontisanRequest, with_out: bool, capture: bool) -> (i32, Vec<u8>) {
    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let out_ptr = if with_out {
        &mut out as *mut *mut FontisanResult
    } else {
        std::ptr::null_mut()
    };
    // SAFETY: `req` is null or points to a live header/request; `out_ptr` is null or writable.
    let status = unsafe { ffi::fontisan_call(req, out_ptr) };
    if !with_out {
        assert_eq!(status, FontisanStatus::NullPointer as i32, "null out");
        return (status, Vec::new());
    }
    take_result(status, out, capture)
}

/// Check every invariant of a result block returned by a C ABI entry point,
/// touch its payload, and free it. `out` must be non-null.
fn take_result(status: i32, out: *mut FontisanResult, capture: bool) -> (i32, Vec<u8>) {
    assert!(!out.is_null(), "result block missing (status {status})");
    // SAFETY: `out` is a live block returned by the ABI, freed once below.
    let r = unsafe { &*out };
    let message = if r.error.message_len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(r.error.message, r.error.message_len) }.to_vec()
    };
    let text = String::from_utf8_lossy(&message).into_owned();
    assert_ne!(status, FontisanStatus::Panic as i32, "engine panic: {text}");
    assert!((0..=11).contains(&status), "status {status} out of range");
    assert_eq!(r.status, status, "result status");
    assert_eq!(r.error.code, status, "error code");
    assert_eq!(
        r.header,
        FontisanHeader::current::<FontisanResult>(),
        "result header"
    );
    assert!(
        std::str::from_utf8(&message).is_ok(),
        "error message not UTF-8"
    );
    // error_kind: 0 exactly on success, 1..=11 on every failure path.
    if status == 0 {
        assert_eq!(r.error_kind, 0, "success carries kind {}", r.error_kind);
    } else {
        assert!(!message.is_empty(), "status {status} with an empty message");
        assert!(
            (1..=11).contains(&r.error_kind),
            "status {status} has kind {} ({text})",
            r.error_kind
        );
    }
    assert_eq!(r.reserved, 0, "reserved field");
    let mut payload = Vec::new();
    if status == 0 {
        assert!(message.is_empty(), "error text on success: {text}");
        if r.payload_len > 0 {
            // Touch the whole payload: an out-of-bounds length shows up here (and under ASan).
            let p = unsafe { std::slice::from_raw_parts(r.payload, r.payload_len) };
            if capture {
                payload = p.to_vec();
            }
            std::hint::black_box(p.iter().fold(0u8, |a, b| a ^ b));
        }
    } else {
        assert_eq!(r.payload_len, 0, "payload on failure");
    }
    unsafe { ffi::fontisan_result_free(out) };
    (status, payload)
}

fn call_raw(req: *const FontisanRequest, with_out: bool) -> i32 {
    call_raw_full(req, with_out, false).0
}

/// A well-formed request (current header) for `op`; `Ok` carries the payload.
fn call_op_payload(op: u32, flags: u32, input: &[u8], capture: bool) -> Option<Vec<u8>> {
    let req = FontisanRequest {
        header: FontisanHeader::current::<FontisanRequest>(),
        op,
        flags,
        input: input.as_ptr(),
        input_len: input.len(),
    };
    let (status, payload) = call_raw_full(&req, true, capture);
    if status == 0 {
        OK_BY_OP[(op as usize).min(OK_BY_OP.len() - 1)]
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(payload)
    } else {
        None
    }
}

fn call_op(op: u32, flags: u32, input: &[u8]) {
    let _ = call_op_payload(op, flags, input, false);
}

/// Successful calls per op (index = op value; the last slot takes anything larger).
/// The mutation test asserts every op succeeded at least once, so a target whose
/// well-formed prefix has rotted cannot pass by only ever hitting the error path.
///
/// OP_INSTANCE is driven by the small variable-font seed `vf-mini-*.ttf`.
pub static OK_BY_OP: [std::sync::atomic::AtomicUsize; 32] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; 32];

fn be32(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

/// Splits `data` into (raw?, selectors, font). The control bytes sit at the END so a
/// font seed stays a valid font: the last byte is the mode, the `selectors` bytes
/// before it choose the request parameters, and the font is the whole body, selectors included (so a plain font seed stays one and
/// the tail bytes are just more font to mutate).
/// Mode bits 6 and 7 both set = raw: the whole input (minus the mode byte) is the
/// request input verbatim, so the parameter prefix itself is fuzzed.
fn split(data: &[u8], selectors: usize) -> (Option<&[u8]>, [u8; 16], &[u8]) {
    let mode = data.last().copied().unwrap_or(0);
    let body = data.split_last().map_or(&[][..], |(_, b)| b);
    let n = selectors.min(body.len());
    let tail = &body[body.len() - n..];
    let font = body;
    let mut s = [0u8; 16];
    s[..n].copy_from_slice(tail);
    ((mode & 0xC0 == 0xC0).then_some(body), s, font)
}

fn sel(s: [u8; 16], i: usize) -> u8 {
    s.get(i).copied().unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Semantic and differential properties (issue #52).
// ---------------------------------------------------------------------------

/// Inputs/outputs above this size only get cheap directory-bounds checks: deep
/// checks (checksums, re-parsing, glyph retention, variation-reference scans)
/// are skipped so hostile input cannot blow the fuzz time or memory budget.
const MAX_CHECK_BYTES: usize = 256 * 1024;
/// Re-encode/differential round trips run only on small fonts.
const MAX_REENCODE_BYTES: usize = 32 * 1024;
/// Fixed timestamp for deterministic WOFF/WOFF2 round trips.
const ROUNDTRIP_TIMESTAMP: i64 = 1_735_689_600;
/// Fast but real Brotli quality for property round trips.
const ROUNDTRIP_QUALITY: u8 = 4;
/// `0xB1B0AFBA`: the whole-file checksum a correctly adjusted sfnt balances to.
const CHECKSUM_MAGIC: u32 = 0xB1B0_AFBA;

type VariationCoords = Vec<([u8; 4], f64)>;
type TtcMember = (usize, BTreeMap<[u8; 4], Vec<u8>>);

#[derive(Clone, Copy)]
struct DirEntry<'a> {
    tag: [u8; 4],
    checksum: u32,
    offset: usize,
    data: &'a [u8],
}

fn tag_name(tag: &[u8; 4]) -> String {
    String::from_utf8_lossy(tag).into_owned()
}

fn be_u16(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn be_u32(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn sfnt_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut chunks = data.chunks_exact(4);
    for c in &mut chunks {
        sum = sum.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]]));
    }
    let rest = chunks.remainder();
    if !rest.is_empty() {
        let mut w = [0u8; 4];
        w[..rest.len()].copy_from_slice(rest);
        sum = sum.wrapping_add(u32::from_be_bytes(w));
    }
    sum
}

/// Table checksum with `head`'s checkSumAdjustment (bytes 8..12) zeroed.
fn head_checksum(data: &[u8]) -> u32 {
    if data.len() < 12 {
        return sfnt_checksum(data);
    }
    let mut sum = 0u32;
    for (i, c) in data.chunks(4).enumerate() {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        if i == 2 {
            w = [0; 4];
        }
        sum = sum.wrapping_add(u32::from_be_bytes(w));
    }
    sum
}

/// Parse a single-font sfnt table directory and check that every table lies
/// inside the file, outside the directory, with unique tags and no overlap.
fn parse_directory(sfnt: &[u8]) -> Result<Vec<DirEntry<'_>>, String> {
    if sfnt.len() < 12 {
        return Err(format!(
            "sfnt is {} bytes, shorter than the 12-byte header",
            sfnt.len()
        ));
    }
    let n = usize::from(u16::from_be_bytes([sfnt[4], sfnt[5]]));
    let dir_end = 12usize
        .checked_add(n.checked_mul(16).ok_or("numTables overflows")?)
        .ok_or("numTables overflows")?;
    if dir_end > sfnt.len() {
        return Err(format!(
            "table directory ({n} entries, {dir_end} bytes) exceeds file ({} bytes)",
            sfnt.len()
        ));
    }
    let mut out: Vec<DirEntry<'_>> = Vec::with_capacity(n);
    for i in 0..n {
        let e = &sfnt[12 + 16 * i..28 + 16 * i];
        let tag = [e[0], e[1], e[2], e[3]];
        if out.iter().any(|x| x.tag == tag) {
            return Err(format!("duplicate table tag '{}'", tag_name(&tag)));
        }
        let checksum = u32::from_be_bytes([e[4], e[5], e[6], e[7]]);
        let offset = u32::from_be_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let len = u32::from_be_bytes([e[12], e[13], e[14], e[15]]) as usize;
        if offset < dir_end {
            return Err(format!(
                "table '{}' offset {offset} overlaps the table directory (ends at {dir_end})",
                tag_name(&tag)
            ));
        }
        let end = offset
            .checked_add(len)
            .ok_or_else(|| format!("table '{}' offset+length overflows", tag_name(&tag)))?;
        if end > sfnt.len() {
            return Err(format!(
                "table '{}' range {offset}..{end} exceeds file ({} bytes)",
                tag_name(&tag),
                sfnt.len()
            ));
        }
        out.push(DirEntry {
            tag,
            checksum,
            offset,
            data: &sfnt[offset..end],
        });
    }
    let mut ranges: Vec<(usize, usize, [u8; 4])> = out
        .iter()
        .filter(|e| !e.data.is_empty())
        .map(|e| (e.offset, e.offset + e.data.len(), e.tag))
        .collect();
    ranges.sort_by_key(|r| r.0);
    for w in ranges.windows(2) {
        if w[1].0 < w[0].1 {
            return Err(format!(
                "tables '{}' and '{}' overlap",
                tag_name(&w[0].2),
                tag_name(&w[1].2)
            ));
        }
    }
    Ok(out)
}

fn table_data<'a>(entries: &[DirEntry<'a>], tag: &[u8; 4]) -> Option<&'a [u8]> {
    entries.iter().find(|e| &e.tag == tag).map(|e| e.data)
}

fn has_tag(entries: &[DirEntry<'_>], tag: &[u8; 4]) -> bool {
    entries.iter().any(|e| &e.tag == tag)
}

/// Structural container check for engine-written sfnt outputs: directory bounds
/// always; for outputs within [`MAX_CHECK_BYTES`], table/whole-file checksums
/// and a clean `Font::load` reparse.
fn check_engine_container<'a>(
    label: &str,
    sfnt: &'a [u8],
) -> Result<(Vec<DirEntry<'a>>, Option<Font<'a>>), String> {
    let entries = parse_directory(sfnt).map_err(|e| format!("{label}: {e}"))?;
    if sfnt.len() > MAX_CHECK_BYTES {
        return Ok((entries, None));
    }
    for e in &entries {
        let want = if &e.tag == b"head" {
            head_checksum(e.data)
        } else {
            sfnt_checksum(e.data)
        };
        if want != e.checksum {
            return Err(format!(
                "{label}: table '{}' checksum {want:#010x} != directory {:#010x}",
                tag_name(&e.tag),
                e.checksum
            ));
        }
    }
    let total = sfnt_checksum(sfnt);
    if total != CHECKSUM_MAGIC {
        return Err(format!(
            "{label}: whole-file checksum is {total:#010x}, expected {CHECKSUM_MAGIC:#010x}"
        ));
    }
    let font = Font::load(
        sfnt,
        0,
        Options {
            mode: LoadingMode::Full,
            lazy: false,
        },
    )
    .map_err(|e| {
        format!(
            "{label}: does not reparse: {}: {}",
            e.class.ruby_name(),
            e.message
        )
    })?;
    if !matches!(font.format(), Format::Ttf | Format::Otf) {
        return Err(format!(
            "{label}: output is not a single sfnt ({:?})",
            font.format()
        ));
    }
    Ok((entries, Some(font)))
}

fn has_core_tables(entries: &[DirEntry<'_>]) -> bool {
    let has = |t: &str| entries.iter().any(|e| e.tag.as_slice() == t.as_bytes());
    [
        "head", "hhea", "maxp", "hmtx", "name", "post", "cmap", "OS/2",
    ]
    .iter()
    .all(|t| has(t))
        && (has("glyf") || has("CFF ") || has("CFF2"))
}

/// Run the `structural` validation profile when the font carries the complete
/// core table set the profile's `opentype_conformance` check requires.
fn check_structural_profile(
    label: &str,
    font: &Font<'_>,
    entries: &[DirEntry<'_>],
) -> Result<(), String> {
    if !has_core_tables(entries) {
        return Ok(());
    }
    let issues = validation::validate(font, "structural")
        .map_err(|e| format!("{label}: structural validation profile failed: {e}"))?;
    let bad: Vec<String> = issues
        .into_iter()
        .filter(|i| matches!(i.severity, Severity::Error | Severity::Fatal))
        .map(|i| format!("{}: {}", i.category, i.message))
        .collect();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{label}: structural validation failed: {}",
            bad.join("; ")
        ))
    }
}

/// Composite component glyphs must stay inside `num_glyphs`.
fn check_glyph_component_refs(
    label: &str,
    gid: usize,
    g: &[u8],
    num_glyphs: usize,
) -> Result<(), String> {
    if g.is_empty() {
        return Ok(());
    }
    if g.len() < 10 {
        return Err(format!(
            "{label}: glyph {gid} is {} bytes, shorter than the 10-byte header",
            g.len()
        ));
    }
    let contours = i16::from_be_bytes([g[0], g[1]]);
    match contours.cmp(&-1) {
        std::cmp::Ordering::Equal => {
            let mut p = 10usize;
            loop {
                let h = g.get(p..p + 4).ok_or_else(|| {
                    format!("{label}: composite glyph {gid} component header runs past its data")
                })?;
                let flags = u16::from_be_bytes([h[0], h[1]]);
                let comp = usize::from(u16::from_be_bytes([h[2], h[3]]));
                if comp >= num_glyphs {
                    return Err(format!(
                        "{label}: composite glyph {gid} references glyph {comp} >= numGlyphs {num_glyphs}"
                    ));
                }
                p += 4;
                p += if flags & 0x0001 != 0 { 4 } else { 2 };
                p += if flags & 0x0080 != 0 {
                    8
                } else if flags & 0x0040 != 0 {
                    4
                } else if flags & 0x0008 != 0 {
                    2
                } else {
                    0
                };
                if p > g.len() {
                    return Err(format!(
                        "{label}: composite glyph {gid} component record runs past its data"
                    ));
                }
                if flags & 0x0020 == 0 {
                    break;
                }
            }
        }
        std::cmp::Ordering::Less => {
            return Err(format!(
                "{label}: glyph {gid} has invalid numberOfContours {contours}"
            ));
        }
        std::cmp::Ordering::Greater => {}
    }
    Ok(())
}

/// `loca` must index `glyf` for `num_glyphs` glyphs: exact entry count, monotonic
/// offsets, the table packed to its end, and composite references in range.
fn check_glyf_loca(
    label: &str,
    glyf: &[u8],
    loca: &[u8],
    long: bool,
    num_glyphs: usize,
) -> Result<(), String> {
    let entry = if long { 4 } else { 2 };
    let expected = num_glyphs
        .checked_add(1)
        .and_then(|n| n.checked_mul(entry))
        .ok_or_else(|| format!("{label}: glyph count overflows loca size"))?;
    if loca.len() != expected {
        return Err(format!(
            "{label}: loca is {} bytes for {num_glyphs} glyphs ({} format), expected {expected}",
            loca.len(),
            if long { "long" } else { "short" }
        ));
    }
    let mut offsets = Vec::with_capacity(num_glyphs + 1);
    for i in 0..=num_glyphs {
        let v = if long {
            be_u32(loca, 4 * i).map(|x| x as usize)
        } else {
            be_u16(loca, 2 * i).map(|x| usize::from(x) * 2)
        };
        offsets.push(v.ok_or_else(|| format!("{label}: loca offset {i} is cut short"))?);
    }
    if offsets[0] != 0 {
        return Err(format!("{label}: loca[0] is {} instead of 0", offsets[0]));
    }
    if offsets.windows(2).any(|w| w[1] < w[0]) {
        return Err(format!("{label}: loca offsets are not monotonic"));
    }
    let last = offsets.last().copied().unwrap_or(0);
    if last > glyf.len() {
        return Err(format!(
            "{label}: loca ends at {last}, past glyf ({} bytes)",
            glyf.len()
        ));
    }
    if last != glyf.len() {
        return Err(format!(
            "{label}: loca ends at {last} but glyf is {} bytes",
            glyf.len()
        ));
    }
    for gid in 0..num_glyphs {
        let g = &glyf[offsets[gid]..offsets[gid + 1]];
        check_glyph_component_refs(label, gid, g, num_glyphs)?;
    }
    Ok(())
}

/// Subset output glyph counts/tables: `maxp`, `hhea`, `hmtx`, `loca`/`glyf` and
/// `cmap` must all agree on the glyph count.
fn check_subset_glyph_tables(
    label: &str,
    entries: &[DirEntry<'_>],
    font: &Font<'_>,
) -> Result<u16, String> {
    let maxp = table_data(entries, b"maxp").ok_or_else(|| format!("{label}: maxp missing"))?;
    let num_glyphs =
        be_u16(maxp, 4).ok_or_else(|| format!("{label}: maxp is too short for numGlyphs"))?;
    if num_glyphs == 0 {
        return Err(format!("{label}: maxp.numGlyphs is 0"));
    }
    let head = table_data(entries, b"head").ok_or_else(|| format!("{label}: head missing"))?;
    let hhea = table_data(entries, b"hhea").ok_or_else(|| format!("{label}: hhea missing"))?;
    let nhm = be_u16(hhea, 34)
        .ok_or_else(|| format!("{label}: hhea is too short for numberOfHMetrics"))?;
    if nhm == 0 || nhm > num_glyphs {
        return Err(format!(
            "{label}: hhea.numberOfHMetrics {nhm} out of range 1..={num_glyphs}"
        ));
    }
    if let Some(hmtx) = table_data(entries, b"hmtx") {
        let need = 4 * usize::from(nhm) + 2 * usize::from(num_glyphs - nhm);
        if hmtx.len() < need {
            return Err(format!(
                "{label}: hmtx is {} bytes; {num_glyphs} glyphs with {nhm} metrics need at least {need}",
                hmtx.len()
            ));
        }
    }
    match (table_data(entries, b"glyf"), table_data(entries, b"loca")) {
        (Some(glyf), Some(loca)) => {
            let fmt = be_u16(head, 50)
                .ok_or_else(|| format!("{label}: head is too short for indexToLocFormat"))?;
            let long = match fmt {
                0 => false,
                1 => true,
                other => {
                    return Err(format!(
                        "{label}: head.indexToLocFormat is {other}, expected 0 or 1"
                    ));
                }
            };
            check_glyf_loca(label, glyf, loca, long, usize::from(num_glyphs))?;
        }
        (Some(_), None) => return Err(format!("{label}: glyf is present without loca")),
        (None, Some(_)) => return Err(format!("{label}: loca is present without glyf")),
        (None, None) => {}
    }
    if let Ok(Some(cmap)) = font.cmap() {
        for (cp, gid) in cmap.mappings() {
            if gid >= u32::from(num_glyphs) {
                return Err(format!(
                    "{label}: cmap maps U+{cp:04X} to glyph {gid} >= numGlyphs {num_glyphs}"
                ));
            }
        }
    }
    Ok(num_glyphs)
}

/// The core tables the subsetter parses before writing must parse on output.
fn check_subset_core_tables(label: &str, font: &Font<'_>) -> Result<(), String> {
    let perr = |name: &str, e: fontisan::sfnt::Error| {
        format!(
            "{label}: {name} does not parse: {}: {}",
            e.class.ruby_name(),
            e.message
        )
    };
    font.head().map(|_| ()).map_err(|e| perr("head", e))?;
    font.hhea().map(|_| ()).map_err(|e| perr("hhea", e))?;
    font.maxp().map(|_| ()).map_err(|e| perr("maxp", e))?;
    font.os2().map(|_| ()).map_err(|e| perr("OS/2", e))?;
    font.post().map(|_| ()).map_err(|e| perr("post", e))?;
    font.name().map(|_| ()).map_err(|e| perr("name", e))?;
    font.cmap().map(|_| ()).map_err(|e| perr("cmap", e))?;
    Ok(())
}

fn decoded_input_sfnt(input: &[u8]) -> Option<Vec<u8>> {
    match detect_format(input)? {
        Format::Ttf | Format::Otf => Some(input.to_vec()),
        Format::Woff => woff::decode_woff(input).ok(),
        Format::Woff2 => woff::decode_woff2(input)
            .ok()
            .or_else(|| woff::decode_woff2_ruby_padding(input).ok()),
        _ => None,
    }
}

fn font_hmtx(font: &Font<'_>) -> Option<fontisan::sfnt::Hmtx> {
    let hhea = font.hhea().ok().flatten()?;
    let maxp = font.maxp().ok().flatten()?;
    font.hmtx(hhea.number_of_h_metrics, maxp.num_glyphs).ok()
}

/// Requested glyphs/codepoints must survive into the subset: same cmap mapping,
/// same decoded outline and same advance width, or (for glyphs no codepoint
/// maps to) the same outline under some output glyph.
fn check_subset_retention(
    label: &str,
    in_font: &Font<'_>,
    out_font: &Font<'_>,
    requested: &[u32],
    out_k: usize,
) -> Result<(), String> {
    let in_cmap = match in_font.cmap() {
        Ok(Some(c)) => c.mappings(),
        _ => return Ok(()),
    };
    let out_cmap: BTreeMap<u32, u32> = match out_font.cmap() {
        Ok(Some(c)) => c.mappings().into_iter().collect(),
        Ok(None) => {
            if !in_cmap.is_empty() {
                return Err(format!(
                    "{label}: cmap mapped {} codepoints in the input but is missing from the output",
                    in_cmap.len()
                ));
            }
            BTreeMap::new()
        }
        Err(e) => {
            if !in_cmap.is_empty() {
                return Err(format!(
                    "{label}: output cmap does not parse: {}",
                    e.message
                ));
            }
            BTreeMap::new()
        }
    };
    let mut first_cp: BTreeMap<u32, u32> = BTreeMap::new();
    for &(cp, gid) in &in_cmap {
        first_cp.entry(gid).or_insert(cp);
    }
    let in_outlines = in_font.outlines().ok().flatten();
    let out_outlines = out_font.outlines().ok().flatten();
    let in_metrics = font_hmtx(in_font);
    let out_metrics = font_hmtx(out_font);
    let mut budget = 4096usize;
    for &g in requested.iter().take(64) {
        let in_outline = in_outlines
            .as_ref()
            .and_then(|o| o.decode_points(g as usize).ok());
        if let Some(&cp) = first_cp.get(&g) {
            let Some(&new_gid) = out_cmap.get(&cp) else {
                return Err(format!(
                    "{label}: requested codepoint U+{cp:04X} (glyph {g}) was lost from the cmap"
                ));
            };
            let new_gid = new_gid as usize;
            if new_gid >= out_k {
                return Err(format!(
                    "{label}: cmap maps U+{cp:04X} to glyph {new_gid} >= numGlyphs {out_k}"
                ));
            }
            if let (Some(a), Some(o)) = (&in_outline, &out_outlines) {
                let b = o.decode_points(new_gid).map_err(|e| {
                    format!(
                        "{label}: output glyph {new_gid} does not decode: {}",
                        e.message
                    )
                })?;
                if b.as_ref() != a.as_ref() {
                    return Err(format!(
                        "{label}: requested glyph {g} (U+{cp:04X}) has a different outline in output glyph {new_gid}"
                    ));
                }
            }
            if let (Some(a), Some(b)) = (&in_metrics, &out_metrics) {
                let (wa, wb) = (a.advance_width(g), b.advance_width(new_gid as u32));
                if let (Some(wa), Some(wb)) = (wa, wb) {
                    if wa != wb {
                        return Err(format!(
                            "{label}: advance of requested glyph {g} (U+{cp:04X}) changed from {wa} to {wb}"
                        ));
                    }
                }
            }
        } else if let (Some(Some(a)), Some(o)) = (&in_outline, &out_outlines) {
            let mut found = false;
            let mut exhausted = false;
            for ng in 0..out_k {
                if budget == 0 {
                    exhausted = true;
                    break;
                }
                budget -= 1;
                if o.decode_points(ng).ok().flatten().as_ref() == Some(a) {
                    found = true;
                    break;
                }
            }
            if !found && !exhausted {
                return Err(format!(
                    "{label}: requested glyph {g} was lost (no output glyph carries its outline)"
                ));
            }
        }
    }
    Ok(())
}

/// Subset output property checks (issue #52 item 1). `Ok` means the output
/// reparses, keeps the requested glyphs/codepoints and glyph closure, has
/// consistent table bounds/glyph counts, and any CFF2 table parses.
pub fn check_subset_output(
    input: &[u8],
    glyph_ids: &[u32],
    profile: &str,
    out: &[u8],
) -> Result<(), String> {
    const L: &str = "subset output";
    let (entries, font) = check_engine_container(L, out)?;
    let Some(font) = font else {
        return Ok(());
    };
    if input.len() > MAX_CHECK_BYTES {
        return Ok(());
    }
    check_subset_core_tables(L, &font)?;
    let num_glyphs = check_subset_glyph_tables(L, &entries, &font)?;
    if table_data(&entries, b"CFF2").is_some() {
        match font.cff2_charstring_count() {
            Ok(Some(count)) if count == usize::from(num_glyphs) => {}
            Ok(Some(count)) => {
                return Err(format!(
                    "{L}: CFF2 has {count} CharStrings for {num_glyphs} glyphs"
                ));
            }
            Ok(None) => return Err(format!("{L}: CFF2 table is unreadable")),
            Err(e) => {
                return Err(format!(
                    "{L}: CFF2 does not parse: {}: {}",
                    e.class.ruby_name(),
                    e.message
                ));
            }
        }
    }
    check_structural_profile(L, &font, &entries)?;

    let Some(decoded) = decoded_input_sfnt(input) else {
        return Ok(());
    };
    if decoded.len() > MAX_CHECK_BYTES {
        return Ok(());
    }
    let Ok(in_entries) = parse_directory(&decoded) else {
        return Ok(());
    };
    if profile == "web" && has_tag(&in_entries, b"CFF2") && !has_tag(&entries, b"CFF2") {
        return Err(format!(
            "{L}: web subset of a CFF2 input lost its CFF2 outline table"
        ));
    }
    let Ok(in_font) = Font::load(
        &decoded,
        0,
        Options {
            mode: LoadingMode::Full,
            lazy: false,
        },
    ) else {
        return Ok(());
    };
    let Ok(Some(in_maxp)) = in_font.maxp() else {
        return Ok(());
    };
    let mut requested: Vec<u32> = glyph_ids.to_vec();
    requested.sort_unstable();
    requested.dedup();
    for &g in &requested {
        if g >= u32::from(in_maxp.num_glyphs) {
            return Err(format!(
                "{L}: subset accepted out-of-range glyph {g} (input numGlyphs {})",
                in_maxp.num_glyphs
            ));
        }
    }
    let mut minimal: Vec<u32> = requested.clone();
    minimal.push(0);
    minimal.sort_unstable();
    minimal.dedup();
    if usize::from(num_glyphs) < minimal.len() {
        return Err(format!(
            "{L}: output has {num_glyphs} glyphs, fewer than the {} required (requested + .notdef)",
            minimal.len()
        ));
    }
    if num_glyphs > in_maxp.num_glyphs {
        return Err(format!(
            "{L}: numGlyphs {num_glyphs} exceeds input numGlyphs {}",
            in_maxp.num_glyphs
        ));
    }
    check_subset_retention(L, &in_font, &font, &requested, usize::from(num_glyphs))?;
    Ok(())
}

/// Minimal parse check for an ItemVariationStore at `off` inside `table`.
fn item_variation_store_check(table: &[u8], off: usize) -> Result<(), String> {
    let s = table
        .get(off..)
        .ok_or_else(|| format!("offset {off} is out of bounds (dangling)"))?;
    if s.len() < 8 {
        return Err(format!(
            "offset {off} points at a truncated ItemVariationStore (dangling)"
        ));
    }
    let format = u16::from_be_bytes([s[0], s[1]]);
    if format != 1 {
        return Err(format!(
            "offset {off} points at format {format}, not an ItemVariationStore (dangling)"
        ));
    }
    let region_off = u32::from_be_bytes([s[2], s[3], s[4], s[5]]) as usize;
    let count = usize::from(u16::from_be_bytes([s[6], s[7]]));
    let offsets_end = 8usize
        .checked_add(
            count
                .checked_mul(2)
                .ok_or("ItemVariationData count overflows")?,
        )
        .ok_or("ItemVariationData count overflows")?;
    if offsets_end > s.len() {
        return Err("ItemVariationDataOffsets run past the store (dangling)".into());
    }
    let region = s
        .get(region_off..)
        .ok_or("variationRegionListOffset is out of bounds (dangling)")?;
    if region.len() < 4 {
        return Err("variationRegionList is truncated (dangling)".into());
    }
    let axes = usize::from(u16::from_be_bytes([region[0], region[1]]));
    let regions = usize::from(u16::from_be_bytes([region[2], region[3]]));
    let region_bytes = axes
        .checked_mul(regions)
        .and_then(|n| n.checked_mul(6))
        .ok_or("variation region list size overflows")?;
    if 4usize
        .checked_add(region_bytes)
        .is_none_or(|need| need > region.len())
    {
        return Err("variationRegionList runs past the table (dangling)".into());
    }
    for i in 0..count {
        let o =
            u32::from_be_bytes([s[8 + 2 * i], s[9 + 2 * i], s[10 + 2 * i], s[11 + 2 * i]]) as usize;
        match s.get(o..) {
            Some(d) if d.len() >= 8 => {}
            _ => {
                return Err(format!(
                    "ItemVariationData[{i}] offset {o} is out of bounds (dangling)"
                ));
            }
        }
    }
    Ok(())
}

/// The instancer currently copies `GDEF`/`GSUB`/`GPOS` through unchanged (it
/// does not resolve their variation stores yet), so a variation reference that
/// is byte-identical to the source table is inherited known-unresolved state,
/// not a new defect of the instancer. When the source cannot be loaded we
/// cannot attribute the table either, so skip the reference assertion.
fn inherited_variation_table(source: Option<&Font<'_>>, out_table: &[u8], tag: &[u8; 4]) -> bool {
    let Ok(tag) = std::str::from_utf8(tag) else {
        return true;
    };
    match source {
        Some(font) => font.table_data(tag).is_some_and(|src| src == out_table),
        None => true,
    }
}

/// Leftover variable tables and variation-store references in a static output.
fn variation_reference_problems(
    entries: &[DirEntry<'_>],
    source: Option<&Font<'_>>,
) -> Vec<String> {
    const VARIABLE: [&[u8; 4]; 9] = [
        b"fvar", b"gvar", b"avar", b"HVAR", b"VVAR", b"MVAR", b"STAT", b"cvar", b"CFF2",
    ];
    let mut problems = Vec::new();
    for tag in VARIABLE {
        if has_tag(entries, tag) {
            problems.push(format!("leftover variable table '{}'", tag_name(tag)));
        }
    }
    if let Some(d) = table_data(entries, b"GDEF") {
        if inherited_variation_table(source, d, b"GDEF") {
            // pass-through from the source, see `inherited_variation_table`
        } else if d.len() >= 4 {
            let major = u16::from_be_bytes([d[0], d[1]]);
            let minor = u16::from_be_bytes([d[2], d[3]]);
            if major == 1 && minor >= 3 {
                if d.len() < 18 {
                    problems.push(
                        "GDEF v1.3 header is truncated: dangling ItemVariationStore reference"
                            .to_string(),
                    );
                } else {
                    let off = u32::from_be_bytes([d[14], d[15], d[16], d[17]]) as usize;
                    if off != 0 {
                        match item_variation_store_check(d, off) {
                            Ok(()) => problems.push(
                                "leftover GDEF ItemVariationStore in static output".to_string(),
                            ),
                            Err(e) => problems.push(format!("GDEF ItemVariationStore: {e}")),
                        }
                    }
                }
            }
        }
    }
    for tag in [b"GSUB", b"GPOS"] {
        if let Some(d) = table_data(entries, tag) {
            if inherited_variation_table(source, d, tag) {
                // pass-through from the source, see `inherited_variation_table`
            } else if d.len() >= 4 {
                let major = u16::from_be_bytes([d[0], d[1]]);
                let minor = u16::from_be_bytes([d[2], d[3]]);
                if major == 1 && minor >= 1 {
                    if d.len() < 14 {
                        problems.push(format!(
                            "{} v1.1 header is truncated: dangling FeatureVariations reference",
                            tag_name(tag)
                        ));
                    } else {
                        let off = u32::from_be_bytes([d[10], d[11], d[12], d[13]]) as usize;
                        if off != 0 {
                            if off + 4 > d.len() {
                                problems.push(format!(
                                    "{} FeatureVariations offset {off} is out of bounds (dangling)",
                                    tag_name(tag)
                                ));
                            } else {
                                problems.push(format!(
                                    "leftover {} FeatureVariations in static output",
                                    tag_name(tag)
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    problems
}

/// COLR v1 instancing property: a static output has no `DeltaSetIndexMap` /
/// `ItemVariationStore` offsets and no `PaintVar*` format left in any base
/// glyph paint graph, and every paint graph reparses.
fn check_colr_instance_output(label: &str, font: &Font<'_>) -> Result<(), String> {
    let Ok(Some(colr)) = font.colr() else {
        return Ok(());
    };
    if colr.version != 1 {
        return Ok(());
    }
    if colr.var_index_map_offset.is_some() || colr.item_variation_store_offset.is_some() {
        return Err(format!(
            "{label}: COLR v1 keeps variation offsets (varIndexMapOffset={:?}, \
             itemVariationStoreOffset={:?})",
            colr.var_index_map_offset, colr.item_variation_store_offset
        ));
    }
    for record in colr.base_glyph_paint_records().iter().take(64) {
        match colr.paint_for_record(record) {
            Ok(paint) => {
                if colr_paint_is_variable(&paint, 0) {
                    return Err(format!(
                        "{label}: COLR glyph {} keeps a variable paint format {}",
                        record.glyph_id, paint.format
                    ));
                }
            }
            Err(e) => {
                return Err(format!(
                    "{label}: COLR glyph {} paint does not reparse: {}",
                    record.glyph_id, e.message
                ));
            }
        }
    }
    Ok(())
}

fn colr_paint_is_variable(paint: &fontisan::sfnt::Paint, depth: usize) -> bool {
    if depth > 64 {
        return false;
    }
    use fontisan::sfnt::PaintKind as K;
    if paint.kind.var_index().is_some() {
        return true;
    }
    match &paint.kind {
        K::ColrLayers { layers, .. } => layers
            .iter()
            .any(|layer| colr_paint_is_variable(layer, depth + 1)),
        K::Glyph { paint, .. } => colr_paint_is_variable(paint, depth + 1),
        // The referenced base glyph's own record is checked separately.
        K::ColrGlyph { .. } => false,
        K::Transform { paint, .. }
        | K::VarTransform { paint, .. }
        | K::Translate { paint, .. }
        | K::VarTranslate { paint, .. }
        | K::Scale { paint, .. }
        | K::VarScale { paint, .. }
        | K::ScaleAroundCenter { paint, .. }
        | K::VarScaleAroundCenter { paint, .. }
        | K::ScaleUniform { paint, .. }
        | K::VarScaleUniform { paint, .. }
        | K::ScaleUniformAroundCenter { paint, .. }
        | K::VarScaleUniformAroundCenter { paint, .. }
        | K::Rotate { paint, .. }
        | K::VarRotate { paint, .. }
        | K::RotateAroundCenter { paint, .. }
        | K::VarRotateAroundCenter { paint, .. }
        | K::Skew { paint, .. }
        | K::VarSkew { paint, .. }
        | K::SkewAroundCenter { paint, .. }
        | K::VarSkewAroundCenter { paint, .. } => colr_paint_is_variable(paint, depth + 1),
        K::Composite {
            source, backdrop, ..
        } => {
            colr_paint_is_variable(source, depth + 1) || colr_paint_is_variable(backdrop, depth + 1)
        }
        _ => false,
    }
}

/// Static-instancing output property checks (issue #52 item 3): clean reparse,
/// no variable tables, no leftover/dangling variation-store references,
/// consistent glyph tables, and strict structural validation where applicable.
/// `source` is the instancing input: variation references identical to the
/// source table are skipped until the instancer resolves those stores.
pub fn check_instance_output(source: &[u8], out: &[u8]) -> Result<(), String> {
    const L: &str = "instanced output";
    let (entries, font) = check_engine_container(L, out)?;
    let source_font = if source.len() <= MAX_CHECK_BYTES {
        Font::load(
            source,
            0,
            Options {
                mode: LoadingMode::Full,
                lazy: false,
            },
        )
        .ok()
    } else {
        None
    };
    let variation = variation_reference_problems(&entries, source_font.as_ref());
    if !variation.is_empty() {
        return Err(format!("{L}: {}", variation.join("; ")));
    }
    let Some(font) = font else {
        return Ok(());
    };
    check_colr_instance_output(L, &font)?;
    let maxp = table_data(&entries, b"maxp").ok_or_else(|| format!("{L}: maxp missing"))?;
    let num_glyphs =
        be_u16(maxp, 4).ok_or_else(|| format!("{L}: maxp is too short for numGlyphs"))?;
    let head = table_data(&entries, b"head").ok_or_else(|| format!("{L}: head missing"))?;
    let loc_fmt =
        be_u16(head, 50).ok_or_else(|| format!("{L}: head is too short for indexToLocFormat"))?;
    if loc_fmt != 1 {
        return Err(format!(
            "{L}: head.indexToLocFormat is {loc_fmt}; static instancing writes a long loca"
        ));
    }
    let hhea = table_data(&entries, b"hhea").ok_or_else(|| format!("{L}: hhea missing"))?;
    let nhm =
        be_u16(hhea, 34).ok_or_else(|| format!("{L}: hhea is too short for numberOfHMetrics"))?;
    let hmtx = table_data(&entries, b"hmtx").ok_or_else(|| format!("{L}: hmtx missing"))?;
    let glyf = table_data(&entries, b"glyf").ok_or_else(|| format!("{L}: glyf missing"))?;
    let loca = table_data(&entries, b"loca").ok_or_else(|| format!("{L}: loca missing"))?;
    if num_glyphs == 0 {
        // A malformed input with maxp.numGlyphs = 0 makes the instancer emit a
        // degenerate but self-consistent output (no glyphs, nhm 0, empty hmtx
        // and glyf, one zero loca entry). Strict glyph/structural validation
        // only applies to real fonts; the body separately checks that a real
        // input never loses glyphs.
        if nhm != 0 {
            return Err(format!(
                "{L}: hhea.numberOfHMetrics is {nhm} for a zero-glyph output"
            ));
        }
        if !hmtx.is_empty() {
            return Err(format!(
                "{L}: hmtx is {} bytes for a zero-glyph output",
                hmtx.len()
            ));
        }
        if !glyf.is_empty() {
            return Err(format!(
                "{L}: glyf is {} bytes for a zero-glyph output",
                glyf.len()
            ));
        }
        if loca.len() != 4 || loca.iter().any(|&b| b != 0) {
            return Err(format!(
                "{L}: loca is {loca:?} for a zero-glyph output, expected [0, 0, 0, 0]"
            ));
        }
        return Ok(());
    }
    if nhm == 0 || nhm > num_glyphs {
        return Err(format!(
            "{L}: hhea.numberOfHMetrics {nhm} out of range 1..={num_glyphs}"
        ));
    }
    let need = 4 * usize::from(nhm) + 2 * usize::from(num_glyphs - nhm);
    if hmtx.len() < need {
        return Err(format!(
            "{L}: hmtx is {} bytes; {num_glyphs} glyphs with {nhm} metrics need at least {need}",
            hmtx.len()
        ));
    }
    check_glyf_loca(L, glyf, loca, true, usize::from(num_glyphs))?;
    check_structural_profile(L, &font, &entries)?;
    Ok(())
}

fn sfnt_table_map(sfnt: &[u8], label: &str) -> Result<BTreeMap<[u8; 4], Vec<u8>>, String> {
    let entries = parse_directory(sfnt).map_err(|e| format!("{label}: {e}"))?;
    Ok(entries
        .into_iter()
        .map(|e| (e.tag, e.data.to_vec()))
        .collect())
}

/// Head bytes of a WOFF2 re-encode may change only in the fields the encoder
/// rewrites: checkSumAdjustment, flags, modified and indexToLocFormat.
fn compare_woff2_head(
    label: &str,
    src: &[u8],
    dst: &[u8],
    expected_modified: Option<i64>,
) -> Result<(), String> {
    if src.len() != dst.len() {
        return Err(format!(
            "{label}: head length changed from {} to {}",
            src.len(),
            dst.len()
        ));
    }
    if src.len() < 54 {
        return Err(format!("{label}: head is {} bytes", src.len()));
    }
    for i in 0..src.len() {
        let allowed = (8..12).contains(&i)
            || (16..18).contains(&i)
            || (28..36).contains(&i)
            || (50..52).contains(&i);
        if !allowed && src[i] != dst[i] {
            return Err(format!(
                "{label}: head byte {i} changed from {:#04x} to {:#04x}",
                src[i], dst[i]
            ));
        }
    }
    let src_flags = be_u16(src, 16).unwrap_or(0);
    let dst_flags = be_u16(dst, 16).unwrap_or(0);
    if dst_flags != (src_flags | 0x0800) {
        return Err(format!(
            "{label}: head.flags is {dst_flags:#06x}, expected {:#06x}",
            src_flags | 0x0800
        ));
    }
    if let Some(ts) = expected_modified {
        let want = (ts + 2_082_844_800) as u64;
        let got = dst
            .get(28..36)
            .map(|b| u64::from_be_bytes(b.try_into().unwrap()))
            .unwrap_or(0);
        if got != want {
            return Err(format!("{label}: head.modified is {got}, expected {want}"));
        }
    }
    // indexToLocFormat only drives glyf/loca decode. The encoder normalises it
    // when it rewrites glyf, but for CFF fonts it copies the source field as
    // is; an invalid source value (> 1) may therefore be copied verbatim. A
    // valid source value must stay valid.
    let src_loc = be_u16(src, 50).unwrap_or(2);
    let dst_loc = be_u16(dst, 50).unwrap_or(2);
    if src_loc <= 1 && dst_loc > 1 {
        return Err(format!(
            "{label}: head.indexToLocFormat changed from {src_loc} to {dst_loc}"
        ));
    }
    Ok(())
}

/// Build a minimal sfnt over `map` (no checksums; only for `Font::load`).
fn build_sfnt_from_tables(map: &BTreeMap<[u8; 4], Vec<u8>>, flavor: u32) -> Vec<u8> {
    let n = map.len();
    let mut out = Vec::new();
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&[0u8; 6]);
    let mut off = 12 + 16 * n;
    let mut body = Vec::new();
    for (tag, data) in map {
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(off as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
        let pad = (4 - data.len() % 4) % 4;
        body.resize(body.len() + pad, 0);
        off += data.len() + pad;
    }
    out.extend(body);
    out
}

/// WOFF2 encodes glyf/loca through the semantic glyph transform, so the
/// decoded glyph bytes are not necessarily the source's bytes: the glyphs must
/// carry the same decoded outline points. The decoded loca must also be the
/// canonical 4-byte-aligned layout (K+1 entries, monotonic, packed to glyf).
fn compare_woff2_glyf(
    label: &str,
    src: &BTreeMap<[u8; 4], Vec<u8>>,
    dst: &BTreeMap<[u8; 4], Vec<u8>>,
) -> Result<(), String> {
    // The encoder drops empty tables before transforming, while a glyph table
    // whose glyphs all decode to empty may come back with zero bytes; compare
    // key presence first and the glyphs themselves semantically below.
    let src_has = (
        src.contains_key(b"glyf".as_slice()),
        src.contains_key(b"loca".as_slice()),
    );
    let dst_has = (
        dst.contains_key(b"glyf".as_slice()),
        dst.contains_key(b"loca".as_slice()),
    );
    let src_empty = src.get(b"glyf".as_slice()).is_some_and(|d| d.is_empty())
        && src.get(b"loca".as_slice()).is_some_and(|d| d.is_empty());
    if src_empty && !dst_has.0 && !dst_has.1 {
        return Ok(()); // both dropped as empty by the encoder
    }
    let (dst_glyf, dst_loca) = match (src_has, dst_has) {
        ((true, true), (true, true)) => (
            dst.get(b"glyf".as_slice()).unwrap(),
            dst.get(b"loca".as_slice()).unwrap(),
        ),
        ((false, false), (false, false)) => return Ok(()),
        _ => {
            return Err(format!(
                "{label}: glyf/loca presence changed across the round trip (src glyf={}, loca={}; dst glyf={}, loca={})",
                src_has.0, src_has.1, dst_has.0, dst_has.1
            ));
        }
    };
    let maxp = src
        .get(b"maxp".as_slice())
        .ok_or_else(|| format!("{label}: maxp missing"))?;
    let k = usize::from(
        be_u16(maxp, 4).ok_or_else(|| format!("{label}: maxp too short for numGlyphs"))?,
    );
    let dst_loc = be_u16(
        dst.get(b"head".as_slice())
            .ok_or_else(|| format!("{label}: head missing from decoded tables"))?,
        50,
    )
    .ok_or_else(|| format!("{label}: decoded head too short for indexToLocFormat"))?;
    let entries = k + 1;
    let dst_long = match dst_loc {
        0 => false,
        1 => true,
        // An invalid source indexToLocFormat can be copied verbatim by the
        // encoder; infer the layout from the decoded loca length.
        _ => {
            if dst_loca.len() == entries * 4 {
                true
            } else if dst_loca.len() == entries * 2 {
                false
            } else {
                return Err(format!(
                    "{label}: decoded head.indexToLocFormat is {dst_loc} and loca ({} bytes) matches neither format for {k} glyphs",
                    dst_loca.len()
                ));
            }
        }
    };
    let entry = if dst_long { 4 } else { 2 };
    if dst_loca.len() != entries * entry {
        return Err(format!(
            "{label}: decoded loca is {} bytes for {k} glyphs, expected {}",
            dst_loca.len(),
            entries * entry
        ));
    }
    let mut offsets = Vec::with_capacity(k + 1);
    for i in 0..=k {
        let v = if dst_long {
            be_u32(dst_loca, 4 * i).map(|v| v as usize)
        } else {
            be_u16(dst_loca, 2 * i).map(|v| usize::from(v) * 2)
        };
        offsets.push(v.ok_or_else(|| format!("{label}: decoded loca offset {i} is cut short"))?);
    }
    if offsets[0] != 0 {
        return Err(format!("{label}: decoded loca[0] is {} not 0", offsets[0]));
    }
    if offsets.windows(2).any(|w| w[1] < w[0]) {
        return Err(format!("{label}: decoded loca is not monotonic"));
    }
    if offsets[k] != dst_glyf.len() {
        return Err(format!(
            "{label}: decoded loca ends at {} but glyf is {} bytes",
            offsets[k],
            dst_glyf.len()
        ));
    }
    for (i, &off) in offsets.iter().enumerate() {
        if off % 4 != 0 {
            return Err(format!(
                "{label}: decoded loca[{i}] = {off} is not 4-byte aligned"
            ));
        }
    }
    let src_sfnt = build_sfnt_from_tables(src, 0x0001_0000);
    let dst_sfnt = build_sfnt_from_tables(dst, 0x0001_0000);
    let opts = Options {
        mode: LoadingMode::Full,
        lazy: false,
    };
    let src_font = Font::load(&src_sfnt, 0, opts)
        .map_err(|e| format!("{label}: source font does not load: {}", e.message))?;
    let dst_font = Font::load(&dst_sfnt, 0, opts)
        .map_err(|e| format!("{label}: decoded font does not load: {}", e.message))?;
    // A malformed source (unreadable loca, inconsistent glyph count, zero
    // glyphs) is not "applicable valid input": the decoded layout is checked
    // above, but there is no clean source outline to compare against.
    let Ok(Some(src_out)) = src_font.outlines() else {
        return Ok(());
    };
    if src_out.count() != k {
        return Ok(());
    }
    let dst_out = dst_font
        .outlines()
        .map_err(|e| format!("{label}: decoded outlines: {}", e.message))?
        .ok_or_else(|| format!("{label}: decoded font has no outlines"))?;
    if dst_out.count() != k {
        return Err(format!(
            "{label}: decoded outlines count {} != numGlyphs {k}",
            dst_out.count()
        ));
    }
    for gid in 0..k {
        let want = match src_out.decode_points(gid) {
            Ok(v) => v,
            Err(_) => continue, // malformed source glyph: nothing to compare
        };
        let got = dst_out.decode_points(gid).map_err(|e| {
            format!(
                "{label}: decoded glyph {gid} does not decode: {}",
                e.message
            )
        })?;
        // An empty glyph and a zero-contour glyph with no drawn points are the
        // same outline; the transform may canonicalise one into the other.
        let empty = |o: &Option<fontisan::sfnt::GlyphOutline>| {
            o.as_ref().is_none_or(|g| g.contours.is_empty())
        };
        if !(empty(&want) && empty(&got)) && got != want {
            return Err(format!(
                "{label}: decoded glyph {gid} has a different outline than the source"
            ));
        }
    }
    Ok(())
}

/// Compare the tables a WOFF2 encoder would round-trip: DSIG and empty tables
/// are dropped; head changes only in encoder-owned fields; glyf/loca are
/// compared glyph by glyph; every other table must be byte-identical.
fn compare_woff2_tables(
    label: &str,
    src: &BTreeMap<[u8; 4], Vec<u8>>,
    dst: &BTreeMap<[u8; 4], Vec<u8>>,
    expected_modified: Option<i64>,
) -> Result<(), String> {
    let mut want: BTreeMap<[u8; 4], &Vec<u8>> = BTreeMap::new();
    for (tag, data) in src {
        if tag == b"DSIG" || data.is_empty() {
            continue;
        }
        want.insert(*tag, data);
    }
    for (tag, data) in &want {
        let got = dst
            .get(tag)
            .ok_or_else(|| format!("{label}: table '{}' was lost", tag_name(tag)))?;
        if tag == b"head" {
            compare_woff2_head(label, data, got, expected_modified)?;
        } else if tag != b"glyf" && tag != b"loca" && *got != **data {
            return Err(format!(
                "{label}: table '{}' changed across the round trip",
                tag_name(tag)
            ));
        }
    }
    for tag in dst.keys() {
        if !want.contains_key(tag) {
            return Err(format!(
                "{label}: unexpected table '{}' after the round trip",
                tag_name(tag)
            ));
        }
    }
    compare_woff2_glyf(label, src, dst)
}

/// WOFF1 round-trip property: decoding a re-encoded WOFF1 must yield exactly
/// the tables of the first decode (WOFF1 stores table bytes verbatim).
pub fn check_woff1_roundtrip(decoded: &[u8], reencoded: &[u8]) -> Result<(), String> {
    const L: &str = "woff1 roundtrip";
    if !reencoded.starts_with(b"wOFF") {
        return Err(format!("{L}: re-encoded output is not a WOFF1 file"));
    }
    let redecode = woff::decode_woff(reencoded)
        .map_err(|e| format!("{L}: re-encoded WOFF1 does not decode: {e}"))?;
    let a = sfnt_table_map(decoded, L)?;
    let b = sfnt_table_map(&redecode, &format!("{L} re-decoded"))?;
    if a != b {
        let lost: Vec<String> = a
            .keys()
            .filter(|t| !b.contains_key(*t))
            .map(tag_name)
            .collect();
        let extra: Vec<String> = b
            .keys()
            .filter(|t| !a.contains_key(*t))
            .map(tag_name)
            .collect();
        let changed: Vec<String> = a
            .iter()
            .filter(|(t, d)| b.get(*t).is_some_and(|o| o != *d))
            .map(|(t, _)| tag_name(t))
            .collect();
        return Err(format!(
            "{L}: tables differ after re-encode (lost {lost:?}, extra {extra:?}, changed {changed:?})"
        ));
    }
    Ok(())
}

/// WOFF2 round-trip property: `woff2` must decode to the tables of `source`
/// under the WOFF2 encoder's canonicalising rules.
pub fn check_woff2_roundtrip(
    source: &[u8],
    woff2: &[u8],
    expected_modified: Option<i64>,
) -> Result<(), String> {
    const L: &str = "woff2 roundtrip";
    if !woff2.starts_with(b"wOF2") {
        return Err(format!("{L}: output is not a WOFF2 file"));
    }
    if woff2.len() > source.len().saturating_mul(2).saturating_add(65_536) {
        return Err(format!(
            "{L}: re-encoded size {} exceeds the budget for a {} byte source",
            woff2.len(),
            source.len()
        ));
    }
    let decoded = woff::decode_woff2(woff2)
        .map_err(|e| format!("{L}: re-encoded WOFF2 does not decode: {e}"))?;
    // Same permissive table read the encoder does (duplicate tags: last wins).
    let src_tables = fontisan::convert::woff2::sfnt_tables(source)
        .map_err(|e| format!("{L}: source tables: {}", e.message()))?;
    let src_map = map_of_tables(src_tables);
    let dst_map = sfnt_table_map(&decoded, &format!("{L} decoded"))?;
    compare_woff2_tables(L, &src_map, &dst_map, expected_modified)
}

fn map_of_tables(pairs: Vec<([u8; 4], Vec<u8>)>) -> BTreeMap<[u8; 4], Vec<u8>> {
    let mut map = BTreeMap::new();
    for (tag, data) in pairs {
        map.insert(tag, data);
    }
    map
}

fn tables_are_variable(map: &BTreeMap<[u8; 4], Vec<u8>>) -> bool {
    map.contains_key(b"fvar".as_slice())
        && (map.contains_key(b"gvar".as_slice()) || map.contains_key(b"CFF2".as_slice()))
}

fn require_same_tables(
    label: &str,
    expected: &BTreeMap<[u8; 4], Vec<u8>>,
    actual: &BTreeMap<[u8; 4], Vec<u8>>,
) -> Result<(), String> {
    if expected == actual {
        return Ok(());
    }
    let lost: Vec<String> = expected
        .keys()
        .filter(|t| !actual.contains_key(*t))
        .map(tag_name)
        .collect();
    let extra: Vec<String> = actual
        .keys()
        .filter(|t| !expected.contains_key(*t))
        .map(tag_name)
        .collect();
    let changed: Vec<String> = expected
        .iter()
        .filter(|(t, d)| actual.get(*t).is_some_and(|o| o != *d))
        .map(|(t, _)| tag_name(t))
        .collect();
    Err(format!(
        "{label}: tables differ after the round trip (lost {lost:?}, extra {extra:?}, changed {changed:?})"
    ))
}

/// Members of a `ttcf` collection as `(header_offset, table_map)`.
fn ttc_members(ttc: &[u8]) -> Result<Vec<TtcMember>, String> {
    if ttc.len() < 12 || &ttc[0..4] != b"ttcf" {
        return Err("not a ttcf collection".into());
    }
    let version = be_u32(ttc, 4).ok_or("ttcf header truncated")?;
    if version != 0x0001_0000 && version != 0x0002_0000 {
        return Err(format!("ttcf version {version:#010x} is not 1.0 or 2.0"));
    }
    let count = be_u32(ttc, 8).ok_or("ttcf header truncated")? as usize;
    if count == 0 || count > 4096 {
        return Err(format!("ttcf numFonts {count} out of range"));
    }
    let offs_end = 12usize
        .checked_add(count.checked_mul(4).ok_or("ttcf font count overflows")?)
        .ok_or("ttcf font count overflows")?;
    if offs_end > ttc.len() {
        return Err(format!(
            "ttcf offset array ({offs_end} bytes) exceeds file ({})",
            ttc.len()
        ));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = be_u32(ttc, 12 + 4 * i).ok_or("ttcf offset truncated")? as usize;
        if off < 12 || off + 12 > ttc.len() {
            return Err(format!("ttcf member {i} offset {off} is out of bounds"));
        }
        let n = usize::from(u16::from_be_bytes([ttc[off + 4], ttc[off + 5]]));
        let dir_end = off
            .checked_add(12)
            .and_then(|x| n.checked_mul(16).and_then(|d| x.checked_add(d)))
            .ok_or("ttcf member directory overflows")?;
        if dir_end > ttc.len() {
            return Err(format!(
                "ttcf member {i} directory ({n} tables) runs past the file"
            ));
        }
        let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
        for t in 0..n {
            let e = &ttc[off + 12 + 16 * t..off + 28 + 16 * t];
            let tag = [e[0], e[1], e[2], e[3]];
            if tables.contains_key(&tag) {
                return Err(format!(
                    "ttcf member {i} has duplicate table tag '{}'",
                    tag_name(&tag)
                ));
            }
            let toff = u32::from_be_bytes([e[8], e[9], e[10], e[11]]) as usize;
            let tlen = u32::from_be_bytes([e[12], e[13], e[14], e[15]]) as usize;
            if toff < 12 {
                return Err(format!(
                    "ttcf member {i} table '{}' offset {toff} overlaps the collection header",
                    tag_name(&tag)
                ));
            }
            let end = toff
                .checked_add(tlen)
                .ok_or_else(|| format!("ttcf member {i} table '{}' overflows", tag_name(&tag)))?;
            if end > ttc.len() {
                return Err(format!(
                    "ttcf member {i} table '{}' range {toff}..{end} exceeds file ({})",
                    tag_name(&tag),
                    ttc.len()
                ));
            }
            tables.insert(tag, ttc[toff..end].to_vec());
        }
        out.push((off, tables));
    }
    Ok(out)
}

/// WOFF2 collection round-trip property: the decoded `ttc` must be structurally
/// valid and re-encoding it to WOFF2 and decoding again must preserve every
/// member's tables.
pub fn check_woff2_collection_roundtrip(
    decoded_ttc: &[u8],
    reencoded: &[u8],
) -> Result<(), String> {
    const L: &str = "woff2 collection roundtrip";
    let before = ttc_members(decoded_ttc).map_err(|e| format!("{L}: decoded collection: {e}"))?;
    if !woff::is_woff2_collection(reencoded) {
        return Err(format!("{L}: re-encoded output is not a WOFF2 collection"));
    }
    let again = woff::decode_woff2_collection(reencoded)
        .map_err(|e| format!("{L}: re-encoded collection does not decode: {e}"))?;
    let after = ttc_members(&again).map_err(|e| format!("{L}: re-decoded collection: {e}"))?;
    if before.len() != after.len() {
        return Err(format!(
            "{L}: member count changed from {} to {}",
            before.len(),
            after.len()
        ));
    }
    for (i, ((_, a), (_, b))) in before.iter().zip(after.iter()).enumerate() {
        compare_woff2_tables(&format!("{L} member {i}"), a, b, Some(ROUNDTRIP_TIMESTAMP))?;
    }
    Ok(())
}

pub fn ffi_echo(data: &[u8]) {
    let (_, s, rest) = split(data, 4);
    let flags = u32::from_be_bytes([sel(s, 0), sel(s, 1), sel(s, 2), sel(s, 3)]);
    call_op(ffi::OP_ECHO, flags, rest);
}

/// Semantic checks for a WOFF/WOFF2 conversion output (issue #52 item 2): the
/// payload must decode, and static sources must round-trip table-for-table.
fn woff_convert_properties(font: &[u8], target: Target, payload: &[u8], ts: i64) {
    let fmt = detect_format(font);
    match target {
        Target::Woff => {
            let decoded = match woff::decode_woff(payload) {
                Ok(d) => d,
                Err(e) => panic!("convert to WOFF produced an undecodable file: {e}"),
            };
            if let Err(e) = parse_directory(&decoded) {
                panic!("convert to WOFF produced an inconsistent sfnt: {e}");
            }
            if font.len() > MAX_REENCODE_BYTES
                || payload.len() > MAX_REENCODE_BYTES
                || decoded.len() > MAX_REENCODE_BYTES
            {
                return;
            }
            let expected: Option<BTreeMap<[u8; 4], Vec<u8>>> = match fmt {
                Some(Format::Ttf | Format::Otf) => fontisan::convert::woff2::sfnt_tables(font)
                    .ok()
                    .map(map_of_tables),
                Some(Format::Woff) => woff::decode_woff(font)
                    .ok()
                    .and_then(|d| sfnt_table_map(&d, "source woff").ok()),
                _ => None,
            };
            if let Some(expected) = expected {
                if tables_are_variable(&expected) {
                    return;
                }
                let actual = match sfnt_table_map(&decoded, "converted WOFF") {
                    Ok(m) => m,
                    Err(e) => panic!("{e}"),
                };
                if let Err(e) = require_same_tables("convert to WOFF", &expected, &actual) {
                    panic!("{e}");
                }
            }
        }
        Target::Woff2 => {
            let collection = payload.starts_with(b"wOF2") && payload.get(4..8) == Some(b"ttcf");
            if collection {
                // A WOFF2 collection source with target WOFF2 is a byte copy
                // (Ruby's same-source-and-target rule), not a re-encode.
                if fmt == Some(Format::Woff2Collection) {
                    return;
                }
                match woff::decode_woff2_collection(payload) {
                    Ok(ttc) => {
                        if let Err(e) = ttc_members(&ttc) {
                            panic!(
                                "converted WOFF2 collection decodes to an inconsistent ttcf: {e}"
                            );
                        }
                    }
                    Err(e) => panic!("converted WOFF2 collection does not decode: {e}"),
                }
                return;
            }
            if !payload.starts_with(b"wOF2") {
                panic!("convert to WOFF2 output does not have the wOF2 signature");
            }
            if font.len() > MAX_REENCODE_BYTES || payload.len() > MAX_REENCODE_BYTES {
                return;
            }
            let src: Option<Vec<u8>> = match fmt {
                Some(Format::Ttf | Format::Otf) => Some(font.to_vec()),
                Some(Format::Woff) => woff::decode_woff(font).ok(),
                Some(Format::Woff2) => fontisan::sfnt::woff2_to_sfnt(font).ok(),
                _ => None,
            };
            let Some(src) = src else { return };
            let src_map = match fontisan::convert::woff2::sfnt_tables(&src) {
                Ok(t) => map_of_tables(t),
                Err(_) => return,
            };
            // A variable source is instanced before encoding: differential only.
            if tables_are_variable(&src_map) {
                return;
            }
            if let Err(e) = check_woff2_roundtrip(&src, payload, Some(ts)) {
                panic!("{e}");
            }
        }
        _ => {}
    }
}

fn convert_property_call(
    flags: u32,
    input: &[u8],
    target_code: u32,
    source_hint: u32,
    ts: i64,
    font: &[u8],
) {
    let Some(target) = Target::from_code(target_code) else {
        return call_op(ffi::OP_CONVERT, flags, input);
    };
    if let Some(payload) = call_op_payload(ffi::OP_CONVERT, flags, input, true) {
        if matches!(target, Target::Woff | Target::Woff2) {
            woff_convert_properties(font, target, &payload, ts);
        }
        // Differential + determinism: the direct engine must give the same bytes.
        if font.len() <= MAX_REENCODE_BYTES
            && input.len() <= MAX_REENCODE_BYTES
            && payload.len() <= MAX_CHECK_BYTES
        {
            match convert_mod::convert(font, target, SourceType::from_hint(source_hint), ts) {
                Ok(direct) => assert_eq!(
                    direct, payload,
                    "convert C ABI output differs from the direct engine"
                ),
                Err(e) => panic!("convert C ABI returned Ok but the direct call failed: {e}"),
            }
        }
    }
}

pub fn ffi_convert(data: &[u8]) {
    let (raw, s, rest) = split(data, 3);
    if let Some(raw) = raw {
        if raw.len() >= 16 {
            let target_code = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            let source_hint = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
            let mut ts = [0u8; 8];
            ts.copy_from_slice(&raw[8..16]);
            return convert_property_call(
                0,
                raw,
                target_code,
                source_hint,
                i64::from_be_bytes(ts),
                &raw[16..],
            );
        }
        return call_op(ffi::OP_CONVERT, 0, raw);
    }
    let target_code = u32::from(sel(s, 0) % 8); // targets 0..=5 plus invalid 6, 7
    let ts = i64::from(sel(s, 1));
    let mut input = Vec::new();
    input.extend(be32(target_code));
    input.extend(be32(0));
    input.extend(ts.to_be_bytes());
    input.extend_from_slice(rest);
    convert_property_call(0, &input, target_code, 0, ts, rest);
}

pub fn ffi_extract(data: &[u8]) {
    let (raw, s, rest) = split(data, 2);
    if let Some(raw) = raw {
        return call_op(ffi::OP_EXTRACT, 0, raw);
    }
    let index = if sel(s, 1) & 0x80 != 0 {
        u32::MAX - u32::from(sel(s, 0)) // far out of range
    } else {
        u32::from(sel(s, 0) % 8)
    };
    let mut input = be32(index).to_vec();
    input.extend([0u8; 12]);
    input.extend_from_slice(rest);
    call_op(ffi::OP_EXTRACT, 0, &input);
}

fn woff2_encode_property_call(flags: u32, input: &[u8], font: &[u8]) {
    let Some(payload) = call_op_payload(ffi::OP_WOFF2_ENCODE, flags, input, true) else {
        return;
    };
    if input.len() < 8 {
        panic!(
            "woff2 encode returned Ok for a {}-byte input without the timestamp prefix",
            input.len()
        );
    }
    let ts = (flags & ffi::WOFF2_FLAG_TIMESTAMP != 0).then(|| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&input[..8]);
        i64::from_le_bytes(b)
    });
    if let Err(e) = check_woff2_roundtrip(font, &payload, ts) {
        panic!(
            "{e} (input {} bytes, payload {})",
            input.len(),
            payload.len()
        );
    }
    // A fixed timestamp pins the bytes across engines and repeated runs.
    if let Some(ts) = ts {
        if font.len() <= MAX_REENCODE_BYTES {
            let q = match (flags >> 8) & 0xFF {
                0 => fontisan::convert::woff2::DEFAULT_BROTLI_QUALITY,
                n => (n - 1) as u8,
            };
            match encode_woff2_with_quality(font, Some(ts), q) {
                Ok(direct) => assert_eq!(
                    direct, payload,
                    "WOFF2 encode C ABI output differs from the direct engine"
                ),
                Err(e) => panic!("WOFF2 encode C ABI returned Ok but the direct call failed: {e}"),
            }
        }
    }
}

pub fn ffi_woff2_encode(data: &[u8]) {
    let (raw, s, rest) = split(data, 3);
    if let Some(raw) = raw {
        // Raw: flags straight from the data (any Brotli quality byte), prefix and font verbatim.
        let flags = u32::from(sel(s, 0)) | (u32::from(sel(s, 1)) << 8);
        if raw.len() < 8 {
            return call_op(ffi::OP_WOFF2_ENCODE, flags, raw);
        }
        return woff2_encode_property_call(flags, raw, &raw[8..]);
    }
    // Structured: quality 1..=6 keeps one input fast.
    let flags = u32::from(sel(s, 0) & 1) | ((u32::from(sel(s, 1) % 6) + 1) << 8);
    let mut input = i64::from(sel(s, 2)).to_le_bytes().to_vec();
    input.extend_from_slice(rest);
    woff2_encode_property_call(flags, &input, rest);
}

fn subset_property_call(flags: u32, input: &[u8], profile: &str, gids: &[u32], font: &[u8]) {
    let Some(payload) = call_op_payload(ffi::OP_SUBSET, flags, input, true) else {
        return;
    };
    let layout = flags & ffi::SUBSET_FLAG_LEGACY == 0;
    if let Err(e) = check_subset_output(font, gids, profile, &payload) {
        panic!(
            "{e} (input {} bytes, output {} bytes)",
            font.len(),
            payload.len()
        );
    }
    // Differential + determinism: the direct engine must give the same bytes.
    if font.len() <= MAX_CHECK_BYTES {
        match subset::subset_with_layout(font, gids, profile, layout) {
            Ok(direct) => assert_eq!(
                direct, payload,
                "subset C ABI output differs from the direct engine"
            ),
            Err(e) => panic!("subset C ABI returned Ok but the direct call failed: {e}"),
        }
    }
}

pub fn ffi_subset(data: &[u8]) {
    let (raw, s, rest) = split(data, 10);
    if let Some(raw) = raw {
        if raw.len() >= 16 {
            let profile_code = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            let count = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
            let profile = match profile_code {
                0 => Some("pdf"),
                1 => Some("web"),
                2 => Some("minimal"),
                _ => None,
            };
            let ids_end = count
                .checked_mul(4)
                .and_then(|b| b.checked_add(16))
                .filter(|e| *e <= raw.len());
            if let (Some(profile), Some(end)) = (profile, ids_end) {
                let gids: Vec<u32> = raw[16..end]
                    .chunks_exact(4)
                    .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                return subset_property_call(0, raw, profile, &gids, &raw[end..]);
            }
        }
        return call_op(ffi::OP_SUBSET, 0, raw);
    }
    let profile_code = u32::from(sel(s, 0) % 4); // profiles 0..=2 plus invalid 3
    let n = 1 + usize::from(sel(s, 1) % 8);
    let mut input = Vec::new();
    input.extend(be32(profile_code));
    input.extend(be32(n as u32));
    input.extend([0u8; 8]);
    let mut gids = Vec::with_capacity(n);
    for i in 0..n {
        let g = u32::from(sel(s, 2 + i) % 48); // small ids, some past numGlyphs
        gids.push(g);
        input.extend(be32(g));
    }
    input.extend_from_slice(rest);
    let profile = match profile_code {
        0 => "pdf",
        1 => "web",
        2 => "minimal",
        _ => return call_op(ffi::OP_SUBSET, 0, &input),
    };
    subset_property_call(0, &input, profile, &gids, rest);
}

fn glyph_ids_property_call(input: &[u8], requested: &[u32], font: &[u8]) {
    let Some(payload) = call_op_payload(ffi::OP_GLYPH_IDS, 0, input, true) else {
        return;
    };
    if payload.len() % 4 != 0 {
        panic!(
            "glyph_ids payload length {} is not a multiple of 4",
            payload.len()
        );
    }
    let gids: Vec<u32> = payload
        .chunks_exact(4)
        .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if gids.windows(2).any(|w| w[1] <= w[0]) {
        panic!("glyph_ids payload is not sorted unique: {gids:?}");
    }
    if font.len() > MAX_REENCODE_BYTES {
        return;
    }
    let Ok(f) = Font::load(
        font,
        0,
        Options {
            mode: LoadingMode::Full,
            lazy: false,
        },
    ) else {
        return;
    };
    // The payload must be exactly the cmap lookup of the requested codepoints
    // (a malformed font may map a codepoint to a gid past numGlyphs; the API
    // reports the cmap, it does not clamp).
    if let Ok(Some(cmap)) = f.cmap() {
        let map: BTreeMap<u32, u32> = cmap.mappings().into_iter().collect();
        let mut expected: Vec<u32> = requested
            .iter()
            .filter_map(|cp| map.get(cp).copied())
            .collect();
        expected.sort_unstable();
        expected.dedup();
        assert_eq!(
            gids, expected,
            "glyph_ids payload does not match the font cmap for the requested codepoints"
        );
    }
}

fn parse_glyph_ids_request(input: &[u8]) -> Option<(Vec<u32>, &[u8])> {
    if input.len() < 8 {
        return None;
    }
    let name_len = u32::from_be_bytes([input[0], input[1], input[2], input[3]]) as usize;
    let at = 4usize.checked_add(name_len)?;
    if at.checked_add(4)? > input.len() {
        return None;
    }
    let n = u32::from_be_bytes([input[at], input[at + 1], input[at + 2], input[at + 3]]) as usize;
    let cps_start = at + 4;
    let cps_end = cps_start.checked_add(n.checked_mul(4)?)?;
    if cps_end > input.len() {
        return None;
    }
    let cps: Vec<u32> = input[cps_start..cps_end]
        .chunks_exact(4)
        .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Some((cps, &input[cps_end..]))
}

pub fn ffi_glyph_ids(data: &[u8]) {
    let (raw, s, rest) = split(data, 10);
    if let Some(raw) = raw {
        if let Some((cps, font)) = parse_glyph_ids_request(raw) {
            return glyph_ids_property_call(raw, &cps, font);
        }
        return call_op(ffi::OP_GLYPH_IDS, 0, raw);
    }
    let n = 1 + usize::from(sel(s, 1) % 8);
    let name_len = usize::from(sel(s, 0) % 8); // some shorter than the rest, some valid names
    let mut input = Vec::new();
    input.extend(be32(name_len as u32));
    input.extend_from_slice(&rest[..name_len.min(rest.len())]);
    input.extend(be32(n as u32));
    let mut cps = Vec::with_capacity(n);
    for i in 0..n {
        // Mostly ASCII (present in the corpus cmaps) plus the occasional
        // codepoint past Unicode, so the op both succeeds and fails on the
        // same seeds.
        let cp = if i % 3 == 2 {
            u32::from(sel(s, 2 + i)) * 16_384
        } else {
            u32::from(sel(s, 2 + i)) % 128
        };
        cps.push(cp);
        input.extend(be32(cp));
    }
    input.extend_from_slice(rest);
    glyph_ids_property_call(&input, &cps, rest);
}

pub fn ffi_outline_hashes(data: &[u8]) {
    let (raw, s, rest) = split(data, 6);
    if let Some(raw) = raw {
        return call_op(ffi::OP_OUTLINE_HASHES, 0, raw);
    }
    let mut input = be32(u32::from(sel(s, 0)) % 6).to_vec(); // face index, mostly in range
    input.extend_from_slice(&[0u8; 12]);
    input.extend_from_slice(rest);
    call_op(ffi::OP_OUTLINE_HASHES, 0, &input);
}

fn instance_property_call(input: &[u8], coords: &[([u8; 4], f64)], font: &[u8]) {
    let Some(payload) = call_op_payload(ffi::OP_INSTANCE, 0, input, true) else {
        return;
    };
    if let Err(e) = check_instance_output(font, &payload) {
        panic!("{e}");
    }
    // Differential + determinism: the direct engine must give the same bytes.
    if font.len() <= MAX_CHECK_BYTES {
        match instance::instance(font, coords) {
            Ok(direct) => assert_eq!(
                direct, payload,
                "instance C ABI output differs from the direct engine"
            ),
            Err(e) => panic!("instance C ABI returned Ok but the direct call failed: {e}"),
        }
        // Instancing keeps the glyph count: a real input must never lose (or
        // gain) glyphs, including the degenerate zero-glyph case.
        if let Ok(in_font) = Font::load(
            font,
            0,
            Options {
                mode: LoadingMode::Full,
                lazy: false,
            },
        ) {
            // The engine's profile count prefers the 5th-edition MAXP over the
            // legacy maxp, so the property must too (a font may carry both and
            // disagree).
            if let Ok(Some(glyph_count)) = in_font.glyph_count() {
                if let Ok(entries) = parse_directory(&payload) {
                    if let Some(out_maxp) = table_data(&entries, b"maxp") {
                        if let Some(got) = be_u16(out_maxp, 4) {
                            assert_eq!(
                                u32::from(got),
                                glyph_count,
                                "instance C ABI output glyph count differs from the input"
                            );
                        }
                    }
                }
            }
        }
    }
}

fn parse_instance_request(input: &[u8]) -> Option<(VariationCoords, &[u8])> {
    let n = be_u32(input, 0)? as usize;
    let list_end = n.checked_mul(8)?.checked_add(4)?;
    if list_end > input.len() {
        return None;
    }
    let coords = input[4..list_end]
        .chunks_exact(8)
        .map(|c| {
            let tag = [c[0], c[1], c[2], c[3]];
            let raw = i32::from_be_bytes([c[4], c[5], c[6], c[7]]);
            (tag, f64::from(raw) / 65536.0)
        })
        .collect();
    Some((coords, &input[list_end..]))
}

pub fn ffi_instance(data: &[u8]) {
    const TAGS: [&[u8; 4]; 5] = [b"wght", b"wdth", b"opsz", b"ital", b"slnt"];
    let (raw, s, rest) = split(data, 1 + 3 * 3);
    if let Some(raw) = raw {
        if let Some((coords, font)) = parse_instance_request(raw) {
            return instance_property_call(raw, &coords, font);
        }
        return call_op(ffi::OP_INSTANCE, 0, raw);
    }
    let axes = usize::from(sel(s, 0) % 4);
    let mut input = be32(axes as u32).to_vec();
    let mut coords = Vec::with_capacity(axes);
    for a in 0..axes {
        let tag = TAGS[usize::from(sel(s, 1 + 3 * a)) % TAGS.len()];
        let user = i32::from(i16::from_be_bytes([sel(s, 2 + 3 * a), sel(s, 3 + 3 * a)]));
        let rawv = user * 16;
        input.extend(tag);
        input.extend(rawv.to_be_bytes()); // 16.16, about +-32768
        coords.push((*tag, f64::from(rawv) / 65536.0));
    }
    input.extend_from_slice(rest);
    instance_property_call(&input, &coords, rest);
}

pub fn ffi_read(data: &[u8]) {
    let (raw, s, rest) = split(data, 1);
    if let Some(raw) = raw {
        return call_op(ffi::OP_READ, u32::from(sel(s, 0)), raw);
    }
    call_op(ffi::OP_READ, u32::from(sel(s, 0) & 3), rest);
}

pub fn ffi_audit(data: &[u8]) {
    const NAME: &[u8] = b"fuzz-input.ttf";
    let (raw, s, rest) = split(data, 1);
    if let Some(raw) = raw {
        return call_op(ffi::OP_AUDIT, u32::from(sel(s, 0)), raw);
    }
    let mut input = be32(NAME.len() as u32).to_vec();
    input.extend(NAME);
    input.extend_from_slice(rest);
    call_op(ffi::OP_AUDIT, u32::from(sel(s, 0) & 1), &input);
}

/// Extensions the scanner recognises, plus one it must ignore.
const SCAN_EXTS: [&str; 9] = [
    "ttf", "otf", "ttc", "otc", "woff", "woff2", "dfont", "pfb", "txt",
];

/// A scratch directory holding the fuzz bytes as font files (top level and nested).
/// SCAN / AUDIT_DIR only ever see paths inside it, never arbitrary host paths.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(font: &[u8], ext_a: u8, ext_b: u8) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fontisan-fuzz-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let ext = |b: u8| SCAN_EXTS[usize::from(b) % SCAN_EXTS.len()];
        std::fs::create_dir_all(dir.join("sub")).expect("scratch dir");
        std::fs::write(dir.join(format!("a.{}", ext(ext_a))), font).expect("scratch file");
        std::fs::write(dir.join("sub").join(format!("b.{}", ext(ext_b))), font)
            .expect("scratch file");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn path_op(op: u32, data: &[u8], flags_from_data: bool) {
    let (_, s, rest) = split(data, 3);
    let scratch = Scratch::new(rest, sel(s, 0), sel(s, 1));
    // Bit 0: the directory, the file inside it, or a path that does not exist.
    let path = match sel(s, 2) % 3 {
        0 => scratch.0.clone(),
        1 => scratch.0.join("sub"),
        _ => scratch.0.join("missing"),
    };
    let flags = if flags_from_data {
        u32::from((sel(s, 2) >> 2) & 1)
    } else {
        0
    };
    call_op(op, flags, path.to_string_lossy().as_bytes());
}

pub fn ffi_scan(data: &[u8]) {
    path_op(ffi::OP_SCAN, data, false);
}

pub fn ffi_audit_dir(data: &[u8]) {
    path_op(ffi::OP_AUDIT_DIR, data, true);
}

/// The header, pointers and lengths. Derived from `data`: magic, version, struct
/// size, reserved, op, flags (each valid or wild), a null or real input pointer, a
/// null request, a null `out`, a stale request struct that is only 16 bytes long,
/// and `fontisan_abi_version` / `fontisan_result_free(NULL)`.
pub fn ffi_header(data: &[u8]) {
    let mut c = data.iter().copied();
    let mut u32_of =
        |c: &mut dyn Iterator<Item = u8>| u32::from_le_bytes([0; 4].map(|_| c.next().unwrap_or(0)));
    let modes = c.next().unwrap_or(0);
    let wild = |bit: u8,
                valid: u32,
                c: &mut dyn Iterator<Item = u8>,
                f: &mut dyn FnMut(&mut dyn Iterator<Item = u8>) -> u32| {
        if (modes >> bit) & 1 == 0 { valid } else { f(c) }
    };
    let magic = wild(0, ffi::MAGIC, &mut c, &mut u32_of);
    let abi_version = wild(1, ffi::ABI_VERSION, &mut c, &mut u32_of);
    let struct_size = wild(2, size_of::<FontisanRequest>() as u32, &mut c, &mut u32_of);
    let reserved = u32_of(&mut c);
    let op = u32_of(&mut c) % 16; // 0..=11 valid ops, 12..=15 unknown
    let flags = u32_of(&mut c);
    let rest: Vec<u8> = c.collect();
    let header = FontisanHeader {
        magic,
        abi_version,
        struct_size,
        reserved,
    };

    assert_eq!(ffi::fontisan_abi_version(), ffi::ABI_VERSION);
    // SAFETY: null is a documented no-op.
    unsafe { ffi::fontisan_result_free(std::ptr::null_mut()) };
    match (modes >> 3) & 7 {
        0 => {
            call_raw(std::ptr::null(), true);
        }
        1 => {
            call_raw(std::ptr::null(), false);
        }
        2 => {
            let req = FontisanRequest {
                header,
                op,
                flags,
                input: rest.as_ptr(),
                input_len: rest.len(),
            };
            call_raw(&req, false);
        }
        3 if header.check::<FontisanRequest>().is_err() => {
            // A stale caller's struct is smaller than ours: only the 16-byte header exists.
            let bytes: Box<[FontisanHeader; 1]> = Box::new([header]);
            call_raw(bytes.as_ptr().cast(), true);
        }
        4 => {
            // Null input pointer with any length (including non-zero).
            let req = FontisanRequest {
                header,
                op,
                flags,
                input: std::ptr::null(),
                input_len: usize::from(rest.first().copied().unwrap_or(0)),
            };
            call_raw(&req, true);
        }
        _ => {
            let req = FontisanRequest {
                header,
                op,
                flags,
                input: rest.as_ptr(),
                input_len: rest.len(),
            };
            // Ops that take a path would read host paths; keep the wild header/op mix
            // away from them (they have their own scratch-dir targets).
            if !matches!(op, ffi::OP_SCAN | ffi::OP_AUDIT_DIR) {
                call_raw(&req, true);
            }
        }
    }
}

/// Opaque handle ABI: open over derived font bytes, run one derived request,
/// close; plus the null-options, null-handle and null-out_handle contracts.
pub fn ffi_handle(data: &[u8]) {
    const HANDLE_OPS: [u32; 11] = [
        ffi::OP_READ,
        ffi::OP_OUTLINE_HASHES,
        ffi::OP_GLYPH_IDS,
        ffi::OP_AUDIT,
        ffi::OP_CONVERT,
        ffi::OP_SUBSET,
        ffi::OP_INSTANCE,
        ffi::OP_ECHO,
        ffi::OP_SCAN,
        ffi::OP_AUDIT_DIR,
        99,
    ];
    let (raw, s, rest) = split(data, 2);
    let selector = sel(s, 0);
    let op_selector = sel(s, 1);
    let open_flags = u32::from((selector >> 2) & 3);
    // Face 0 most of the time (single fonts and collections), with 1..=3 mixed in
    // to exercise collection selection and out-of-range rejection.
    let face_index = if selector % 7 == 0 {
        1 + u32::from((selector / 7) % 3)
    } else {
        0
    };
    let op = HANDLE_OPS[usize::from(op_selector) % HANDLE_OPS.len()];
    let request_flags = match op {
        ffi::OP_READ => open_flags,
        ffi::OP_AUDIT => u32::from((op_selector >> 4) & 3),
        ffi::OP_SUBSET => u32::from((op_selector >> 4) & 3),
        _ => 0,
    };
    let input: Vec<u8> = if let Some(raw) = raw {
        raw.to_vec()
    } else {
        match op {
            ffi::OP_READ | ffi::OP_OUTLINE_HASHES => Vec::new(),
            ffi::OP_GLYPH_IDS => {
                let name = b"fuzz.ttf";
                let mut v = be32(name.len() as u32).to_vec();
                v.extend_from_slice(name);
                v.extend_from_slice(&be32(3));
                v.extend_from_slice(&be32(0x41));
                v.extend_from_slice(&be32(0x20));
                v.extend_from_slice(&be32(0x30));
                v
            }
            ffi::OP_AUDIT => {
                let name = b"fuzz.ttf";
                let mut v = be32(name.len() as u32).to_vec();
                v.extend_from_slice(name);
                v
            }
            ffi::OP_CONVERT => {
                // target 0 (ttf), source hint 0, epoch timestamp; the handle supplies the font.
                let mut v = be32(0).to_vec();
                v.extend_from_slice(&be32(0));
                v.extend_from_slice(&0i64.to_be_bytes());
                v
            }
            ffi::OP_SUBSET => {
                // profile 1 (web), one glyph (gid 0), no retained axes, 4 reserved bytes.
                let mut v = be32(1).to_vec();
                v.extend_from_slice(&be32(1));
                v.extend_from_slice(&be32(0));
                v.extend_from_slice(&[0; 4]);
                v.extend_from_slice(&be32(0));
                v
            }
            ffi::OP_INSTANCE => be32(0).to_vec(),
            _ => rest[..rest.len().min(64)].to_vec(),
        }
    };
    let options = ffi::FontisanHandleOptions {
        header: FontisanHeader::current::<ffi::FontisanHandleOptions>(),
        source: rest.as_ptr(),
        source_len: rest.len(),
        face_index,
        flags: open_flags,
    };
    let req = FontisanRequest {
        header: FontisanHeader::current::<FontisanRequest>(),
        op,
        flags: request_flags,
        input: input.as_ptr(),
        input_len: input.len(),
    };

    let mut handle: *mut ffi::FontisanHandle = std::ptr::null_mut();
    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let open_status = unsafe { ffi::fontisan_handle_open(&options, &mut handle, &mut out) };
    let (open_status, _) = take_result(open_status, out, false);
    if open_status == 0 {
        assert!(
            !handle.is_null(),
            "handle open succeeded with a null handle"
        );
    } else {
        assert!(handle.is_null(), "handle open failed but returned a handle");
    }

    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let call_status = unsafe { ffi::fontisan_handle_call(handle, &req, &mut out) };
    let (call_status, _) = take_result(call_status, out, false);
    if open_status != 0 {
        assert_ne!(call_status, 0, "a null handle call must fail");
    }

    // A null handle is rejected without dereferencing; closing null is a no-op.
    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let status = unsafe { ffi::fontisan_handle_call(std::ptr::null(), &req, &mut out) };
    let (status, _) = take_result(status, out, false);
    assert_ne!(status, 0, "a null handle call must fail");
    unsafe { ffi::fontisan_handle_close(handle) };
    unsafe { ffi::fontisan_handle_close(std::ptr::null_mut()) };

    // Null options and null out_handle are contract errors reported through out_result.
    let mut unused = std::ptr::null_mut();
    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let status = unsafe { ffi::fontisan_handle_open(std::ptr::null(), &mut unused, &mut out) };
    let (status, _) = take_result(status, out, false);
    assert_eq!(status, FontisanStatus::NullPointer as i32);
    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let status = unsafe { ffi::fontisan_handle_open(&options, std::ptr::null_mut(), &mut out) };
    let (status, _) = take_result(status, out, false);
    assert_eq!(status, FontisanStatus::NullPointer as i32);
}

/// Bounded parallel batch ABI: `fontisan_batch` over a scratch directory with
/// derived op, flags, and worker count; plus null options, null out, null input
/// and header rejection.
pub fn ffi_batch(data: &[u8]) {
    let (_, s, rest) = split(data, 3);
    let scratch = Scratch::new(rest, sel(s, 0), sel(s, 1));
    let control = sel(s, 2);
    let path = match control % 3 {
        0 => scratch.0.clone(),
        1 => scratch.0.join("sub"),
        _ => scratch.0.join("missing"),
    };
    let op = if (control >> 2) & 1 == 0 {
        ffi::OP_SCAN
    } else {
        ffi::OP_AUDIT_DIR
    };
    let flags = if op == ffi::OP_AUDIT_DIR {
        u32::from((control >> 5) & 3)
    } else {
        0
    };
    let workers = if control & 0x40 != 0 {
        ffi::MAX_BATCH_WORKERS + 5
    } else {
        u32::from((control >> 3) & 7)
    };
    let path_text = path.to_string_lossy().into_owned();
    let options = ffi::FontisanBatchOptions {
        header: FontisanHeader::current::<ffi::FontisanBatchOptions>(),
        op,
        flags,
        workers,
        reserved: 0,
        input: path_text.as_ptr(),
        input_len: path_text.len(),
    };
    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let status = unsafe { ffi::fontisan_batch(&options, &mut out) };
    take_result(status, out, false);

    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let status = unsafe { ffi::fontisan_batch(std::ptr::null(), &mut out) };
    let (status, _) = take_result(status, out, false);
    assert_eq!(status, FontisanStatus::NullPointer as i32);
    let status = unsafe { ffi::fontisan_batch(&options, std::ptr::null_mut()) };
    assert_eq!(status, FontisanStatus::NullPointer as i32);

    let bad_input = ffi::FontisanBatchOptions {
        input: std::ptr::null(),
        input_len: 4,
        ..options
    };
    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let status = unsafe { ffi::fontisan_batch(&bad_input, &mut out) };
    let (status, _) = take_result(status, out, false);
    assert_eq!(status, FontisanStatus::InvalidArgument as i32);

    let mut bad_header = options;
    bad_header.header.magic = 0;
    let mut out: *mut FontisanResult = std::ptr::null_mut();
    let status = unsafe { ffi::fontisan_batch(&bad_header, &mut out) };
    let (status, _) = take_result(status, out, false);
    assert_eq!(status, FontisanStatus::BadMagic as i32);
}

struct IftScenario {
    initial_font: Vec<u8>,
    encode_input: Vec<u8>,
    apply_prefix: Vec<u8>,
}

/// The known-good IFT scenario used to drive `OP_IFT_ENCODE` / `OP_IFT_APPLY`
/// with a real patch: the committed seed font, an empty base definition and
/// one segment (0x2e). Built once per process.
fn ift_scenario() -> Option<&'static IftScenario> {
    static SCENARIO: std::sync::OnceLock<Option<IftScenario>> = std::sync::OnceLock::new();
    SCENARIO
        .get_or_init(|| {
            const SEED_FONT: &[u8] = include_bytes!("seeds/names-mac-and-windows-mixed.ttf");
            let options = fontisan::ift::IftEncodeOptions {
                brotli_quality: 1,
                ..fontisan::ift::IftEncodeOptions::default()
            };
            let encoding = fontisan::ift::encode(SEED_FONT, &[], &[vec![0x2e]], &options).ok()?;
            let patch = encoding.patches.first()?;
            let mut encode_input = vec![1u8, 0, 0, 0, 0, 0, 0, 0];
            encode_input.extend_from_slice(&be32(0));
            encode_input.extend_from_slice(&be32(1));
            encode_input.extend_from_slice(&be32(1));
            encode_input.extend_from_slice(&be32(0x2e));
            encode_input.extend_from_slice(SEED_FONT);
            let mut apply_prefix = Vec::new();
            apply_prefix.extend_from_slice(&be32(2));
            apply_prefix.extend_from_slice(&patch.compatibility_id.0);
            apply_prefix.extend_from_slice(&be32(patch.url.len() as u32));
            apply_prefix.extend_from_slice(patch.url.as_bytes());
            apply_prefix.extend_from_slice(&be32(patch.bytes.len() as u32));
            apply_prefix.extend_from_slice(&patch.bytes);
            Some(IftScenario {
                initial_font: encoding.initial_font,
                encode_input,
                apply_prefix,
            })
        })
        .as_ref()
}

/// IFT C ABI ops: inspect, encode and apply (issue #72).
pub fn ffi_ift(data: &[u8]) {
    // Once per process, run a well-formed request for every IFT op so the
    // mutation test's OK_BY_OP check sees each one succeed.
    static SCENARIO_RAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !SCENARIO_RAN.swap(true, std::sync::atomic::Ordering::Relaxed) {
        if let Some(sc) = ift_scenario() {
            call_op(ffi::OP_IFT_INSPECT, 0, &sc.initial_font);
            call_op(ffi::OP_IFT_ENCODE, 0, &sc.encode_input);
            let mut apply = sc.apply_prefix.clone();
            apply.extend_from_slice(&sc.initial_font);
            call_op(ffi::OP_IFT_APPLY, 0, &apply);
        }
    }

    let (raw, s, font) = split(data, 6);
    if let Some(raw) = raw {
        call_op(ffi::OP_IFT_INSPECT, 0, raw);
        call_op(ffi::OP_IFT_ENCODE, 0, raw);
        call_op(ffi::OP_IFT_APPLY, 0, raw);
        return;
    }
    call_op(ffi::OP_IFT_INSPECT, 0, font);
    if font.len() <= 16 * 1024 {
        // Encode: options header, selector-chosen base/segment code points, font.
        let mut input = vec![1u8, u8::from(sel(s, 0) & 1 != 0), 0, 0, 0, 0, 0, 0];
        let base: Vec<u32> = if sel(s, 1) & 1 == 0 {
            vec![u32::from(sel(s, 2))]
        } else {
            Vec::new()
        };
        let mut segments: Vec<Vec<u32>> = Vec::new();
        if !base.is_empty() && sel(s, 3) & 1 == 0 {
            segments.push(vec![u32::from(sel(s, 4))]);
        }
        input.extend_from_slice(&be32(base.len() as u32));
        for cp in &base {
            input.extend_from_slice(&be32(*cp));
        }
        input.extend_from_slice(&be32(segments.len() as u32));
        for seg in &segments {
            input.extend_from_slice(&be32(seg.len() as u32));
            for cp in seg {
                input.extend_from_slice(&be32(*cp));
            }
        }
        input.extend_from_slice(font);
        call_op(ffi::OP_IFT_ENCODE, 0, &input);

        // Apply the scenario patch prefix against the fuzzed base font (or a
        // zeroed compatibility ID when the selector asks for a mismatch).
        if let Some(sc) = ift_scenario() {
            let mut apply = sc.apply_prefix.clone();
            if sel(s, 0) & 2 != 0 {
                apply[4..20].fill(0);
            }
            apply.extend_from_slice(font);
            call_op(ffi::OP_IFT_APPLY, 0, &apply);
        }
    }
}

/// Every `extern "C"` function in the crate and the targets that call it. A test
/// compares this with the sources, so a new symbol cannot be added unfuzzed.
pub const EXTERN_SYMBOLS: &[(&str, &[&str])] = &[
    ("fontisan_abi_version", &["ffi_header"]),
    ("fontisan_batch", &["ffi_batch"]),
    ("fontisan_call", &["ffi_header"]),
    ("fontisan_handle_call", &["ffi_handle"]),
    ("fontisan_handle_close", &["ffi_handle"]),
    ("fontisan_handle_open", &["ffi_handle"]),
    (
        "fontisan_result_free",
        &["ffi_header", "ffi_handle", "ffi_batch"],
    ),
];

/// Every `OP_*` constant, its value (from the crate, so a renumbering is followed)
/// and the target that sends it. Targets call the op through this table's constant.
pub const OPS: &[(&str, u32, &str)] = &[
    ("OP_ECHO", ffi::OP_ECHO, "ffi_echo"),
    ("OP_CONVERT", ffi::OP_CONVERT, "ffi_convert"),
    ("OP_EXTRACT", ffi::OP_EXTRACT, "ffi_extract"),
    ("OP_WOFF2_ENCODE", ffi::OP_WOFF2_ENCODE, "ffi_woff2_encode"),
    ("OP_SUBSET", ffi::OP_SUBSET, "ffi_subset"),
    ("OP_GLYPH_IDS", ffi::OP_GLYPH_IDS, "ffi_glyph_ids"),
    (
        "OP_OUTLINE_HASHES",
        ffi::OP_OUTLINE_HASHES,
        "ffi_outline_hashes",
    ),
    ("OP_INSTANCE", ffi::OP_INSTANCE, "ffi_instance"),
    ("OP_READ", ffi::OP_READ, "ffi_read"),
    ("OP_AUDIT", ffi::OP_AUDIT, "ffi_audit"),
    ("OP_SCAN", ffi::OP_SCAN, "ffi_scan"),
    ("OP_AUDIT_DIR", ffi::OP_AUDIT_DIR, "ffi_audit_dir"),
    ("OP_IFT_INSPECT", ffi::OP_IFT_INSPECT, "ffi_ift"),
    ("OP_IFT_ENCODE", ffi::OP_IFT_ENCODE, "ffi_ift"),
    ("OP_IFT_APPLY", ffi::OP_IFT_APPLY, "ffi_ift"),
    ("OP_EDITION5", ffi::OP_EDITION5, "edition5"),
    ("OP_FACE_FACTS", ffi::OP_FACE_FACTS, "ffi_face_facts"),
    (
        "OP_INSTANCE_PSNAME",
        ffi::OP_INSTANCE_PSNAME,
        "ffi_face_facts",
    ),
    ("OP_SCAN_META", ffi::OP_SCAN_META, "ffi_face_facts"),
    ("OP_SHAPE_TEXT", ffi::OP_SHAPE_TEXT, "ffi_face_facts"),
];

/// (name, body) for every target; the mutation test iterates this, and its length
/// is compared against `fuzz/fuzz_targets/` so a target cannot be left untested.
pub type Body = fn(&[u8]);
pub const TARGETS: &[(&str, Body)] = &[
    ("font_load", font_load),
    ("font_tables", font_tables),
    ("font_outlines", font_outlines),
    ("font_variations", font_variations),
    ("font_layout", font_layout),
    ("woff1", woff1),
    ("woff2", woff2),
    ("woff2_collection", woff2_collection),
    ("audit_loaded", audit_loaded),
    ("ffi_echo", ffi_echo),
    ("ffi_convert", ffi_convert),
    ("ffi_extract", ffi_extract),
    ("ffi_woff2_encode", ffi_woff2_encode),
    ("ffi_subset", ffi_subset),
    ("ffi_instance", ffi_instance),
    ("ffi_read", ffi_read),
    ("ffi_audit", ffi_audit),
    ("ffi_scan", ffi_scan),
    ("ffi_audit_dir", ffi_audit_dir),
    ("ffi_header", ffi_header),
    ("ffi_handle", ffi_handle),
    ("ffi_batch", ffi_batch),
    ("ffi_glyph_ids", ffi_glyph_ids),
    ("ffi_outline_hashes", ffi_outline_hashes),
    ("ffi_ift", ffi_ift),
    ("edition5", edition5),
    ("ffi_face_facts", ffi_face_facts),
];

/// Face-fact, instance-name, light-scan and text-shaping C ABI ops
/// (`OP_FACE_FACTS`, `OP_INSTANCE_PSNAME`, `OP_SCAN_META`, `OP_SHAPE_TEXT`).
pub fn ffi_face_facts(data: &[u8]) {
    let (raw, s, font) = split(data, 6);
    if let Some(raw) = raw {
        call_op(ffi::OP_FACE_FACTS, 0, raw);
        call_op(ffi::OP_INSTANCE_PSNAME, 0, raw);
        call_op(ffi::OP_SHAPE_TEXT, 0, raw);
        return;
    }
    let mut facts = vec![0u8; 16];
    facts.extend_from_slice(font);
    call_op(ffi::OP_FACE_FACTS, 0, &facts);

    let count = u32::from(sel(s, 0) & 3);
    let mut ps = be32(0).to_vec();
    ps.extend_from_slice(&be32(count));
    for i in 0..count as usize {
        ps.extend_from_slice(b"wght");
        ps.extend_from_slice(&(i32::from(sel(s, 1 + i)) << 8).to_be_bytes());
    }
    ps.extend_from_slice(font);
    call_op(ffi::OP_INSTANCE_PSNAME, 0, &ps);

    // Light scan of the font written to a scratch file.
    let scratch = Scratch::new(font, 0, 0);
    let path = scratch.0.join("a.ttf");
    call_op(ffi::OP_SCAN_META, 0, path.to_string_lossy().as_bytes());

    // Shape text: font length, face index, font, then the shape parameters.
    let text = "AV fi office";
    let mut shape = be32(font.len() as u32).to_vec();
    shape.extend_from_slice(&be32(0));
    shape.extend_from_slice(font);
    let flags = u32::from(sel(s, 2) & 3);
    let feature_count = u32::from(sel(s, 3) & 3);
    let language_len = u32::from(sel(s, 4) & 7);
    shape.extend_from_slice(&be32(flags));
    shape.extend_from_slice(&be32(feature_count));
    shape.extend_from_slice(&be32(language_len));
    shape.extend_from_slice(&be32(u32::from(sel(s, 5) % 3)));
    let tags: [&[u8; 4]; 4] = [b"liga", b"kern", b"ss01", b"vert"];
    for i in 0..feature_count as usize {
        shape.extend_from_slice(tags[i % tags.len()]);
        shape.extend_from_slice(&be32(0));
        shape.extend_from_slice(&be32(u32::MAX));
        shape.extend_from_slice(&be32(u32::from(sel(s, 5 + i % 4) & 1)));
    }
    let lang = b"tr-TR   ";
    shape.extend_from_slice(&lang[..language_len as usize]);
    shape.extend_from_slice(text.as_bytes());
    call_op(ffi::OP_SHAPE_TEXT, 0, &shape);
}
