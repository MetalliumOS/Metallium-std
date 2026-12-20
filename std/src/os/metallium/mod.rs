//! MetalliumOS-specific definitions.
#![unstable(feature = "metallium_ext", issue = "none")]
#![deny(unsafe_op_in_unsafe_fn)]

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
