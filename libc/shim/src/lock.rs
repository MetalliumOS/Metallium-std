//! picolibc's retargetable locks (`struct __lock *`): the library locks its stdio files, the environment and the like with these.
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

pub struct Lock {
    /// 0 free; else the owner's id (the address of a thread-local).
    owner: AtomicUsize,
    depth: AtomicU32,
}

fn me() -> usize {
    thread_local! { static ID: u8 = const { 0 }; }
    ID.with(|i| i as *const u8 as usize)
}

type Handle = *mut Lock;

/// The one lock picolibc's `__LIBC_LOCK` takes: an object whose address is passed (picolibc's own definition is left out of the library copy: `build-libc.sh`).
#[unsafe(no_mangle)]
pub static __lock___libc_recursive_mutex: Lock = Lock { owner: AtomicUsize::new(0), depth: AtomicU32::new(0) };

fn new() -> Handle {
    Box::into_raw(Box::new(Lock { owner: AtomicUsize::new(0), depth: AtomicU32::new(0) }))
}

#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_init(l: *mut Handle) {
    unsafe { *l = new() };
}
#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_init_recursive(l: *mut Handle) {
    unsafe { *l = new() };
}
#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_close(l: Handle) {
    if !l.is_null() {
        drop(unsafe { Box::from_raw(l) });
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_close_recursive(l: Handle) {
    __retarget_lock_close(l)
}

fn acquire(l: Handle, wait: bool) -> bool {
    if l.is_null() {
        return true;
    }
    let l = unsafe { &*l };
    let id = me();
    if l.owner.load(Acquire) == id {
        l.depth.fetch_add(1, Relaxed);
        return true;
    }
    loop {
        if l.owner.compare_exchange(0, id, Acquire, Relaxed).is_ok() {
            l.depth.store(1, Relaxed);
            return true;
        }
        if !wait {
            return false;
        }
        std::thread::yield_now();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_acquire(l: Handle) {
    acquire(l, true);
}
#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_acquire_recursive(l: Handle) {
    acquire(l, true);
}
#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_try_acquire(l: Handle) -> i32 {
    (!acquire(l, false)) as i32
}
#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_try_acquire_recursive(l: Handle) -> i32 {
    (!acquire(l, false)) as i32
}
#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_release(l: Handle) {
    if l.is_null() {
        return;
    }
    let l = unsafe { &*l };
    if l.owner.load(Relaxed) == me() && l.depth.fetch_sub(1, Relaxed) == 1 {
        l.owner.store(0, Release);
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn __retarget_lock_release_recursive(l: Handle) {
    __retarget_lock_release(l)
}
