//! MetalliumOS-specific definitions.
#![unstable(feature = "metallium_ext", issue = "none")]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod audio;
pub mod ffi;
pub mod process;

/// What the program was started with besides its command line: the argument its parent passed and the parent's task id.
#[unstable(feature = "metallium_ext", issue = "none")]
pub fn start_arg() -> (u64, u64) {
    crate::sys::start_arg()
}

/// Where the kernel put the program's argument block (the command line and the environment, NUL-separated strings) and how long
/// it is. It stays valid and unchanged for the life of the program; the application SDK (`metallium-programs`, hosted) reads it.
#[unstable(feature = "metallium_ext", issue = "none")]
pub fn arg_block() -> (usize, usize) {
    let b = crate::sys::arg_block();
    (b.as_ptr().expose_provenance(), b.len())
}

/// Sleep while `*word == expected`, until `futex_wake` on it or `timeout` (rounded up to the kernel's 10 ms ticks) passes. False: the time ran out. (A wake that
/// comes first, or a word that already differs, gives true; the caller looks at the word again, as with any futex.)
#[unstable(feature = "metallium_ext", issue = "none")]
pub fn futex_wait(word: &crate::sync::atomic::AtomicU32, expected: u32, timeout: Option<crate::time::Duration>) -> bool {
    use crate::sys::abi;
    let ticks = match timeout {
        None => 0,
        Some(d) => (d.as_nanos().div_ceil(10_000_000) as u64).max(1),
    };
    abi::wait_word(word, expected, ticks) != abi::E_TIMEDOUT
}

/// Wake up to `count` threads sleeping in `futex_wait` on `word`.
#[unstable(feature = "metallium_ext", issue = "none")]
pub fn futex_wake(word: &crate::sync::atomic::AtomicU32, count: u32) {
    use crate::sys::abi;
    abi::wake_word(word, count as u64);
}

/// A prelude for conveniently writing platform-specific code.
#[unstable(feature = "metallium_ext", issue = "none")]
pub mod prelude {
    #[doc(no_inline)]
    #[unstable(feature = "metallium_ext", issue = "none")]
    pub use super::ffi::{OsStrExt, OsStringExt};
    #[doc(no_inline)]
    #[unstable(feature = "metallium_ext", issue = "none")]
    pub use super::process::{CommandExt, ExitStatusExt};
}
