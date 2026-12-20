//! `errno`, one per thread, and the mapping from std's errors to picolibc's numbers (Linux's).
use std::ffi::c_int;
use std::io::ErrorKind as K;

pub const ENOENT: c_int = 2;
pub const EIO: c_int = 5;
pub const EBADF: c_int = 9;
pub const EAGAIN: c_int = 11;
pub const ENOMEM: c_int = 12;
pub const EACCES: c_int = 13;
pub const EEXIST: c_int = 17;
pub const ENOTDIR: c_int = 20;
pub const EISDIR: c_int = 21;
pub const EINVAL: c_int = 22;
pub const EMFILE: c_int = 24;
pub const ENOTTY: c_int = 25;
pub const ENOSPC: c_int = 28;
pub const ESPIPE: c_int = 29;
pub const EROFS: c_int = 30;
pub const EPIPE: c_int = 32;
pub const ERANGE: c_int = 34;
pub const ENOSYS: c_int = 88;
pub const ENOTEMPTY: c_int = 90;
pub const EINTR: c_int = 4;

#[unsafe(no_mangle)]
pub extern "C" fn __errno_location() -> *mut c_int {
    crate::ERRNO.with(|e| e.as_ptr())
}

pub fn set_errno(e: c_int) {
    crate::ERRNO.with(|c| c.set(e));
}

pub fn of_error(e: &std::io::Error) -> c_int {
    match e.kind() {
        K::NotFound => ENOENT,
        K::PermissionDenied => EACCES,
        K::AlreadyExists => EEXIST,
        K::InvalidInput | K::InvalidData => EINVAL,
        K::WouldBlock => EAGAIN,
        K::TimedOut => 116,
        K::ConnectionRefused => 111,
        K::ConnectionReset => 104,
        K::ConnectionAborted => 113,
        K::NotConnected => 128,
        K::AddrInUse => 112,
        K::AddrNotAvailable => 125,
        K::BrokenPipe => EPIPE,
        K::IsADirectory => EISDIR,
        K::NotADirectory => ENOTDIR,
        K::DirectoryNotEmpty => ENOTEMPTY,
        K::StorageFull => ENOSPC,
        K::ReadOnlyFilesystem => EROFS,
        K::Unsupported => ENOSYS,
        K::Interrupted => EINTR,
        K::OutOfMemory => ENOMEM,
        _ => EIO,
    }
}

/// Set `errno` from an error and give the C failure value.
pub fn fail<T: From<i8>>(e: std::io::Error) -> T {
    set_errno(of_error(&e));
    T::from(-1)
}

pub fn fail_with<T: From<i8>>(code: c_int) -> T {
    set_errno(code);
    T::from(-1)
}
