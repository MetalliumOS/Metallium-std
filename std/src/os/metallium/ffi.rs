//! MetalliumOS-specific extensions to primitives in the [`std::ffi`] module: an `OsStr` is bytes, as on Unix.
//!
//! [`std::ffi`]: crate::ffi
#![unstable(feature = "metallium_ext", issue = "none")]

#[path = "../unix/ffi/os_str.rs"]
mod os_str;

#[unstable(feature = "metallium_ext", issue = "none")]
pub use self::os_str::{OsStrExt, OsStringExt};
