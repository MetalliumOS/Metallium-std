//! MetalliumOS: the kernel's error numbers (negative in x0; an `io::Error` keeps the positive number). There is no errno: a
//! failed call says what went wrong in its own answer.
use crate::fmt;
use crate::io::ErrorKind;

pub fn errno() -> i32 {
    0
}

pub fn is_interrupted(_code: i32) -> bool {
    false
}

pub fn decode_error_kind(code: i32) -> ErrorKind {
    match code {
        1 => ErrorKind::PermissionDenied,
        2 => ErrorKind::InvalidInput,
        3 => ErrorKind::QuotaExceeded,
        4 => ErrorKind::BrokenPipe,
        5 => ErrorKind::InvalidInput,
        6 => ErrorKind::NotConnected,
        7 => ErrorKind::Unsupported,
        8 => ErrorKind::OutOfMemory,
        9 => ErrorKind::TimedOut,
        10 => ErrorKind::WouldBlock,
        _ => ErrorKind::Uncategorized,
    }
}

pub fn format_error(code: i32, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let what = match code {
        1 => "not permitted",
        2 => "no such capability",
        3 => "full",
        4 => "the other side is gone",
        5 => "invalid argument",
        6 => "no reply",
        7 => "not supported here",
        8 => "out of memory",
        9 => "timed out",
        10 => "try again",
        _ => "unknown error",
    };
    write!(f, "{what} (MetalliumOS error {code})")
}
