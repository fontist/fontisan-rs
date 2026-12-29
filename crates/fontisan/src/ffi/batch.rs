//! Bounded parallel batch ops: `scan` and `audit_dir` over a directory with a
//! configurable worker count and deterministic ordering.
//!
//! Files are discovered once (`scan::font_files`: recursive, sorted by path),
//! processed by at most [`MAX_BATCH_WORKERS`] threads, and their rows are
//! assembled in file order, so the packed-rows payload is byte-identical to
//! the stateless sequential ops for every worker count. A panic inside one
//! item is caught, the remaining items finish, and the call fails with the
//! existing `Panic` error row (the first panicking file in path order).
use super::params;
use super::read_ops::{pack, path_arg, walk_failed};
use super::{FfiError, FontisanHeader, FontisanResult, FontisanStatus};
use crate::json::Json;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Hard upper bound on worker threads; larger requests are clipped to this.
pub const MAX_BATCH_WORKERS: u32 = 64;
/// Worker count used when `workers == 0`: the available parallelism, capped.
pub const DEFAULT_BATCH_WORKERS: u32 = 8;

/// Arguments to [`fontisan_batch`]. `op` is [`super::OP_SCAN`] or
/// [`super::OP_AUDIT_DIR`]; `flags` carries the audit flags for `OP_AUDIT_DIR`
/// (`OP_SCAN` ignores them, like the stateless op); `workers == 0` selects the
/// default worker count and values above [`MAX_BATCH_WORKERS`] are clipped.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FontisanBatchOptions {
    pub header: FontisanHeader,
    pub op: u32,
    pub flags: u32,
    pub workers: u32,
    pub reserved: u32,
    pub input: *const u8,
    pub input_len: usize,
}

impl Default for FontisanBatchOptions {
    fn default() -> Self {
        Self {
            header: FontisanHeader::current::<Self>(),
            op: 0,
            flags: 0,
            workers: 0,
            reserved: 0,
            input: std::ptr::null(),
            input_len: 0,
        }
    }
}

/// Worker count actually used for `items` files.
pub(super) fn effective_workers(requested: u32, items: usize) -> usize {
    if items == 0 {
        return 0;
    }
    let workers = if requested == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1)
            .min(DEFAULT_BATCH_WORKERS)
    } else {
        requested.min(MAX_BATCH_WORKERS)
    };
    (workers.max(1) as usize).min(items)
}

type ItemOutcome = Result<Vec<Json>, String>;
type Slots = Mutex<Vec<Option<ItemOutcome>>>;

/// Process every file through `work` with `requested_workers` threads and pack
/// the rows in file order.
pub(super) fn run_batch<F>(
    files: &[PathBuf],
    requested_workers: u32,
    work: F,
) -> Result<Vec<u8>, FfiError>
where
    F: Fn(&Path) -> Vec<Json> + Sync,
{
    if files.is_empty() {
        return Ok(pack(&[]));
    }
    let workers = effective_workers(requested_workers, files.len());
    let task = |path: &Path| -> ItemOutcome {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(path))) {
            Ok(rows) => Ok(rows),
            Err(payload) => Err(super::panic_text(payload.as_ref())),
        }
    };
    let outcomes: Vec<ItemOutcome> = if workers <= 1 {
        files.iter().map(|path| task(path)).collect()
    } else {
        let slots: Slots = Mutex::new((0..files.len()).map(|_| None).collect());
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= files.len() {
                            break;
                        }
                        let outcome = task(&files[index]);
                        slots.lock().unwrap_or_else(|e| e.into_inner())[index] = Some(outcome);
                    }
                });
            }
        });
        slots
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .into_iter()
            .map(|slot| slot.expect("every batch item is filled exactly once"))
            .collect()
    };
    let mut rows = Vec::new();
    for outcome in outcomes {
        match outcome {
            Ok(part) => rows.extend(part),
            Err(message) => {
                return Err(FfiError::new(
                    FontisanStatus::Panic,
                    format!("engine panic: {message}"),
                ));
            }
        }
    }
    Ok(pack(&rows))
}

pub(super) fn dispatch(
    op: u32,
    flags: u32,
    requested_workers: u32,
    input: &[u8],
) -> Result<Vec<u8>, FfiError> {
    match op {
        super::OP_SCAN => {
            let path = path_arg(input)?;
            let files = crate::scan::font_files(path).map_err(|e| walk_failed(path, &e))?;
            run_batch(&files, requested_workers, |path| {
                crate::scan::scan_path(path)
                    .iter()
                    .map(|row| row.to_json())
                    .collect()
            })
        }
        super::OP_AUDIT_DIR => {
            let (profile, input) = params::audit_profile(input, flags)?;
            let path = path_arg(input)?;
            let files = crate::scan::font_files(path).map_err(|e| walk_failed(path, &e))?;
            run_batch(&files, requested_workers, |path| {
                vec![crate::audit::dir_row_profile(path, profile)]
            })
        }
        op => Err(FfiError::new(
            FontisanStatus::UnknownOp,
            format!("op {op} is not a batch operation"),
        )),
    }
}

unsafe fn dispatch_ptr(options: *const FontisanBatchOptions) -> Result<Vec<u8>, FfiError> {
    if options.is_null() {
        return Err(FfiError::new(
            FontisanStatus::NullPointer,
            "batch options is null",
        ));
    }
    let header = unsafe { options.cast::<FontisanHeader>().read() };
    header.check::<FontisanBatchOptions>()?;
    let options = unsafe { options.read() };
    if options.input.is_null() && options.input_len != 0 {
        return Err(FfiError::new(
            FontisanStatus::InvalidArgument,
            "input is null with non-zero length",
        ));
    }
    let input: &[u8] = if options.input_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(options.input, options.input_len) }
    };
    dispatch(options.op, options.flags, options.workers, input)
}

/// Runs a bounded parallel batch scan or directory audit. The result payload is
/// the same packed-rows payload as [`fontisan_call`] with `OP_SCAN` /
/// `OP_AUDIT_DIR`, in the same deterministic file order regardless of worker
/// count. Arguments and panics are reported through the usual result block and
/// error row.
///
/// # Safety
/// `options` must be null or point to a readable [`FontisanBatchOptions`] (at
/// least its header); `out` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fontisan_batch(
    options: *const FontisanBatchOptions,
    out: *mut *mut FontisanResult,
) -> i32 {
    if out.is_null() {
        return FontisanStatus::NullPointer as i32;
    }
    let outcome = super::guard(|| unsafe { dispatch_ptr(options) });
    super::finish_result(out, outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| PathBuf::from(format!("file-{i:02}")))
            .collect()
    }

    fn unpack_rows(payload: &[u8]) -> Vec<String> {
        let n = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
        let mut at = 4;
        let mut rows = Vec::new();
        for _ in 0..n {
            let len = u32::from_be_bytes(payload[at..at + 4].try_into().unwrap()) as usize;
            let text = std::str::from_utf8(&payload[at + 4..at + 4 + len]).unwrap();
            let json: serde_json::Value = serde_json::from_str(text).unwrap();
            rows.push(json["path"].as_str().unwrap().to_string());
            at += 4 + len;
        }
        assert_eq!(at, payload.len());
        rows
    }

    #[test]
    fn worker_count_is_bounded_and_clamped() {
        assert_eq!(effective_workers(0, 0), 0);
        assert_eq!(effective_workers(1, 5), 1);
        assert_eq!(effective_workers(4, 2), 2);
        assert_eq!(effective_workers(4, 100), 4);
        assert_eq!(
            effective_workers(1_000_000, 100),
            MAX_BATCH_WORKERS as usize
        );
        assert!(effective_workers(0, 100) <= DEFAULT_BATCH_WORKERS as usize);
    }

    #[test]
    fn parallel_results_are_deterministic_in_file_order() {
        let paths = files(25);
        let work = |path: &Path| {
            vec![Json::Obj(vec![(
                "path",
                Json::Str(path.to_string_lossy().into_owned()),
            )])]
        };
        let baseline = unpack_rows(&run_batch(&paths, 1, work).unwrap());
        assert_eq!(baseline.len(), 25);
        for workers in [0, 2, 3, 8, MAX_BATCH_WORKERS, 1000] {
            let got = unpack_rows(&run_batch(&paths, workers, work).unwrap());
            assert_eq!(got, baseline, "workers={workers}");
        }
        let expected: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(baseline, expected);
    }

    #[test]
    fn a_panicking_item_is_contained_and_reports_the_first_in_order() {
        let paths = files(8);
        let work = |path: &Path| {
            let name = path.to_string_lossy();
            if name == "file-03" {
                panic!("boom 3");
            }
            if name == "file-06" {
                panic!("boom 6");
            }
            vec![Json::Str(name.into_owned())]
        };
        for workers in [1, 4] {
            let err = run_batch(&paths, workers, work).unwrap_err();
            assert_eq!(err.status, FontisanStatus::Panic);
            assert_eq!(err.message, "engine panic: boom 3", "workers={workers}");
        }
    }

    #[test]
    fn unknown_batch_op_is_rejected() {
        let err = dispatch(super::super::OP_ECHO, 0, 1, b"x").unwrap_err();
        assert_eq!(err.status, FontisanStatus::UnknownOp);
    }
}
