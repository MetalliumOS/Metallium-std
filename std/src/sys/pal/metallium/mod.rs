//! MetalliumOS: the platform layer. Programs are position-independent ELF files the kernel loads and starts at `_start`
//! (x0 = 32, the "program" role; x1 = the parent's argument; x2 = the parent's task id; x3, x4 = the address and length of
//! the argument block: the command line and then the environment, NUL-separated strings). See the kernel's docs/ABI.md.
#![deny(unsafe_op_in_unsafe_fn)]

pub mod abi;
pub mod vfs;
pub mod loader;
pub mod hub;
pub mod eh;

use crate::io as std_io;
use crate::sync::atomic::{AtomicUsize, Ordering};

/// What the kernel handed `_start`: the argument block, the parent's argument and the parent.
static ARGS_PTR: AtomicUsize = AtomicUsize::new(0);
static ARGS_LEN: AtomicUsize = AtomicUsize::new(0);
static ARG: AtomicUsize = AtomicUsize::new(0);
static PARENT: AtomicUsize = AtomicUsize::new(0);

/// The argument block (it lives on the first thread's stack for the whole life of the program: never written to).
pub(crate) fn arg_block() -> &'static [u8] {
    let (p, n) = (ARGS_PTR.load(Ordering::Relaxed), ARGS_LEN.load(Ordering::Relaxed));
    if p == 0 || n == 0 {
        return &[];
    }
    // SAFETY: the kernel puts the block at `p` (`n` bytes) on the program's stack before it starts, under the stack's
    // first frame, and nothing writes to it afterwards.
    unsafe { crate::slice::from_raw_parts(crate::ptr::with_exposed_provenance(p), n) }
}

/// The argument the parent passed (`x1`), and the parent's task id (`x2`).
pub(crate) fn start_arg() -> (u64, u64) {
    (ARG.load(Ordering::Relaxed) as u64, PARENT.load(Ordering::Relaxed) as u64)
}

#[cfg(not(test))]
mod entry {
    unsafe extern "C" {
        // (made by rustc for the program's `fn main`: it runs `std::rt::lang_start`)
        fn main(argc: i32, argv: *const *const u8) -> i32;
    }

    /// Where the kernel starts a program (the linker script puts `.text._start` first).
    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".text._start")]
    pub unsafe extern "C" fn _start(_role: u64, arg: u64, parent: u64, args_ptr: u64, args_len: u64) -> ! {
        use super::*;
        ARG.store(arg as usize, Ordering::Relaxed);
        PARENT.store(parent as usize, Ordering::Relaxed);
        ARGS_PTR.store(args_ptr as usize, Ordering::Relaxed);
        ARGS_LEN.store(args_len as usize, Ordering::Relaxed);
        eh::set();
        // SAFETY: rustc defines `main` for the program's binary crate, with this signature.
        let code = unsafe { main(0, crate::ptr::null()) };
        abi::exit(code as u32 as u64)
    }
}

// SAFETY: must be called only once during runtime initialization.
// NOTE: this is not guaranteed to run, for example when Rust code is called externally.
pub unsafe fn init(_argc: isize, _argv: *const *const u8, _sigpipe: u8) {}

// SAFETY: must be called only once during runtime cleanup.
// NOTE: this is not guaranteed to run, for example when the program aborts.
pub unsafe fn cleanup() {}

pub fn unsupported<T>() -> std_io::Result<T> {
    Err(unsupported_err())
}

pub fn unsupported_err() -> std_io::Error {
    std_io::Error::UNSUPPORTED_PLATFORM
}

pub fn abort_internal() -> ! {
    abi::exit(abi::EXIT_ABORTED)
}
