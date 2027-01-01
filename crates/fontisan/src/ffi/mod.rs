//! Versioned C ABI scaffolding (header: `include/fontisan.h`).
//!
//! * Every struct crossing the boundary starts with a [`FontisanHeader`]
//!   (magic, ABI version, struct size). A stale or foreign caller fails loudly
//!   with a non-zero status and an error row; nothing is guessed.
//! * Memory model: see the `result` module. One call allocates, one call frees.
//! * Panics never cross the boundary: [`guard`] turns them into an error row.
//!   This relies on `panic = "unwind"` in the release profile.
#![allow(unsafe_code)]

mod batch;
mod facts_ops;
mod handle;
mod params;
mod read_ops;
mod result;

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

pub use batch::{DEFAULT_BATCH_WORKERS, FontisanBatchOptions, MAX_BATCH_WORKERS, fontisan_batch};
pub use handle::{
    FontisanHandle, FontisanHandleOptions, HANDLE_FLAG_LAZY, HANDLE_FLAG_METADATA,
    fontisan_handle_call, fontisan_handle_close, fontisan_handle_open,
};
pub use read_ops::{
    AUDIT_FLAG_FONTSPECTOR, AUDIT_FLAG_PROFILE, AUDIT_FLAG_VALIDATE, READ_FLAG_LAZY,
    READ_FLAG_METADATA,
};
pub use result::{FontisanErrorRow, FontisanResult};

/// "FSAN" as little-endian bytes.
pub const MAGIC: u32 = u32::from_le_bytes(*b"FSAN");
/// Bumped on any layout or semantics change. Callers compiled against another
/// version are rejected.
pub const ABI_VERSION: u32 = 3;

/// Status / error codes. Stable; append only.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontisanStatus {
    Ok = 0,
    NullPointer = 1,
    BadMagic = 2,
    AbiMismatch = 3,
    BadStructSize = 4,
    UnknownOp = 5,
    Panic = 6,
    InvalidArgument = 7,
    /// Conversion or extract failed; the message is `<ruby class>: <message>`.
    ConvertFailed = 8,
    /// `read` / `audit` failed; the message is JSON `{"class","message","causes"}`.
    ReadFailed = 9,
    /// dfont / Type 1: not read natively; the caller serves the file itself.
    Unsupported = 10,
    /// A non-null handle pointer does not carry the live-handle magic.
    InvalidHandle = 11,
}

/// Leads every ABI struct.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontisanHeader {
    pub magic: u32,
    pub abi_version: u32,
    /// `size_of` the enclosing struct as the producer compiled it.
    pub struct_size: u32,
    pub reserved: u32,
}

impl FontisanHeader {
    pub fn current<T>() -> Self {
        Self {
            magic: MAGIC,
            abi_version: ABI_VERSION,
            struct_size: size_of::<T>() as u32,
            reserved: 0,
        }
    }

    /// Validates a caller header against the struct we expect (`T`).
    pub fn check<T>(&self) -> Result<(), FfiError> {
        if self.magic != MAGIC {
            return Err(FfiError::new(
                FontisanStatus::BadMagic,
                format!("bad magic {:#010x}", self.magic),
            ));
        }
        if self.abi_version != ABI_VERSION {
            return Err(FfiError::new(
                FontisanStatus::AbiMismatch,
                format!(
                    "ABI version {} does not match engine ABI version {ABI_VERSION}",
                    self.abi_version
                ),
            ));
        }
        if self.struct_size as usize != size_of::<T>() {
            return Err(FfiError::new(
                FontisanStatus::BadStructSize,
                format!(
                    "struct size {} does not match expected {}",
                    self.struct_size,
                    size_of::<T>()
                ),
            ));
        }
        Ok(())
    }
}

/// Operations. `Echo` exists to exercise the scaffolding; real ops come in 1g.
pub const OP_ECHO: u32 = 0;
/// Convert. `input` = 16-byte prefix (u32 BE target: 0 ttf, 1 otf, 2 woff,
/// 3 woff2, 4 ttc, 5 otc, 6 svg, 7 type1, 8 dfont; u32 BE source hint: 0 ttc (the
/// legacy default), 1 ttc, 2 otc — Ruby's `.ttc`/`.otc` extension decision
/// for a `ttcf` input, #192 gap 7; i64 BE timestamp) followed by the font bytes.
/// Payload: the converted font.
pub const OP_CONVERT: u32 = 1;
/// Extract a collection member. `input` = 16-byte prefix (u32 BE index; u32 BE
/// source hint as [`OP_CONVERT`]; 8 reserved bytes) followed by the collection.
/// Payload: u32 BE basename length, the basename, then the member's font bytes.
pub const OP_EXTRACT: u32 = 2;
/// Encode a single-font sfnt as WOFF2 (card 1h-woff2enc). `input` is an 8-byte little-endian
/// i64 Unix timestamp followed by the sfnt bytes; `flags` bit 0 set = use the timestamp for
/// `head.modified`, clear = use the clock. The payload is the WOFF2 file.
pub const OP_WOFF2_ENCODE: u32 = 3;
/// `flags` bits 8..=15 of [`OP_WOFF2_ENCODE`]: Brotli quality + 1 (0 = the default, 11).
/// `flags` bit for [`OP_WOFF2_ENCODE`]: the timestamp prefix is meaningful.
pub const WOFF2_FLAG_TIMESTAMP: u32 = 1;
/// Static instance of a gvar variable font. `input` = u32 BE axis count N,
/// N x (4-byte axis tag, i32 BE 16.16 user value), then the font bytes
/// (ttf/woff/woff2). Axes left out take their fvar default. Payload: the
/// static sfnt, exactly as `Variable::Instancer#instance`.
pub const OP_INSTANCE: u32 = 7;
/// Subset by glyph id list (card 1i-subset). `input` = 16-byte prefix (u32 BE
/// profile: 0 pdf, 1 web, 2 minimal, 3 full; u32 BE glyph count N; u32 BE
/// retained-axis count A; 4 reserved bytes), N u32 BE glyph ids, A 4-byte axis
/// tags (A=0 is the legacy shape), then the font bytes. Payload: the subset font. Failure
/// status `ConvertFailed`, message `<ruby class>: <message>`. The web profile
/// is layout-aware by default: GSUB/GPOS/GDEF are rewritten to the retained
/// glyphs and `post`/`name` are pruned. `flags` bit 1 ([`SUBSET_FLAG_LEGACY`])
/// opts out to the legacy pass-through tables; bit 0
/// ([`SUBSET_FLAG_LAYOUT`]) is the former opt-in flag and still selects the
/// default layout-aware path.
pub const OP_SUBSET: u32 = 6;
/// [`OP_SUBSET`] `flags` bit 0: layout-aware subsetting (the default; kept for
/// callers built against ABI 3).
pub const SUBSET_FLAG_LAYOUT: u32 = 1;
/// [`OP_SUBSET`] `flags` bit 1: legacy pass-through output (opt-out).
pub const SUBSET_FLAG_LEGACY: u32 = 2;
/// Glyph ids kept for a set of codepoints (the facade's `glyph_ids`, #192
/// gap 1). `input` = u32 BE basename length L, L UTF-8 basename bytes, u32 BE
/// codepoint count N, N u32 BE codepoints, then the font bytes. Payload: N'
/// u32 BE glyph ids (sorted, unique). Failure status `ConvertFailed`,
/// message `<ruby class>: <message>`.
pub const OP_GLYPH_IDS: u32 = 12;
/// Per-glyph outline hashes (the facade's `outline_hashes`, #192 gap 2).
/// `input` = u32 BE face index, 12 reserved bytes, then the font bytes
/// (single sfnt, collection face select, woff/woff2 decode). Payload: JSON
/// `{"kind":"glyf"|"cff"|"cff2"|null,"hashes":[hex...]}` — the Ruby
/// canonical shape. Failure status `ConvertFailed`, message
/// `<ruby class>: <message>`.
pub const OP_OUTLINE_HASHES: u32 = 4;
/// Read ops (card 1g-abi); payloads are packed JSON rows, see `read_ops`.
/// Read: `input` = font bytes; `flags` = [`READ_FLAG_METADATA`] | [`READ_FLAG_LAZY`].
pub const OP_READ: u32 = 8;
/// Audit: `input` = [profile-name prefix when [`AUDIT_FLAG_PROFILE`]] u32 BE
/// name length, source file name, font bytes; `flags` = [`AUDIT_FLAG_VALIDATE`]
/// | [`AUDIT_FLAG_FONTSPECTOR`] | [`AUDIT_FLAG_PROFILE`].
pub const OP_AUDIT: u32 = 9;
/// Scan a file or whole directory (recursive, sorted): `input` = UTF-8 path.
pub const OP_SCAN: u32 = 10;
/// Audit every font file under a directory: `input` = UTF-8 path (preceded by
/// the profile-name prefix when [`AUDIT_FLAG_PROFILE`] is set); `flags` =
/// [`AUDIT_FLAG_VALIDATE`] | [`AUDIT_FLAG_FONTSPECTOR`] | [`AUDIT_FLAG_PROFILE`].
pub const OP_AUDIT_DIR: u32 = 11;
/// Inspect the W3C Incremental Font Transfer `IFT `/`IFTX` tables (W3C IFT CR
/// draft 2025-11-18). `input` = font bytes (ttf/otf/woff/woff2); payload = the
/// inspection JSON of `crate::ift::inspect_bytes` (`incremental`, `valid`,
/// `tables`, `issues`). Failure status `ConvertFailed`, message
/// `<ruby class>: <message>`.
pub const OP_IFT_INSPECT: u32 = 13;
/// Encode an incremental font: Table Keyed patches over a code point
/// segmentation. `input` = 8-byte options header (u8 Brotli quality where 0 =
/// default 5, u8 patch format where 0 = default 2 = Table Keyed partial
/// invalidation, 6 reserved bytes = 0), u32 BE base code point count + code
/// points, u32 BE segment count + per segment (u32 BE count + code points),
/// then the font bytes. Payload = `u32 BE` manifest length, manifest JSON,
/// `u32 BE` blob count, then each blob (`u32 BE` length + bytes): blob 0 is
/// the initial font, blobs 1.. are the patches in manifest order. Manifest:
/// `{initial_font_size, initial_font_sha256, compatibility_id, patch_count,
/// patches:[{url, id, id_type, format, format_name, compatibility_id, size,
/// sha256, added_codepoint_count, added_codepoint_ranges}]}`. Failure status
/// `ConvertFailed`, message `<ruby class>: <message>`.
pub const OP_IFT_ENCODE: u32 = 14;
/// Apply one IFT patch file. `input` = u32 BE patch format (1/2 Table Keyed,
/// 3 Glyph Keyed), 16-byte compatibility ID, u32 BE URL length + UTF-8 patch
/// URL, u32 BE patch length + patch bytes, then the base font bytes. Payload =
/// the extended sfnt. Failure status `ConvertFailed`, message
/// `<ruby class>: <message>`.
pub const OP_IFT_APPLY: u32 = 15;
/// 5th-edition (ISO/IEC 14496-22:2026) inspection: `input` = font bytes;
/// payload = JSON `{"features", "extended_tables", "glyph_count", "varc",
/// "avar", "validation"}` (the engine's edition-5 feature document and check
/// findings). Additive; load failures use the `READ_FAILED` error surface.
pub const OP_EDITION5: u32 = 16;
/// Face facts (additive, ABI 3): `input` = 16-byte prefix (u32 BE face index,
/// 12 reserved) then the font bytes; payload = JSON object of the face's
/// names, kind (format/class/PANOSE), menu group, line metrics, vertical
/// em/ICF boxes, feature inventory (tags + stylistic set names) and variation
/// axes. Load failures use the `READ_FAILED` surface.
pub const OP_FACE_FACTS: u32 = 17;
/// Instance PostScript name (Adobe TN #5902; additive, ABI 3): `input` = u32 BE
/// face index, u32 BE axis count N, N x (4-byte axis tag, i32 BE 16.16 user
/// value), then the font bytes; payload = the UTF-8 PostScript name (empty
/// when the font is static).
pub const OP_INSTANCE_PSNAME: u32 = 18;
/// Light table-directory scan (additive, ABI 3): `input` = UTF-8 path of one
/// font file; payload = packed JSON rows, one per face with an outline table
/// (family, style, legacy names, WWS names, localized aliases, full and
/// PostScript names, menu group and native CJK family, kind/PANOSE, variable).
pub const OP_SCAN_META: u32 = 19;
/// Text-level shaping (additive, ABI 3): `input` = u32 BE font length F, u32 BE
/// face index, F font bytes, then `flags u32` (bit 0 vertical, bit 1 unjoined),
/// `feature_count u32`, `language_len u32`, `map_mode u32` (0 identity, 1
/// uppercase, 2 lowercase), `feature_count` x 16-byte features (`tag[4]`,
/// `start u32`, `end u32`, `enabled u32`), `language_len` UTF-8 BCP 47
/// bytes, then UTF-8 text. Payload = JSON `{"glyphs":[...]}`.
pub const OP_SHAPE_TEXT: u32 = 20;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FontisanRequest {
    pub header: FontisanHeader,
    pub op: u32,
    pub flags: u32,
    pub input: *const u8,
    pub input_len: usize,
}

/// Error row source inside the engine.
#[derive(Debug, Clone)]
pub struct FfiError {
    pub status: FontisanStatus,
    pub kind: crate::ErrorKind,
    pub message: String,
}

impl FfiError {
    /// The kind defaults from the status; use [`FfiError::with_kind`] for engine errors.
    pub fn new(status: FontisanStatus, message: impl Into<String>) -> Self {
        use crate::ErrorKind as K;
        let kind = match status {
            FontisanStatus::Ok => K::None,
            FontisanStatus::InvalidArgument => K::InvalidArgument,
            FontisanStatus::Unsupported => K::Unsupported,
            _ => K::Other,
        };
        Self {
            status,
            kind,
            message: message.into(),
        }
    }

    pub fn with_kind(mut self, kind: crate::ErrorKind) -> Self {
        self.kind = kind;
        self
    }
}

/// Runs `f`, converting a panic into an error row. Every extern entry point
/// goes through this.
pub fn guard<F>(f: F) -> Result<Vec<u8>, FfiError>
where
    F: FnOnce() -> Result<Vec<u8>, FfiError>,
{
    guard_value(f).and_then(|result| result)
}

/// [`guard`] for entry points that return a value other than the payload.
pub(super) fn guard_value<F, T>(f: F) -> Result<T, FfiError>
where
    F: FnOnce() -> T,
{
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => Ok(value),
        Err(payload) => Err(FfiError::new(
            FontisanStatus::Panic,
            format!("engine panic: {}", panic_text(payload.as_ref())),
        )),
    }
}

pub(super) fn panic_text(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Reads and validates a request header before the full struct, so a stale
/// caller's smaller struct is never read past.
///
/// # Safety
/// `req` must be null or point to at least `size_of::<FontisanHeader>()`
/// readable bytes; if the header validates, to a full `FontisanRequest`.
pub(super) unsafe fn request_from_ptr(
    req: *const FontisanRequest,
) -> Result<FontisanRequest, FfiError> {
    if req.is_null() {
        return Err(FfiError::new(
            FontisanStatus::NullPointer,
            "request is null",
        ));
    }
    let header = unsafe { req.cast::<FontisanHeader>().read() };
    header.check::<FontisanRequest>()?;
    Ok(unsafe { req.read() })
}

/// Turns an entry point's outcome into the status code and, when `out` is
/// writable, its result block (error row filled on failure).
pub(super) fn finish_result(
    out: *mut *mut FontisanResult,
    outcome: Result<Vec<u8>, FfiError>,
) -> i32 {
    let (status, kind, message, payload) = match outcome {
        Ok(payload) => (
            FontisanStatus::Ok,
            crate::ErrorKind::None,
            String::new(),
            payload,
        ),
        Err(e) => (e.status, e.kind, e.message, Vec::new()),
    };
    if !out.is_null() {
        unsafe { *out = result::into_raw(status, kind, &message, payload) };
    }
    status as i32
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// `OP_IFT_ENCODE` payload: manifest JSON plus the initial font and patch blobs.
fn pack_ift_encoding(enc: &crate::ift::IftEncoding) -> Vec<u8> {
    use crate::ift::EntryId;
    use crate::json::Json;
    let patches: Vec<Json> = enc
        .patches
        .iter()
        .map(|p| {
            let (id_type, id) = match &p.id {
                EntryId::Numeric(n) => ("numeric", Json::from(*n)),
                EntryId::String(bytes) => (
                    "string",
                    Json::from(String::from_utf8_lossy(bytes).into_owned()),
                ),
            };
            let fields: Vec<(&'static str, Json)> = vec![
                ("url", Json::from(p.url.as_str())),
                ("id_type", Json::from(id_type)),
                ("id", id),
                ("format", Json::from(p.format.code())),
                ("format_name", Json::from(p.format.as_str())),
                ("compatibility_id", Json::from(p.compatibility_id.to_hex())),
                ("size", Json::from(p.bytes.len())),
                ("sha256", Json::from(sha256_hex(&p.bytes))),
                (
                    "added_codepoint_count",
                    Json::from(p.subset_definition.codepoints.len()),
                ),
                (
                    "added_codepoint_ranges",
                    crate::ift::inspect::ranges_json(&p.subset_definition.codepoints),
                ),
                (
                    "target_codepoint_count",
                    Json::from(p.target_definition.codepoints.len()),
                ),
            ];
            Json::Obj(fields)
        })
        .collect();
    let manifest = Json::Obj(vec![
        ("initial_font_size", Json::from(enc.initial_font.len())),
        (
            "initial_font_sha256",
            Json::from(sha256_hex(&enc.initial_font)),
        ),
        (
            "compatibility_id",
            Json::from(enc.compatibility_id.to_hex()),
        ),
        (
            "initial_codepoint_count",
            Json::from(enc.initial_definition.codepoints.len()),
        ),
        (
            "initial_codepoint_ranges",
            crate::ift::inspect::ranges_json(&enc.initial_definition.codepoints),
        ),
        ("patch_count", Json::from(enc.patches.len())),
        ("patches", Json::Arr(patches)),
    ]);
    let manifest = manifest.render().into_bytes();
    let mut out = Vec::new();
    out.extend_from_slice(&(manifest.len() as u32).to_be_bytes());
    out.extend_from_slice(&manifest);
    out.extend_from_slice(&((enc.patches.len() + 1) as u32).to_be_bytes());
    out.extend_from_slice(&(enc.initial_font.len() as u32).to_be_bytes());
    out.extend_from_slice(&enc.initial_font);
    for p in &enc.patches {
        out.extend_from_slice(&(p.bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(&p.bytes);
    }
    out
}

/// # Safety
/// `req` per [`request_from_ptr`]; `req.input` per the selected op.
unsafe fn dispatch(req: *const FontisanRequest) -> Result<Vec<u8>, FfiError> {
    let req = unsafe { request_from_ptr(req) }?;
    match req.op {
        OP_ECHO => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            if req.input_len == 0 {
                return Ok(Vec::new());
            }
            Ok(unsafe { std::slice::from_raw_parts(req.input, req.input_len) }.to_vec())
        }
        OP_CONVERT | OP_EXTRACT => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            let input: &[u8] = if req.input_len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(req.input, req.input_len) }
            };
            if input.len() < 16 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is shorter than the 16-byte parameter prefix",
                ));
            }
            let (param, source, ts, font) = params::convert_prefix(input)?;
            let failed = |e: crate::convert::ConvertError| {
                FfiError::new(FontisanStatus::ConvertFailed, e.to_string()).with_kind(e.kind())
            };
            if req.op == OP_CONVERT {
                let target = crate::convert::Target::from_code(param).ok_or_else(|| {
                    FfiError::new(
                        FontisanStatus::InvalidArgument,
                        format!("unknown target {param}"),
                    )
                })?;
                crate::convert::convert(font, target, source, ts).map_err(failed)
            } else {
                let x = crate::convert::extract(font, param as usize, source).map_err(failed)?;
                let mut out = Vec::with_capacity(4 + x.basename.len() + x.data.len());
                out.extend_from_slice(&(x.basename.len() as u32).to_be_bytes());
                out.extend_from_slice(x.basename.as_bytes());
                out.extend_from_slice(&x.data);
                Ok(out)
            }
        }
        OP_WOFF2_ENCODE => {
            if req.input.is_null() || req.input_len < 8 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "woff2 encode input needs an 8-byte timestamp prefix and a font",
                ));
            }
            let input = unsafe { std::slice::from_raw_parts(req.input, req.input_len) };
            let ts = i64::from_le_bytes(input[..8].try_into().expect("8 bytes"));
            let ts = (req.flags & WOFF2_FLAG_TIMESTAMP != 0).then_some(ts);
            let q = match (req.flags >> 8) & 0xFF {
                0 => crate::convert::woff2::DEFAULT_BROTLI_QUALITY,
                n => (n - 1) as u8,
            };
            crate::convert::woff2::encode_woff2_with_quality(&input[8..], ts, q)
                .map_err(|e| FfiError::new(FontisanStatus::InvalidArgument, e.to_string()))
        }
        OP_INSTANCE => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            let input: &[u8] = if req.input_len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(req.input, req.input_len) }
            };
            let (coords, font) = params::instance_params(input)?;
            crate::instance::instance(font, &coords).map_err(|e| {
                FfiError::new(FontisanStatus::ConvertFailed, e.to_string()).with_kind(e.kind())
            })
        }
        OP_SUBSET => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            let input: &[u8] = if req.input_len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(req.input, req.input_len) }
            };
            let (profile, gids, axes, font) = params::subset_params(input)?;
            let layout = req.flags & SUBSET_FLAG_LEGACY == 0;
            crate::subset::subset_with_axes_raw(font, &gids, profile, layout, &axes).map_err(|e| {
                FfiError::new(FontisanStatus::ConvertFailed, e.to_string()).with_kind(e.kind())
            })
        }
        OP_GLYPH_IDS => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            let input: &[u8] = if req.input_len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(req.input, req.input_len) }
            };
            let (name, codepoints, font) = params::glyph_ids_params(input)?;
            crate::subset::glyph_ids_for(font, &codepoints, &name)
                .map(|gids| {
                    let mut payload = Vec::with_capacity(gids.len() * 4);
                    for gid in gids {
                        payload.extend_from_slice(&gid.to_be_bytes());
                    }
                    payload
                })
                .map_err(|e| {
                    FfiError::new(FontisanStatus::ConvertFailed, e.to_string()).with_kind(e.kind())
                })
        }
        OP_OUTLINE_HASHES => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            let input: &[u8] = if req.input_len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(req.input, req.input_len) }
            };
            if input.len() < 16 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is shorter than the 16-byte parameter prefix",
                ));
            }
            let index = u32::from_be_bytes([input[0], input[1], input[2], input[3]]) as usize;
            crate::sfnt::outline_hashes(&input[16..], index)
                .map(|row| row.render().into_bytes())
                .map_err(|e| {
                    FfiError::new(FontisanStatus::ConvertFailed, e.to_string()).with_kind(e.kind())
                })
        }
        OP_EDITION5 => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            let input: &[u8] = if req.input_len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(req.input, req.input_len) }
            };
            let font = crate::sfnt::Font::load(input, 0, crate::sfnt::Options::default())
                .map_err(crate::t1::read_surface_if_type1)
                .map_err(|e| read_ops::failed(&e))?;
            Ok(crate::sfnt::edition5::report_json(&font)
                .render()
                .into_bytes())
        }
        OP_READ | OP_AUDIT | OP_SCAN | OP_AUDIT_DIR => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            let input: &[u8] = if req.input_len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(req.input, req.input_len) }
            };
            match req.op {
                OP_READ => read_ops::read(input, req.flags),
                OP_AUDIT => read_ops::audit(input, req.flags),
                OP_SCAN => read_ops::scan(input),
                _ => read_ops::audit_dir(input, req.flags),
            }
        }
        OP_IFT_INSPECT | OP_IFT_ENCODE | OP_IFT_APPLY => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            let input: &[u8] = if req.input_len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(req.input, req.input_len) }
            };
            let failed = |e: crate::ift::IftError| {
                FfiError::new(FontisanStatus::ConvertFailed, e.to_string()).with_kind(e.kind())
            };
            match req.op {
                OP_IFT_INSPECT => crate::ift::inspect_bytes(input)
                    .map(String::into_bytes)
                    .map_err(failed),
                OP_IFT_ENCODE => {
                    let (quality, format, base, segments, font) = params::ift_encode_params(input)?;
                    let patch_format = match format {
                        Some(f) => crate::ift::PatchFormat::from_code(f).map_err(|e| {
                            FfiError::new(FontisanStatus::InvalidArgument, e.message)
                        })?,
                        None => crate::ift::PatchFormat::TableKeyedPartial,
                    };
                    let options = crate::ift::IftEncodeOptions {
                        brotli_quality: quality.unwrap_or(crate::ift::DEFAULT_IFT_BROTLI_QUALITY),
                        patch_format,
                        ..crate::ift::IftEncodeOptions::default()
                    };
                    let encoding =
                        crate::ift::encode(font, &base, &segments, &options).map_err(failed)?;
                    Ok(pack_ift_encoding(&encoding))
                }
                _ => {
                    let (format, compatibility_id, url, patch, font) =
                        params::ift_apply_params(input)?;
                    let format = crate::ift::PatchFormat::from_code(format)
                        .map_err(|e| FfiError::new(FontisanStatus::InvalidArgument, e.message))?;
                    let compat = crate::ift::CompatibilityId(compatibility_id);
                    crate::ift::apply_patch(font, patch, url, format, &compat).map_err(failed)
                }
            }
        }
        OP_FACE_FACTS | OP_INSTANCE_PSNAME | OP_SCAN_META | OP_SHAPE_TEXT => {
            if req.input.is_null() && req.input_len != 0 {
                return Err(FfiError::new(
                    FontisanStatus::InvalidArgument,
                    "input is null with non-zero length",
                ));
            }
            let input: &[u8] = if req.input_len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(req.input, req.input_len) }
            };
            match req.op {
                OP_FACE_FACTS => facts_ops::face_facts(input),
                OP_INSTANCE_PSNAME => facts_ops::instance_psname(input),
                OP_SCAN_META => facts_ops::scan_meta(input),
                _ => facts_ops::shape_text(input),
            }
        }
        op => Err(FfiError::new(
            FontisanStatus::UnknownOp,
            format!("unknown op {op}"),
        )),
    }
}

/// The ABI version this engine was built with.
#[unsafe(no_mangle)]
pub extern "C" fn fontisan_abi_version() -> u32 {
    ABI_VERSION
}

/// Runs one request. Returns the status; `*out` receives a result block
/// (error row filled on failure) that the caller releases with
/// [`fontisan_result_free`]. `*out` is null only when `out` itself is null.
///
/// # Safety
/// `req` per `dispatch`; `out` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fontisan_call(
    req: *const FontisanRequest,
    out: *mut *mut FontisanResult,
) -> i32 {
    if out.is_null() {
        return FontisanStatus::NullPointer as i32;
    }
    let outcome = guard(|| unsafe { dispatch(req) });
    finish_result(out, outcome)
}

/// Frees a result block and everything it points to. Null is a no-op.
///
/// # Safety
/// `result` must come from [`fontisan_call`] and be freed at most once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fontisan_result_free(result: *mut FontisanResult) {
    if !result.is_null() {
        unsafe { result::free(result) };
    }
}
