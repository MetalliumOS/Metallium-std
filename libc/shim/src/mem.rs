//! `malloc` and its family, on std's heap (so C and Rust share one). Every block has a 16-byte header before it: where the allocation really starts and
//! how long it is, which is all `free` and `realloc` need (and what makes aligned allocations possible).
use std::alloc::{alloc, alloc_zeroed, dealloc, Layout};
use std::ffi::{c_int, c_void};

const HEAD: usize = 16;

unsafe fn make(size: usize, align: usize, zero: bool) -> *mut c_void {
    let align = align.max(HEAD);
    let Some(total) = size.checked_add(HEAD + align) else {
        super::errno::set_errno(super::errno::ENOMEM);
        return std::ptr::null_mut();
    };
    let layout = Layout::from_size_align(total, HEAD).unwrap();
    let base = unsafe { if zero { alloc_zeroed(layout) } else { alloc(layout) } };
    if base.is_null() {
        super::errno::set_errno(super::errno::ENOMEM);
        return std::ptr::null_mut();
    }
    let user = (base as usize + HEAD).next_multiple_of(align);
    unsafe {
        *((user - HEAD) as *mut usize) = base as usize;
        *((user - HEAD + 8) as *mut usize) = total;
    }
    user as *mut c_void
}

/// (start of the allocation, its size, the size the user may use)
unsafe fn head(p: *mut c_void) -> (*mut u8, usize, usize) {
    let (base, total) = unsafe { (*((p as usize - HEAD) as *const usize), *((p as usize - HEAD + 8) as *const usize)) };
    (base as *mut u8, total, total - (p as usize - base))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    unsafe { make(size, HEAD, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
    match n.checked_mul(size) {
        Some(t) => unsafe { make(t, HEAD, true) },
        None => {
            super::errno::set_errno(super::errno::ENOMEM);
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    let (base, total, _) = unsafe { head(p) };
    unsafe { dealloc(base, Layout::from_size_align(total, HEAD).unwrap()) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() {
        return unsafe { malloc(size) };
    }
    if size == 0 {
        unsafe { free(p) };
        return std::ptr::null_mut();
    }
    let (_, _, usable) = unsafe { head(p) };
    if size <= usable {
        return p;
    }
    let n = unsafe { malloc(size) };
    if !n.is_null() {
        unsafe {
            std::ptr::copy_nonoverlapping(p as *const u8, n as *mut u8, usable.min(size));
            free(p);
        }
    }
    n
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aligned_alloc(align: usize, size: usize) -> *mut c_void {
    if !align.is_power_of_two() {
        super::errno::set_errno(super::errno::EINVAL);
        return std::ptr::null_mut();
    }
    unsafe { make(size, align, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memalign(align: usize, size: usize) -> *mut c_void {
    unsafe { aligned_alloc(align, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_memalign(out: *mut *mut c_void, align: usize, size: usize) -> c_int {
    if !align.is_power_of_two() || align % size_of::<usize>() != 0 {
        return super::errno::EINVAL;
    }
    let p = unsafe { make(size, align, false) };
    if p.is_null() {
        return super::errno::ENOMEM;
    }
    unsafe { *out = p };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc_usable_size(p: *mut c_void) -> usize {
    if p.is_null() { 0 } else { unsafe { head(p).2 } }
}
