//! Memory model leak check with a counting allocator: runs on every platform
//! and toolchain. Single test in its own binary so no other thread allocates
//! concurrently. CI additionally runs the ffi suites under AddressSanitizer.
use fontisan::ffi::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr;
use std::sync::atomic::{AtomicIsize, Ordering};

struct Counting;
static LIVE: AtomicIsize = AtomicIsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        LIVE.fetch_add(1, Ordering::SeqCst);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static A: Counting = Counting;

fn request(op: u32, input: &[u8]) -> FontisanRequest {
    FontisanRequest {
        header: FontisanHeader::current::<FontisanRequest>(),
        op,
        flags: 0,
        input: input.as_ptr(),
        input_len: input.len(),
    }
}

fn call(req: &FontisanRequest) -> (i32, *mut FontisanResult) {
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_call(req, &mut out) };
    (status, out)
}

/// A minimal valid sfnt: one empty face, enough to open and read a handle.
fn empty_sfnt() -> Vec<u8> {
    vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}

fn handle_round_trip(bytes: &[u8]) {
    let opts = FontisanHandleOptions {
        header: FontisanHeader::current::<FontisanHandleOptions>(),
        source: bytes.as_ptr(),
        source_len: bytes.len(),
        face_index: 0,
        flags: 0,
    };
    let mut handle = ptr::null_mut();
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { fontisan_handle_open(&opts, &mut handle, &mut out) },
        0
    );
    assert!(!handle.is_null());
    unsafe { fontisan_result_free(out) };
    let call = |op: u32, flags: u32, input: &[u8]| {
        let req = FontisanRequest {
            header: FontisanHeader::current::<FontisanRequest>(),
            op,
            flags,
            input: input.as_ptr(),
            input_len: input.len(),
        };
        let mut out = ptr::null_mut();
        let _ = unsafe { fontisan_handle_call(handle, &req, &mut out) };
        unsafe { fontisan_result_free(out) };
    };
    call(OP_READ, 0, &[]);
    call(OP_READ, 0, &[]);
    call(OP_OUTLINE_HASHES, 0, &[]);
    let audit = {
        let name = b"x.ttf";
        let mut v = (name.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(name);
        v
    };
    call(OP_AUDIT, AUDIT_FLAG_VALIDATE, &audit);
    unsafe { fontisan_handle_close(handle) };
}

#[test]
fn memory_model_is_leak_free() {
    // Warm up lazily-initialised std/engine state, then require zero net allocations.
    let (_, out) = call(&request(OP_ECHO, b"warm"));
    unsafe { fontisan_result_free(out) };
    let font = empty_sfnt();
    handle_round_trip(&font);
    let path = b"/nonexistent/fontisan/leak/none.ttf";
    let mut batch_out = ptr::null_mut();
    let batch_opts = FontisanBatchOptions {
        header: FontisanHeader::current::<FontisanBatchOptions>(),
        op: OP_SCAN,
        flags: 0,
        workers: 1,
        reserved: 0,
        input: path.as_ptr(),
        input_len: path.len(),
    };
    assert_eq!(unsafe { fontisan_batch(&batch_opts, &mut batch_out) }, 0);
    unsafe { fontisan_result_free(batch_out) };

    let before = LIVE.load(Ordering::SeqCst);
    for i in 0..1000u32 {
        let data = vec![i as u8; (i % 97) as usize];
        let mut req = request(OP_ECHO, &data);
        if i % 3 == 0 {
            req.header.abi_version = 0; // error path allocates a message
        }
        let (_, out) = call(&req);
        unsafe { fontisan_result_free(out) };
    }
    // Handle open/use/close and batch calls balance every allocation.
    for _ in 0..100 {
        handle_round_trip(&font);
    }
    let mut batch_out = ptr::null_mut();
    assert_eq!(unsafe { fontisan_batch(&batch_opts, &mut batch_out) }, 0);
    unsafe { fontisan_result_free(batch_out) };
    // Error opens allocate a result row that the caller frees.
    let opts = FontisanHandleOptions {
        header: FontisanHeader::current::<FontisanHandleOptions>(),
        source: font.as_ptr(),
        source_len: font.len(),
        face_index: 9,
        flags: 0,
    };
    let mut handle = ptr::null_mut();
    let mut out = ptr::null_mut();
    let status = unsafe { fontisan_handle_open(&opts, &mut handle, &mut out) };
    assert_ne!(status, 0);
    assert!(handle.is_null());
    unsafe { fontisan_result_free(out) };

    let after = LIVE.load(Ordering::SeqCst);
    // `data` above is freed by the loop; only engine blocks could remain.
    assert_eq!(
        after,
        before,
        "engine leaked {} allocations",
        after - before
    );
}
