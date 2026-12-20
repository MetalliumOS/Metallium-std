//! File descriptors and the calls on them. 0, 1 and 2 are std's standard streams; the others number the objects opened here, lowest free first.
use super::errno::{self, fail, fail_with};
use super::path;
use std::ffi::{c_char, c_int, c_long, c_void};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

/// What a descriptor stands for.
pub enum Obj {
    File { f: File, path: String, append: bool },
    Dir { path: String },
    Sock(super::net::Sock),
}

type Slot = Arc<Mutex<Obj>>;

static TABLE: Mutex<Vec<Option<Slot>>> = Mutex::new(Vec::new());
const FIRST: usize = 3;
const MAX_FDS: usize = 1024;

pub fn get(fd: c_int) -> Option<Slot> {
    let t = TABLE.lock().unwrap();
    t.get((fd as usize).checked_sub(FIRST)?)?.clone()
}

fn is_sock(s: &Slot) -> bool {
    matches!(&*s.lock().unwrap(), Obj::Sock(_))
}

pub fn put(o: Obj) -> c_int {
    let mut t = TABLE.lock().unwrap();
    let slot = Some(Arc::new(Mutex::new(o)));
    if let Some(i) = t.iter().position(|s| s.is_none()) {
        t[i] = slot;
        return (i + FIRST) as c_int;
    }
    if t.len() >= MAX_FDS {
        return fail_with(errno::EMFILE);
    }
    t.push(slot);
    (t.len() - 1 + FIRST) as c_int
}

// picolibc's open flags (newlib's values)
const O_ACCMODE: c_int = 3;
const O_WRONLY: c_int = 1;
const O_RDWR: c_int = 2;
const O_APPEND: c_int = 0x400;
const O_CREAT: c_int = 0x40;
const O_TRUNC: c_int = 0x200;
const O_EXCL: c_int = 0x800;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn open(p: *const c_char, flags: c_int, _mode: c_int) -> c_int {
    let Some(p) = (unsafe { path(p) }) else { return fail_with(errno::EINVAL) };
    let acc = flags & O_ACCMODE;
    if let Ok(m) = std::fs::metadata(p) {
        if m.is_dir() {
            if acc != 0 {
                return fail_with(errno::EISDIR);
            }
            return put(Obj::Dir { path: p.to_string() });
        }
    }
    let mut o = OpenOptions::new();
    o.read(acc != O_WRONLY).write(acc == O_WRONLY || acc == O_RDWR);
    if flags & O_CREAT != 0 {
        if flags & O_EXCL != 0 {
            o.create_new(true);
        } else {
            o.create(true);
        }
        o.write(true);
    }
    if flags & O_TRUNC != 0 {
        o.truncate(true).write(true);
    }
    match o.open(p) {
        Ok(f) => put(Obj::File { f, path: p.to_string(), append: flags & O_APPEND != 0 }),
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn close(fd: c_int) -> c_int {
    if (0..FIRST as c_int).contains(&fd) {
        return 0;
    }
    let mut t = TABLE.lock().unwrap();
    match (fd as usize).checked_sub(FIRST).and_then(|i| t.get_mut(i)) {
        Some(s) if s.is_some() => {
            // (a thread waiting in `recv` on it is released: the connection is shut down before the descriptor goes)
            if let Some(slot) = s.take() {
                if let Obj::Sock(k) = &*slot.lock().unwrap() {
                    k.shutdown_all();
                }
            }
            0
        }
        _ => fail_with(errno::EBADF),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn read(fd: c_int, buf: *mut c_void, n: usize) -> isize {
    if n == 0 {
        return 0;
    }
    let b = unsafe { std::slice::from_raw_parts_mut(buf as *mut u8, n) };
    if fd == 0 {
        return match std::io::stdin().lock().read(b) {
            Ok(k) => k as isize,
            Err(e) => fail(e),
        };
    }
    let Some(s) = get(fd) else { return fail_with(errno::EBADF) };
    if is_sock(&s) {
        drop(s);
        return super::net::read_fd(fd, b);
    }
    match &mut *s.lock().unwrap() {
        Obj::File { f, .. } => match f.read(b) {
            Ok(k) => k as isize,
            Err(e) => fail(e),
        },
        _ => fail_with(errno::EISDIR),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn write(fd: c_int, buf: *const c_void, n: usize) -> isize {
    if n == 0 {
        return 0;
    }
    let b = unsafe { std::slice::from_raw_parts(buf as *const u8, n) };
    // (the C library buffers: what reaches here goes out now)
    let r = match fd {
        1 => std::io::stdout().write_all(b).and_then(|_| std::io::stdout().flush()),
        2 => std::io::stderr().write_all(b),
        _ => {
            let Some(s) = get(fd) else { return fail_with(errno::EBADF) };
            if is_sock(&s) {
                drop(s);
                return super::net::write_fd(fd, b);
            }
            return match &mut *s.lock().unwrap() {
                Obj::File { f, append, .. } => {
                    if *append {
                        let _ = f.seek(SeekFrom::End(0));
                    }
                    match f.write_all(b) {
                        Ok(()) => n as isize,
                        Err(e) => fail(e),
                    }
                }
                _ => fail_with(errno::EISDIR),
            };
        }
    };
    match r {
        Ok(()) => n as isize,
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lseek(fd: c_int, off: i64, whence: c_int) -> i64 {
    let to = match whence {
        0 if off >= 0 => SeekFrom::Start(off as u64),
        1 => SeekFrom::Current(off),
        2 => SeekFrom::End(off),
        _ => return fail_with(errno::EINVAL),
    };
    if fd < FIRST as c_int {
        return fail_with(errno::ESPIPE);
    }
    let Some(s) = get(fd) else { return fail_with(errno::EBADF) };
    match &mut *s.lock().unwrap() {
        Obj::File { f, .. } => match f.seek(to) {
            Ok(p) => p as i64,
            Err(e) => fail(e),
        },
        Obj::Dir { .. } => fail_with(errno::EISDIR),
        Obj::Sock(_) => fail_with(errno::ESPIPE),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn isatty(fd: c_int) -> c_int {
    if (0..FIRST as c_int).contains(&fd) {
        1
    } else {
        fail_with::<c_int>(errno::ENOTTY).max(0)
    }
}

/// picolibc's `struct stat` (the offsets are checked by the C test).
#[repr(C)]
pub struct Stat {
    pub st_dev: u64,
    pub st_ino: u64,
    pub st_mode: u32,
    pub st_nlink: u64,
    pub st_uid: u32,
    pub st_gid: u32,
    pub st_rdev: u64,
    pub st_size: i64,
    pub st_blksize: i64,
    pub st_blocks: i64,
    pub st_atim: [i64; 2],
    pub st_mtim: [i64; 2],
    pub st_ctim: [i64; 2],
}

const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFCHR: u32 = 0o020000;

fn fill(st: *mut Stat, m: &std::fs::Metadata) {
    let (mode, size) = if m.is_dir() { (S_IFDIR | 0o777, 0) } else { (S_IFREG | 0o666, m.len() as i64) };
    let mt = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or([0, 0], |d| [d.as_secs() as i64, d.subsec_nanos() as i64]);
    unsafe {
        std::ptr::write_bytes(st, 0, 1);
        (*st).st_mode = mode;
        (*st).st_nlink = 1;
        (*st).st_size = size;
        (*st).st_blksize = 4096;
        (*st).st_blocks = (size + 511) / 512;
        (*st).st_atim = mt;
        (*st).st_mtim = mt;
        (*st).st_ctim = mt;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn stat(p: *const c_char, st: *mut Stat) -> c_int {
    let Some(p) = (unsafe { path(p) }) else { return fail_with(errno::EINVAL) };
    match std::fs::metadata(p) {
        Ok(m) => {
            fill(st, &m);
            0
        }
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lstat(p: *const c_char, st: *mut Stat) -> c_int {
    unsafe { stat(p, st) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fstat(fd: c_int, st: *mut Stat) -> c_int {
    if (0..FIRST as c_int).contains(&fd) {
        unsafe {
            std::ptr::write_bytes(st, 0, 1);
            (*st).st_mode = S_IFCHR | 0o620;
            (*st).st_blksize = 1;
        }
        return 0;
    }
    let Some(s) = get(fd) else { return fail_with(errno::EBADF) };
    let r = match &*s.lock().unwrap() {
        Obj::File { f, .. } => f.metadata(),
        Obj::Dir { path } => std::fs::metadata(path),
        Obj::Sock(_) => {
            unsafe {
                std::ptr::write_bytes(st, 0, 1);
                (*st).st_mode = 0o140000 | 0o666;
                (*st).st_blksize = 4096;
            }
            return 0;
        }
    };
    match r {
        Ok(m) => {
            fill(st, &m);
            0
        }
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unlink(p: *const c_char) -> c_int {
    let Some(p) = (unsafe { path(p) }) else { return fail_with(errno::EINVAL) };
    std::fs::remove_file(p).map_or_else(fail, |_| 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rmdir(p: *const c_char) -> c_int {
    let Some(p) = (unsafe { path(p) }) else { return fail_with(errno::EINVAL) };
    std::fs::remove_dir(p).map_or_else(fail, |_| 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkdir(p: *const c_char, _mode: u32) -> c_int {
    let Some(p) = (unsafe { path(p) }) else { return fail_with(errno::EINVAL) };
    std::fs::create_dir(p).map_or_else(fail, |_| 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rename(a: *const c_char, b: *const c_char) -> c_int {
    let (Some(a), Some(b)) = (unsafe { (path(a), path(b)) }) else { return fail_with(errno::EINVAL) };
    std::fs::rename(a, b).map_or_else(fail, |_| 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn access(p: *const c_char, _mode: c_int) -> c_int {
    let Some(p) = (unsafe { path(p) }) else { return fail_with(errno::EINVAL) };
    std::fs::metadata(p).map_or_else(fail, |_| 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getcwd(buf: *mut c_char, n: usize) -> *mut c_char {
    let Ok(d) = std::env::current_dir() else {
        errno::set_errno(errno::ENOENT);
        return std::ptr::null_mut();
    };
    let s = d.to_string_lossy();
    if s.len() + 1 > n {
        errno::set_errno(errno::ERANGE);
        return std::ptr::null_mut();
    }
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr(), buf as *mut u8, s.len());
        *buf.add(s.len()) = 0;
    }
    buf
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn chdir(p: *const c_char) -> c_int {
    let Some(p) = (unsafe { path(p) }) else { return fail_with(errno::EINVAL) };
    std::env::set_current_dir(p).map_or_else(fail, |_| 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn ftruncate(fd: c_int, len: i64) -> c_int {
    let Some(s) = get(fd) else { return fail_with(errno::EBADF) };
    match &*s.lock().unwrap() {
        Obj::File { f, .. } => f.set_len(len as u64).map_or_else(fail, |_| 0),
        _ => fail_with(errno::EINVAL),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn fsync(fd: c_int) -> c_int {
    if (0..FIRST as c_int).contains(&fd) {
        return 0;
    }
    let Some(s) = get(fd) else { return fail_with(errno::EBADF) };
    match &*s.lock().unwrap() {
        Obj::File { f, .. } => f.sync_all().map_or_else(fail, |_| 0),
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn dup(fd: c_int) -> c_int {
    let Some(s) = get(fd) else { return fail_with(errno::EBADF) };
    let o = match &*s.lock().unwrap() {
        Obj::File { f, path, append } => match f.try_clone() {
            Ok(f) => Obj::File { f, path: path.clone(), append: *append },
            Err(e) => return fail(e),
        },
        Obj::Dir { path } => Obj::Dir { path: path.clone() },
        Obj::Sock(_) => return fail_with(errno::ENOSYS),
    };
    put(o)
}

/// Things this system does not have: no processes to make, no terminals, no signals.
macro_rules! unsupported {
    ($($name:ident($($a:ident: $t:ty),*) -> $r:ty = $v:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "C" fn $name($(_: $t),*) -> $r {
            errno::set_errno(errno::ENOSYS);
            $v
        }
    )*};
}
unsupported! {
    fork() -> c_int = -1;
    execve(a: *const c_char, b: *const c_void, c: *const c_void) -> c_int = -1;
    waitpid(a: c_int, b: *mut c_int, c: c_int) -> c_int = -1;
    pipe(a: *mut c_int) -> c_int = -1;
    dup2(a: c_int, b: c_int) -> c_int = -1;
    kill(a: c_int, b: c_int) -> c_int = -1;
    tcgetattr(a: c_int, b: *mut c_void) -> c_int = -1;
    tcsetattr(a: c_int, b: c_int, c: *const c_void) -> c_int = -1;
    times(a: *mut c_void) -> c_long = -1;
}

#[unsafe(no_mangle)]
pub extern "C" fn getpid() -> c_int {
    std::process::id() as c_int
}
#[unsafe(no_mangle)]
pub extern "C" fn getuid() -> u32 {
    0
}

/// Random bytes: std's hasher keys come from the kernel's entropy.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getentropy(buf: *mut c_void, n: usize) -> c_int {
    use std::hash::{BuildHasher, Hasher, RandomState};
    if n > 256 {
        return fail_with(errno::EIO);
    }
    let b = unsafe { std::slice::from_raw_parts_mut(buf as *mut u8, n) };
    for (i, chunk) in b.chunks_mut(8).enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_usize(i);
        chunk.copy_from_slice(&h.finish().to_le_bytes()[..chunk.len()]);
    }
    0
}

/// `_exit` / `_Exit`: the C library has flushed what it keeps (`exit` runs `atexit` handlers and stdio) before it calls these.
#[unsafe(no_mangle)]
pub extern "C" fn _exit(code: c_int) -> ! {
    std::process::exit(code)
}
#[unsafe(no_mangle)]
pub extern "C" fn _Exit(code: c_int) -> ! {
    std::process::exit(code)
}
