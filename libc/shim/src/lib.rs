//! The POSIX layer under picolibc for MetalliumOS: written over Rust's std, which the std port implements on the kernel's services.
//! C programs link this staticlib (with `libc.a`) and start through `__wrap_main` (the link uses `--wrap=main`).
#![feature(metallium_ext)]
#![allow(non_camel_case_types, clippy::missing_safety_doc)]

use std::cell::Cell;
use std::ffi::{c_char, c_int, CStr, CString};

mod errno;
mod fd;
mod lock;
mod dir;
mod mem;
mod net;
mod start;
mod thread;
mod time;

/// A C string as a path (None: not UTF-8 or null).
pub(crate) unsafe fn path<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

thread_local! {
    pub(crate) static ERRNO: Cell<c_int> = const { Cell::new(0) };
}

pub(crate) fn leak_c(s: &[u8]) -> *mut c_char {
    CString::new(s.iter().copied().filter(|&b| b != 0).collect::<Vec<u8>>()).unwrap().into_raw()
}
