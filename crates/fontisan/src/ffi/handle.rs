//! Opaque font handles: one open parses (or decodes) the source once and keeps
//! the borrowed/owned font plus the derived read, outline, glyph-map and audit
//! results for every later call.
//!
//! A handle is immutable after open: every operation takes `&self` and fills
//! `OnceLock`/`Mutex` caches, so concurrent calls from several threads are
//! safe and all observe the same parsed state. The caller owns the returned
//! pointer and releases it with [`fontisan_handle_close`]; the source bytes are
//! copied at open, so the caller may free them immediately afterwards.
use super::params;
use super::read_ops::{READ_FLAG_LAZY, READ_FLAG_METADATA, failed, pack};
use super::{FfiError, FontisanHeader, FontisanRequest, FontisanResult, FontisanStatus};
use crate::audit::{Report, Stage};
use crate::sfnt::{
    Error, Font, LoadingMode, Options, OutlineHashes, detect_format, face_count, outline_hashes_for,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

/// `flags` bit of [`FontisanHandleOptions`]: `mode: :metadata` (clear = `:full`).
pub const HANDLE_FLAG_METADATA: u32 = READ_FLAG_METADATA;
/// `flags` bit of [`FontisanHandleOptions`]: `lazy: true` (clear = eager).
pub const HANDLE_FLAG_LAZY: u32 = READ_FLAG_LAZY;

/// Opaque magic stored in every live handle, so a pointer that did not come
/// from [`fontisan_handle_open`] is rejected instead of cast.
const HANDLE_MAGIC: u64 = 0x4653_414E_4841_4E44; // "FSANHAND"

/// Upper bound on cached audit profiles per handle (the registry has fewer).
const AUDIT_CACHE_LIMIT: usize = 64;

const FULL_EAGER: Options = Options {
    mode: LoadingMode::Full,
    lazy: false,
};

/// Arguments to [`fontisan_handle_open`]. The header is validated first, like
/// every ABI struct; `source` is copied into the handle.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FontisanHandleOptions {
    pub header: FontisanHeader,
    pub source: *const u8,
    pub source_len: usize,
    /// Collection member to open (0 for a single font).
    pub face_index: u32,
    /// [`HANDLE_FLAG_METADATA`] | [`HANDLE_FLAG_LAZY`].
    pub flags: u32,
}

/// Opaque handle exported to C (`typedef struct fontisan_handle`). Its layout
/// is private; callers only pass the pointer back to the handle entry points.
pub struct FontisanHandle {
    magic: u64,
    inner: HandleInner,
}

struct HandleInner {
    // Declared before `source` so both fonts drop before the Arc allocation
    // they borrow from (Rust drops struct fields in declaration order).
    font: Font<'static>,
    full_font: OnceLock<Result<Font<'static>, Error>>,
    source: Arc<[u8]>,
    face_index: usize,
    open_flags: u32,
    options: Options,
    sha256: OnceLock<String>,
    read_row: OnceLock<Result<Vec<u8>, FfiError>>,
    outline_hashes: OnceLock<Result<OutlineHashes, FfiError>>,
    glyph_map: OnceLock<Result<BTreeMap<u32, u32>, FfiError>>,
    audit_reports: Mutex<HashMap<Option<String>, Report>>,
}

/// Load `source` with a `'static` view of the handle-owned Arc allocation.
///
/// # Safety
/// The returned `Font` borrows the Arc allocation. It must be dropped before
/// the `Arc` (the caller stores it in a field declared before the Arc, as in
/// `HandleInner`) and the allocation must never be mutated.
fn load_font_shared(
    source: &Arc<[u8]>,
    face_index: usize,
    options: Options,
) -> Result<Font<'static>, Error> {
    let bytes: &[u8] = source.as_ref();
    let view: &'static [u8] = if bytes.is_empty() {
        &[]
    } else {
        // SAFETY: `source` is an immutable `Arc<[u8]>` owned by the handle for
        // at least as long as the returned font (see field order in
        // `HandleInner`); the Arc allocation does not move when the Arc moves.
        unsafe { std::slice::from_raw_parts(bytes.as_ptr(), bytes.len()) }
    };
    Font::load(view, face_index, options)
}

fn outline_load_failure(e: Error) -> FfiError {
    let e = crate::t1::read_surface_if_type1(e);
    FfiError::new(
        FontisanStatus::ConvertFailed,
        format!("{}: {}", e.class.ruby_name(), e.message),
    )
    .with_kind(e.kind())
}

impl HandleInner {
    fn open(source: &[u8], face_index: usize, flags: u32) -> Result<Self, FfiError> {
        if flags & !(HANDLE_FLAG_METADATA | HANDLE_FLAG_LAZY) != 0 {
            return Err(params::bad(format!("unknown handle flags {flags:#x}")));
        }
        if let Some(format) = detect_format(source) {
            if let Some(count) = face_count(source) {
                if face_index >= count && !format.is_collection() {
                    return Err(params::bad(format!(
                        "face index {face_index} out of range (font has {count} face)"
                    )));
                }
            }
        }
        let options = Options {
            mode: if flags & HANDLE_FLAG_METADATA != 0 {
                LoadingMode::Metadata
            } else {
                LoadingMode::Full
            },
            lazy: flags & HANDLE_FLAG_LAZY != 0,
        };
        let source: Arc<[u8]> = Arc::from(source);
        let font = load_font_shared(&source, face_index, options)
            .map_err(crate::t1::read_surface_if_type1)
            .map_err(|e| failed(&e))?;
        Ok(Self {
            font,
            full_font: OnceLock::new(),
            source,
            face_index,
            open_flags: flags,
            options,
            sha256: OnceLock::new(),
            read_row: OnceLock::new(),
            outline_hashes: OnceLock::new(),
            glyph_map: OnceLock::new(),
            audit_reports: Mutex::new(HashMap::new()),
        })
    }

    fn sha256(&self) -> &str {
        self.sha256
            .get_or_init(|| crate::read::file_digest(self.source.as_ref()))
    }

    /// The full/eager font that stateless outline/glyph-id/audit ops load. A
    /// handle opened full/eager reuses its primary parse; a metadata/lazy
    /// handle parses this view once on first use.
    fn full_font(&self) -> Result<&Font<'static>, Error> {
        if self.options == FULL_EAGER {
            return Ok(&self.font);
        }
        let loaded = self
            .full_font
            .get_or_init(|| load_font_shared(&self.source, self.face_index, FULL_EAGER));
        match loaded {
            Ok(font) => Ok(font),
            Err(e) => Err(e.clone()),
        }
    }

    fn read_row(&self) -> Result<Vec<u8>, FfiError> {
        let cached = self.read_row.get_or_init(|| {
            #[cfg(test)]
            READ_COMPUTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let row = crate::read::read_face_digested(self.sha256(), &self.font, self.face_index)
                .map_err(|e| failed(&e))?;
            Ok(pack(&[row]))
        });
        cached.clone()
    }

    fn outline_hashes(&self) -> Result<OutlineHashes, FfiError> {
        let cached = self.outline_hashes.get_or_init(|| {
            #[cfg(test)]
            OUTLINE_COMPUTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let full = self.full_font().map_err(outline_load_failure)?;
            outline_hashes_for(full).map_err(|e| {
                FfiError::new(FontisanStatus::ConvertFailed, e.to_string()).with_kind(e.kind())
            })
        });
        cached.clone()
    }

    fn glyph_map(&self) -> Result<&BTreeMap<u32, u32>, FfiError> {
        let cached = self.glyph_map.get_or_init(|| {
            #[cfg(test)]
            GLYPH_MAP_COMPUTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let full = self.full_font().map_err(|e| {
                let e = crate::t1::glyph_surface_if_type1(e);
                FfiError::new(
                    FontisanStatus::ConvertFailed,
                    format!("{}: {}", e.class.ruby_name(), e.message),
                )
                .with_kind(e.kind())
            })?;
            match full.cmap() {
                Ok(None) => Err(FfiError::new(
                    FontisanStatus::ConvertFailed,
                    "Fontisan::MissingTableError: Required table 'cmap' not found in font",
                )
                .with_kind(crate::ErrorKind::MissingTable)),
                Ok(Some(cmap)) => Ok(cmap.mappings().into_iter().collect()),
                // Ruby's `gids_for` rescues a cmap parse error to an empty map.
                Err(_) => Ok(BTreeMap::new()),
            }
        });
        match cached {
            Ok(map) => Ok(map),
            Err(e) => Err(e.clone()),
        }
    }

    fn audit_report(&self, profile: Option<&str>, source_file: &str) -> Result<Report, FfiError> {
        let key = profile.map(str::to_owned);
        if let Some(cached) = self
            .audit_reports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            let mut report = cached.clone();
            report.source_file = source_file.to_owned();
            return Ok(report);
        }
        #[cfg(test)]
        AUDIT_COMPUTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let full = self.full_font().map_err(|e| {
            let e = crate::t1::read_surface_if_type1(e);
            params::audit_failure(&e, Stage::Load)
        })?;
        let is_collection = detect_format(self.source.as_ref()).is_some_and(|f| f.is_collection());
        let font_index = is_collection.then_some(self.face_index);
        let num_fonts = if is_collection {
            face_count(self.source.as_ref()).unwrap_or(0)
        } else {
            1
        };
        let report = crate::audit::build_report(
            full,
            self.source.as_ref(),
            self.sha256(),
            source_file,
            font_index,
            num_fonts,
            profile,
        )
        .map_err(|e| params::audit_failure(&e, Stage::Report))?;
        let mut cache = self.audit_reports.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() < AUDIT_CACHE_LIMIT {
            cache.insert(key, report.clone());
        }
        Ok(report)
    }

    fn call(&self, req: &FontisanRequest) -> Result<Vec<u8>, FfiError> {
        let input = unsafe { request_bytes(req) }?;
        match req.op {
            super::OP_READ => {
                if req.flags != 0 && req.flags != self.open_flags {
                    return Err(params::bad(format!(
                        "handle read flags {:#x} do not match the handle open flags {:#x}",
                        req.flags, self.open_flags
                    )));
                }
                if !input.is_empty() {
                    return Err(params::bad("handle read takes no input"));
                }
                self.read_row()
            }
            super::OP_OUTLINE_HASHES => {
                if !input.is_empty() {
                    return Err(params::bad("handle outline hashes takes no input"));
                }
                self.outline_hashes()
                    .map(|row| row.to_json().render().into_bytes())
            }
            super::OP_GLYPH_IDS => {
                let (name, codepoints, rest) = params::glyph_ids_params(input)?;
                if !rest.is_empty() {
                    return Err(params::bad(
                        "handle glyph_ids input has unexpected trailing bytes",
                    ));
                }
                let map = self.glyph_map()?;
                let gids: BTreeSet<u32> = codepoints
                    .iter()
                    .filter_map(|c| map.get(c).copied())
                    .collect();
                if gids.is_empty() {
                    return Err(FfiError::new(
                        FontisanStatus::ConvertFailed,
                        format!(
                            "Fontisan::Error: None of the requested characters exist in {name}"
                        ),
                    )
                    .with_kind(crate::ErrorKind::Other));
                }
                let mut payload = Vec::with_capacity(gids.len() * 4);
                for gid in gids {
                    payload.extend_from_slice(&gid.to_be_bytes());
                }
                Ok(payload)
            }
            super::OP_AUDIT => {
                let (profile, rest) = params::audit_profile(input, req.flags)?;
                let (name, rest) = params::split_audit_name(rest)?;
                if !rest.is_empty() {
                    return Err(params::bad(
                        "handle audit input has unexpected trailing bytes",
                    ));
                }
                let report = self.audit_report(profile, name)?;
                Ok(pack(&[report.to_json()]))
            }
            super::OP_CONVERT => {
                let (param, source_hint, ts, rest) = params::convert_prefix(input)?;
                if !rest.is_empty() {
                    return Err(params::bad(
                        "handle convert input must be exactly the 16-byte parameter prefix",
                    ));
                }
                let target = crate::convert::Target::from_code(param).ok_or_else(|| {
                    FfiError::new(
                        FontisanStatus::InvalidArgument,
                        format!("unknown target {param}"),
                    )
                })?;
                crate::convert::convert(self.source.as_ref(), target, source_hint, ts).map_err(
                    |e| {
                        FfiError::new(FontisanStatus::ConvertFailed, e.to_string())
                            .with_kind(e.kind())
                    },
                )
            }
            super::OP_SUBSET => {
                let (profile, gids, axes, rest) = params::subset_params(input)?;
                if !rest.is_empty() {
                    return Err(params::bad(
                        "handle subset input has unexpected trailing bytes",
                    ));
                }
                let layout = req.flags & super::SUBSET_FLAG_LEGACY == 0;
                crate::subset::subset_with_axes_raw(
                    self.source.as_ref(),
                    &gids,
                    profile,
                    layout,
                    &axes,
                )
                .map_err(|e| {
                    FfiError::new(FontisanStatus::ConvertFailed, e.to_string()).with_kind(e.kind())
                })
            }
            super::OP_INSTANCE => {
                let (coords, rest) = params::instance_params(input)?;
                if !rest.is_empty() {
                    return Err(params::bad(
                        "handle instance input has unexpected trailing bytes",
                    ));
                }
                crate::instance::instance(self.source.as_ref(), &coords).map_err(|e| {
                    FfiError::new(FontisanStatus::ConvertFailed, e.to_string()).with_kind(e.kind())
                })
            }
            super::OP_FACE_FACTS => {
                if !input.is_empty() {
                    return Err(params::bad("handle face facts takes no input"));
                }
                let full = self.full_font().map_err(outline_load_failure)?;
                Ok(full.face_facts_json().render().into_bytes())
            }
            super::OP_INSTANCE_PSNAME => {
                let (coords, rest) = super::facts_ops::parse_coords(input)?;
                if !rest.is_empty() {
                    return Err(params::bad(
                        "handle instance psname input has unexpected trailing bytes",
                    ));
                }
                let full = self.full_font().map_err(outline_load_failure)?;
                Ok(full
                    .instance_postscript_name(&coords)
                    .unwrap_or_default()
                    .into_bytes())
            }
            super::OP_SHAPE_TEXT => {
                let params = super::facts_ops::parse_shape_params(input)?;
                let full = self.full_font().map_err(outline_load_failure)?;
                super::facts_ops::shape_glyphs_json(full, &params)
            }
            op => Err(FfiError::new(
                FontisanStatus::UnknownOp,
                format!("op {op} is not a handle operation"),
            )),
        }
    }
}

/// Read the request's input bytes, rejecting null-with-length like every op.
unsafe fn request_bytes<'a>(req: &FontisanRequest) -> Result<&'a [u8], FfiError> {
    if req.input.is_null() && req.input_len != 0 {
        return Err(FfiError::new(
            FontisanStatus::InvalidArgument,
            "input is null with non-zero length",
        ));
    }
    if req.input_len == 0 {
        Ok(&[])
    } else {
        Ok(unsafe { std::slice::from_raw_parts(req.input, req.input_len) })
    }
}

unsafe fn handle_ref<'a>(handle: *const FontisanHandle) -> Result<&'a FontisanHandle, FfiError> {
    if handle.is_null() {
        return Err(FfiError::new(FontisanStatus::NullPointer, "handle is null"));
    }
    let magic = unsafe { std::ptr::addr_of!((*handle).magic).read() };
    if magic != HANDLE_MAGIC {
        return Err(FfiError::new(
            FontisanStatus::InvalidHandle,
            format!("invalid handle magic {magic:#018x}"),
        ));
    }
    Ok(unsafe { &*handle })
}

unsafe fn open_handle(
    options: *const FontisanHandleOptions,
) -> Result<*mut FontisanHandle, FfiError> {
    if options.is_null() {
        return Err(FfiError::new(
            FontisanStatus::NullPointer,
            "handle options is null",
        ));
    }
    // Read only the header first: a stale caller's struct may be smaller.
    let header = unsafe { options.cast::<FontisanHeader>().read() };
    header.check::<FontisanHandleOptions>()?;
    let options = unsafe { options.read() };
    if options.source.is_null() && options.source_len != 0 {
        return Err(FfiError::new(
            FontisanStatus::InvalidArgument,
            "source is null with non-zero length",
        ));
    }
    let source: &[u8] = if options.source_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(options.source, options.source_len) }
    };
    let inner = HandleInner::open(source, options.face_index as usize, options.flags)?;
    Ok(Box::into_raw(Box::new(FontisanHandle {
        magic: HANDLE_MAGIC,
        inner,
    })))
}

/// Opens a font handle over `options.source`. On success `*out_handle` receives
/// the opaque handle (release with [`fontisan_handle_close`]) and `out_result`,
/// when non-null, receives a result block that the caller frees with
/// [`fontisan_result_free`]. On failure `*out_handle` is null and the result
/// block carries the existing error row. The source bytes are copied: the
/// caller may free them as soon as this returns.
///
/// # Safety
/// `options` must be null or point to a readable [`FontisanHandleOptions`] (at
/// least its header); `out_handle` and `out_result` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fontisan_handle_open(
    options: *const FontisanHandleOptions,
    out_handle: *mut *mut FontisanHandle,
    out_result: *mut *mut FontisanResult,
) -> i32 {
    if out_handle.is_null() {
        return super::finish_result(
            out_result,
            Err(FfiError::new(
                FontisanStatus::NullPointer,
                "out_handle is null",
            )),
        );
    }
    unsafe { *out_handle = std::ptr::null_mut() };
    let outcome = super::guard_value(|| unsafe { open_handle(options) }).and_then(|result| result);
    match outcome {
        Ok(handle) => {
            unsafe { *out_handle = handle };
            super::finish_result(out_result, Ok(Vec::new()))
        }
        Err(e) => super::finish_result(out_result, Err(e)),
    }
}

/// Runs one handle operation. `req.op` is one of the stateless op codes with
/// its input stripped of the font bytes (the handle supplies the source):
///
/// * `OP_READ` — no input, flags 0 or the open flags; one read row for the
///   handle's face (packed rows payload).
/// * `OP_OUTLINE_HASHES` — no input; the face's `{"kind","hashes"}` JSON.
/// * `OP_GLYPH_IDS` — basename + codepoint list (no font bytes).
/// * `OP_AUDIT` — optional profile prefix + source name (no font bytes).
/// * `OP_CONVERT` — the 16-byte target/source-hint/timestamp prefix.
/// * `OP_SUBSET` — the 16-byte profile/glyph-count prefix + glyph ids.
/// * `OP_INSTANCE` — the axis list.
/// * `OP_FACE_FACTS` — no input; the face facts JSON of the handle's face.
/// * `OP_INSTANCE_PSNAME` — `u32 BE axis count N`, N x (tag[4], i32 BE 16.16).
/// * `OP_SHAPE_TEXT` — the shape parameters (flags, feature count, language
///   length, map mode, features, language, text); the handle supplies the font.
///
/// Convert/subset/instance operate on the handle's source bytes with the same
/// semantics as the stateless ops; read/outline/glyph_ids/audit use the
/// handle's selected face (face 0 matches the stateless face-0 behavior).
///
/// # Safety
/// `handle` must come from [`fontisan_handle_open`] and stay open for the call;
/// `req` per [`fontisan_call`]; `out` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fontisan_handle_call(
    handle: *const FontisanHandle,
    req: *const FontisanRequest,
    out: *mut *mut FontisanResult,
) -> i32 {
    if out.is_null() {
        return FontisanStatus::NullPointer as i32;
    }
    let outcome = super::guard(|| {
        let handle = unsafe { handle_ref(handle) }?;
        let req = unsafe { super::request_from_ptr(req) }?;
        handle.inner.call(&req)
    });
    super::finish_result(out, outcome)
}

/// Frees a handle. Null is a no-op. The handle must not be used after this
/// call, and no concurrent call may still be running on it.
///
/// # Safety
/// `handle` must come from [`fontisan_handle_open`] and be closed at most once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fontisan_handle_close(handle: *mut FontisanHandle) {
    if handle.is_null() {
        return;
    }
    let magic = unsafe { std::ptr::addr_of!((*handle).magic).read() };
    if magic != HANDLE_MAGIC {
        return;
    }
    unsafe { std::ptr::addr_of_mut!((*handle).magic).write(0) };
    drop(unsafe { Box::from_raw(handle) });
}

#[cfg(test)]
static READ_COMPUTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
static OUTLINE_COMPUTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
static GLYPH_MAP_COMPUTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
static AUDIT_COMPUTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    /// One empty sfnt face: loads, reads, audits and has no outlines/cmap.
    fn empty_sfnt() -> Vec<u8> {
        vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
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

    #[test]
    fn handle_is_send_and_sync() {
        fn assert_sync<T: Send + Sync>() {}
        assert_sync::<FontisanHandle>();
    }

    #[test]
    fn repeated_handle_ops_use_cached_parses() {
        let bytes = empty_sfnt();
        let inner = HandleInner::open(&bytes, 0, 0).expect("open");

        READ_COMPUTED.store(0, Ordering::SeqCst);
        let first = inner
            .call(&request(super::super::OP_READ, 0, &[]))
            .expect("read");
        for _ in 0..2 {
            let again = inner
                .call(&request(super::super::OP_READ, 0, &[]))
                .expect("read");
            assert_eq!(first, again);
        }
        assert_eq!(READ_COMPUTED.load(Ordering::SeqCst), 1);

        OUTLINE_COMPUTED.store(0, Ordering::SeqCst);
        let a = inner
            .call(&request(super::super::OP_OUTLINE_HASHES, 0, &[]))
            .unwrap();
        let b = inner
            .call(&request(super::super::OP_OUTLINE_HASHES, 0, &[]))
            .unwrap();
        assert_eq!(a, b);
        assert_eq!(OUTLINE_COMPUTED.load(Ordering::SeqCst), 1);

        GLYPH_MAP_COMPUTED.store(0, Ordering::SeqCst);
        let glyph_input = {
            let name = b"x.ttf";
            let mut v = (name.len() as u32).to_be_bytes().to_vec();
            v.extend_from_slice(name);
            v.extend_from_slice(&1u32.to_be_bytes());
            v.extend_from_slice(&65u32.to_be_bytes());
            v
        };
        let a = inner
            .call(&request(super::super::OP_GLYPH_IDS, 0, &glyph_input))
            .unwrap_err();
        let b = inner
            .call(&request(super::super::OP_GLYPH_IDS, 0, &glyph_input))
            .unwrap_err();
        assert_eq!(a.status, b.status);
        assert_eq!(a.message, b.message);
        assert_eq!(GLYPH_MAP_COMPUTED.load(Ordering::SeqCst), 1);

        // Audit: same profile reuses the cached report; a new profile computes.
        AUDIT_COMPUTED.store(0, Ordering::SeqCst);
        let audit_input = {
            let name = b"x.ttf";
            let mut v = (name.len() as u32).to_be_bytes().to_vec();
            v.extend_from_slice(name);
            v
        };
        let first = inner
            .call(&request(super::super::OP_AUDIT, 0, &audit_input))
            .unwrap();
        let second = inner
            .call(&request(super::super::OP_AUDIT, 0, &audit_input))
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(AUDIT_COMPUTED.load(Ordering::SeqCst), 1);
        // A different source name reuses the cached report and rewrites only
        // the report's source_file field.
        let other_name = {
            let name = b"y.ttf";
            let mut v = (name.len() as u32).to_be_bytes().to_vec();
            v.extend_from_slice(name);
            v
        };
        let renamed = inner
            .call(&request(super::super::OP_AUDIT, 0, &other_name))
            .unwrap();
        assert_ne!(first, renamed);
        assert_eq!(AUDIT_COMPUTED.load(Ordering::SeqCst), 1);
        let validated = inner
            .call(&request(
                super::super::OP_AUDIT,
                super::super::AUDIT_FLAG_VALIDATE,
                &audit_input,
            ))
            .unwrap();
        assert_ne!(first, validated);
        assert_eq!(AUDIT_COMPUTED.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn open_rejects_bad_flags_and_face_index() {
        let bytes = empty_sfnt();
        let err = HandleInner::open(&bytes, 1, 0).map(|_| ()).unwrap_err();
        assert_eq!(err.status, FontisanStatus::InvalidArgument);
        assert!(err.message.contains("out of range"), "{}", err.message);
        let err = HandleInner::open(&bytes, 0, 1 << 20)
            .map(|_| ())
            .unwrap_err();
        assert_eq!(err.status, FontisanStatus::InvalidArgument);
        assert!(
            err.message.contains("unknown handle flags"),
            "{}",
            err.message
        );
        let err = HandleInner::open(&[], 0, 0).map(|_| ()).unwrap_err();
        assert_eq!(err.status, FontisanStatus::ReadFailed);
    }
}
