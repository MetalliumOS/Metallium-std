//! The program's file session: the VFS endpoint in slot 8 and the session pages in slot 9 (the kernel's docs/ABI.md, "Files").
//! One session serves the whole program, so every request holds the session lock: any thread may use files, one request at
//! a time. Paths travel NUL-terminated at the start of the page, data from offset 256.
#![deny(unsafe_op_in_unsafe_fn)]

use super::abi::{self, RawLock};
use crate::io;
use crate::sync::atomic::{AtomicUsize, Ordering};
use crate::vec::Vec;

pub const OPEN: u64 = 50;
pub const READ: u64 = 51;
pub const WRITE: u64 = 52;
pub const SEEK: u64 = 53;
pub const CLOSE: u64 = 54;
pub const STAT: u64 = 55;
pub const LIST: u64 = 56;
pub const UNLINK: u64 = 57;
pub const MKDIR: u64 = 58;
pub const SYNC: u64 = 59;
pub const RENAME: u64 = 63;

pub const O_READ: u64 = 1;
pub const O_WRITE: u64 = 2;
pub const O_CREATE: u64 = 4;
pub const O_TRUNC: u64 = 8;

/// `STAT`'s kinds.
pub const KIND_FILE: u64 = 1;
pub const KIND_DIR: u64 = 2;

/// Where the VFS's statuses start among the OS error numbers (ENOENT 1 is 101; `sys::io::error` names them).
pub const VFS_BASE: i32 = 100;
/// The VFS's EBADF.
pub fn bad_handle() -> io::Error {
    io::Error::from_raw_os_error(VFS_BASE + 3)
}

/// Where data starts in the page; a path (with its NUL) must fit below it.
pub const DATA: usize = 256;

const EP_SLOT: u64 = 8;
const PAGE_SLOT: u64 = 9;
const MEM_MAP: u64 = 4;
const SYSINFO: u64 = 21;

static LOCK: RawLock = RawLock::new();
/// The page's address (0: not mapped yet; 1: the program has no file access).
static VA: AtomicUsize = AtomicUsize::new(0);
static PAGES: AtomicUsize = AtomicUsize::new(1);

const NO_FILES: io::Error =
    io::const_error!(io::ErrorKind::PermissionDenied, "this program was started without file access");
pub const BAD_NAME: io::Error = io::const_error!(io::ErrorKind::InvalidFilename, "path too long or not valid UTF-8");

/// Bytes a read or write moves in one request.
pub fn chunk() -> usize {
    PAGES.load(Ordering::Relaxed) * 4096 - DATA
}

pub fn kernel_error(code: u64) -> io::Error {
    io::Error::from_raw_os_error((code as i64).unsigned_abs().min(i32::MAX as u64) as i32)
}

/// The session, while its lock is held.
pub struct Session<'a> {
    _guard: abi::RawLockGuard<'a>,
    va: usize,
}

/// Take the session, mapping its pages the first time.
pub fn session() -> io::Result<Session<'static>> {
    let guard = LOCK.lock();
    let mut va = VA.load(Ordering::Relaxed);
    if va == 0 {
        let r = abi::svc(MEM_MAP, PAGE_SLOT, 0, 1, 0, 0)[0] as i64;
        if r <= 0 {
            va = 1;
        } else {
            let pages = abi::svc(SYSINFO, 18, 0, 0, 0, 0)[3] as usize;
            PAGES.store(if (1..=16).contains(&pages) { pages } else { 1 }, Ordering::Relaxed);
            va = r as usize;
        }
        VA.store(va, Ordering::Relaxed);
    }
    if va == 1 {
        return Err(NO_FILES);
    }
    Ok(Session { _guard: guard, va })
}

impl Session<'_> {
    fn size(&self) -> usize {
        PAGES.load(Ordering::Relaxed) * 4096
    }

    /// Copy into the page at `off`. The page is shared with the VFS, so it is touched only through raw pointers.
    pub fn put(&self, off: usize, src: &[u8]) {
        assert!(off + src.len() <= self.size());
        // SAFETY: `va` is the mapped session (`size()` bytes, checked above); `src` cannot overlap the foreign mapping.
        unsafe { crate::ptr::copy_nonoverlapping(src.as_ptr(), crate::ptr::with_exposed_provenance_mut::<u8>(self.va + off), src.len()) }
    }

    pub fn get(&self, off: usize, dst: &mut [u8]) {
        assert!(off + dst.len() <= self.size());
        // SAFETY: as in `put`.
        unsafe { crate::ptr::copy_nonoverlapping(crate::ptr::with_exposed_provenance::<u8>(self.va + off), dst.as_mut_ptr(), dst.len()) }
    }

    /// One request: the reply's two values, or the kernel's or the VFS's error.
    pub fn rpc(&self, op: u64, a: u64, b: u64) -> io::Result<(u64, u64)> {
        let r = abi::svc(abi::IPC_CALL, EP_SLOT, op, a, b, 0);
        if r[0] != 0 {
            return Err(kernel_error(r[0]));
        }
        if r[1] != 0 {
            return Err(io::Error::from_raw_os_error(VFS_BASE + (r[1].min(1000) as i32)));
        }
        Ok((r[2], r[3]))
    }

    /// A request about a path (absolute, as `resolve` makes it).
    pub fn with_path(&self, path: &[u8], op: u64, a: u64) -> io::Result<(u64, u64)> {
        if path.len() >= DATA {
            return Err(BAD_NAME);
        }
        self.put(0, path);
        self.put(path.len(), &[0]);
        self.rpc(op, a, 0)
    }

    pub fn with_two_paths(&self, a: &[u8], b: &[u8], op: u64) -> io::Result<(u64, u64)> {
        if a.len() + b.len() + 2 > DATA {
            return Err(BAD_NAME);
        }
        self.put(0, a);
        self.put(a.len(), &[0]);
        self.put(a.len() + 1, b);
        self.put(a.len() + 1 + b.len(), &[0]);
        self.rpc(op, 0, 0)
    }
}

// ---- the working directory -------------------------------------------------------------------------------------------

static CWD: crate::sync::Mutex<Option<Vec<u8>>> = crate::sync::Mutex::new(None);

/// The working directory: the shell's `PWD` at start (if it is an absolute path), else `/`.
pub fn cwd() -> Vec<u8> {
    let mut g = CWD.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(|| {
        crate::sys::env::getenv(crate::ffi::OsStr::new("PWD"))
            .map(|p| p.into_encoded_bytes())
            .filter(|p| p.first() == Some(&b'/'))
            .map(|p| normalize(b"/", &p))
            .unwrap_or_else(|| b"/".to_vec())
    })
    .clone()
}

pub fn set_cwd(abs: Vec<u8>) {
    *CWD.lock().unwrap_or_else(|e| e.into_inner()) = Some(abs);
}

/// `path` relative to `base` (absolute), with `.`, `..` and repeated separators taken out. There are no links, so this
/// is the path the VFS will find.
fn normalize(base: &[u8], path: &[u8]) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = Vec::new();
    let all = if path.first() == Some(&b'/') { [&b""[..], path] } else { [base, path] };
    for part in all.iter().flat_map(|s| s.split(|&b| b == b'/')) {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let mut out = Vec::with_capacity(path.len() + base.len() + 1);
    for p in parts {
        out.push(b'/');
        out.extend_from_slice(p);
    }
    if out.is_empty() {
        out.push(b'/');
    }
    out
}

/// The absolute path the VFS is asked about.
pub fn resolve(path: &crate::path::Path) -> io::Result<Vec<u8>> {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.is_empty() {
        return Err(io::const_error!(io::ErrorKind::NotFound, "empty path"));
    }
    if raw.contains(&0) || crate::str::from_utf8(raw).is_err() {
        return Err(BAD_NAME);
    }
    let abs = if raw.first() == Some(&b'/') { normalize(b"/", raw) } else { normalize(&cwd(), raw) };
    if abs.len() >= DATA { Err(BAD_NAME) } else { Ok(abs) }
}
