//! MetalliumOS: the kernel's error numbers (negative in x0; an `io::Error` keeps the positive number). There is no errno: a
//! failed call says what went wrong in its own answer. The file service's statuses (its own numbers, 1..=10) are kept as
//! `100 + status` (`sys::pal::vfs::VFS_BASE`) so the two never collide.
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
        101 => ErrorKind::NotFound,
        102 => ErrorKind::IsADirectory,
        103 => ErrorKind::InvalidInput,
        104 => ErrorKind::ReadOnlyFilesystem,
        105 => ErrorKind::StorageFull,
        106 => ErrorKind::InvalidInput,
        107 => ErrorKind::Other,
        108 => ErrorKind::AlreadyExists,
        109 => ErrorKind::DirectoryNotEmpty,
        110 => ErrorKind::PermissionDenied,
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
        101 => "no such file or directory",
        102 => "is a directory",
        103 => "bad file handle",
        104 => "read-only file system",
        105 => "no space left",
        106 => "invalid argument",
        107 => "input/output error",
        108 => "already exists",
        109 => "directory not empty",
        110 => "not permitted",
        _ => "unknown error",
    };
    write!(f, "{what} (MetalliumOS error {code})")
}
