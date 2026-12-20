//! MetalliumOS: the command line: the strings of the argument block before the first empty one, the program's name first.
pub use super::common::Args;
use crate::ffi::OsString;
use crate::os::metallium::ffi::OsStringExt;

pub fn args() -> Args {
    let block = crate::sys::pal::arg_block();
    let v = block
        .split(|&b| b == 0)
        .take_while(|s| !s.is_empty())
        .map(|s| OsString::from_vec(s.to_vec()))
        .collect();
    Args::new(v)
}
