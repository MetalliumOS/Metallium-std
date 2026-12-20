//! MetalliumOS: the heap. dlmalloc, which takes its memory from the program's heap window (`HEAP_GROW`: whole pages,
//! each call's right after the last, so dlmalloc joins them into one segment). Memory is not given back to the kernel.
// FIXME(static_mut_refs): use raw pointers instead of references
#![allow(static_mut_refs)]

use crate::alloc::Layout;
use crate::sys::pal::abi::{self, RawLock};

const PAGE: usize = 4096;

struct Heap;

// SAFETY: the regions handed out are fresh pages of the heap window that nothing else uses; nothing is ever freed or moved.
unsafe impl dlmalloc::Allocator for Heap {
    fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
        let pages = size.div_ceil(PAGE);
        let r = abi::svc(abi::HEAP_GROW, pages as u64, 0, 0, 0, 0)[0] as i64;
        if r <= 0 {
            return (crate::ptr::null_mut(), 0, 0);
        }
        (crate::ptr::with_exposed_provenance_mut(r as usize), pages * PAGE, 0)
    }
    fn remap(&self, _ptr: *mut u8, _oldsize: usize, _newsize: usize, _can_move: bool) -> *mut u8 {
        crate::ptr::null_mut()
    }
    fn free_part(&self, _ptr: *mut u8, _oldsize: usize, _newsize: usize) -> bool {
        false
    }
    fn free(&self, _ptr: *mut u8, _size: usize) -> bool {
        false
    }
    fn can_release_part(&self, _flags: u32) -> bool {
        false
    }
    fn allocates_zeros(&self) -> bool {
        true
    }
    fn page_size(&self) -> usize {
        PAGE
    }
}

static mut DLMALLOC: dlmalloc::Dlmalloc<Heap> = dlmalloc::Dlmalloc::new_with_allocator(Heap);
static LOCK: RawLock = RawLock::new();

#[inline]
pub unsafe fn alloc(layout: Layout) -> *mut u8 {
    let _lock = LOCK.lock();
    // SAFETY: the lock gives unique access; the preconditions are the trait method's.
    unsafe { DLMALLOC.malloc(layout.size(), layout.align()) }
}

#[inline]
pub unsafe fn alloc_zeroed(layout: Layout) -> *mut u8 {
    let _lock = LOCK.lock();
    // SAFETY: as `alloc`.
    unsafe { DLMALLOC.calloc(layout.size(), layout.align()) }
}

#[inline]
pub unsafe fn dealloc(ptr: *mut u8, layout: Layout) {
    let _lock = LOCK.lock();
    // SAFETY: as `alloc`.
    unsafe { DLMALLOC.free(ptr, layout.size(), layout.align()) }
}

#[inline]
pub unsafe fn realloc(ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    let _lock = LOCK.lock();
    // SAFETY: as `alloc`.
    unsafe { DLMALLOC.realloc(ptr, layout.size(), layout.align(), new_size) }
}
