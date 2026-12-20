//! MetalliumOS: files through the program's VFS session (`sys::pal::vfs`). `/system` is read-only, `/data` is the
//! log-structured store. A written file is committed when its handle is closed, so `sync_all` closes and reopens it.
//! There are no links, permissions or timestamps; a directory listing holds what fits one reply (about 3,800 bytes of
//! names).
use crate::ffi::OsString;
use crate::fmt;
use crate::fs::TryLockError;
use crate::hash::Hash;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut, SeekFrom};
use crate::path::{Path, PathBuf};
use crate::sync::atomic::{AtomicU64, Ordering::Relaxed};
pub use crate::sys::fs::common::{Dir, ExtraHomeDirs, ExtraMediaDirs, exists};
use crate::sys::pal::vfs::{self, resolve, session};
use crate::sys::time::SystemTime;
use crate::sys::unsupported;
use crate::vec::Vec;

const CLOSED: u64 = u64::MAX;

fn read_only(abs: &[u8]) -> bool {
    abs == b"/" || abs == b"/system" || abs.starts_with(b"/system/")
}

fn stat_abs(abs: &[u8]) -> io::Result<FileAttr> {
    let (size, kind) = session()?.with_path(abs, vfs::STAT, 0)?;
    Ok(FileAttr { size, dir: kind == vfs::KIND_DIR, ro: read_only(abs) })
}

#[derive(Clone, Debug)]
pub struct FileAttr {
    size: u64,
    dir: bool,
    ro: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FilePermissions {
    ro: bool,
}

#[derive(Copy, Clone, Debug, Default)]
pub struct FileTimes {}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct FileType {
    dir: bool,
}

#[derive(Debug)]
pub struct DirBuilder {}

impl FileAttr {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn perm(&self) -> FilePermissions {
        FilePermissions { ro: self.ro }
    }

    pub fn file_type(&self) -> FileType {
        FileType { dir: self.dir }
    }

    pub fn modified(&self) -> io::Result<SystemTime> {
        unsupported()
    }

    pub fn accessed(&self) -> io::Result<SystemTime> {
        unsupported()
    }

    pub fn created(&self) -> io::Result<SystemTime> {
        unsupported()
    }
}

impl FilePermissions {
    pub fn readonly(&self) -> bool {
        self.ro
    }

    pub fn set_readonly(&mut self, readonly: bool) {
        self.ro = readonly
    }
}

impl FileTimes {
    pub fn set_accessed(&mut self, _t: SystemTime) {}
    pub fn set_modified(&mut self, _t: SystemTime) {}
}

impl FileType {
    pub fn is_dir(&self) -> bool {
        self.dir
    }

    pub fn is_file(&self) -> bool {
        !self.dir
    }

    pub fn is_symlink(&self) -> bool {
        false
    }
}

// ---- directories ----------------------------------------------------------------------------------------------------

pub struct ReadDir {
    root: PathBuf,
    abs: Vec<u8>,
    names: crate::vec::IntoIter<(OsString, bool)>,
}

impl fmt::Debug for ReadDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ReadDir").field(&self.root).finish()
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<io::Result<DirEntry>> {
        let (name, dir) = self.names.next()?;
        Some(Ok(DirEntry { root: self.root.clone(), abs: self.abs.clone(), name, dir }))
    }
}

pub struct DirEntry {
    root: PathBuf,
    abs: Vec<u8>,
    name: OsString,
    dir: bool,
}

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.root.join(&self.name)
    }

    pub fn file_name(&self) -> OsString {
        self.name.clone()
    }

    pub fn metadata(&self) -> io::Result<FileAttr> {
        let mut p = self.abs.clone();
        if p != b"/" {
            p.push(b'/');
        }
        p.extend_from_slice(self.name.as_encoded_bytes());
        stat_abs(&p)
    }

    pub fn file_type(&self) -> io::Result<FileType> {
        Ok(FileType { dir: self.dir })
    }
}

pub fn readdir(p: &Path) -> io::Result<ReadDir> {
    let abs = resolve(p)?;
    let mut buf = Vec::new();
    {
        let s = session()?;
        let (n, _) = s.with_path(&abs, vfs::LIST, 0)?;
        buf.resize((n as usize).min(vfs::chunk()), 0);
        s.get(vfs::DATA, &mut buf);
    }
    // names, '\n'-separated; a directory's ends in '/'
    let names: Vec<(OsString, bool)> = buf
        .split(|&b| b == b'\n')
        .filter(|n| !n.is_empty())
        .map(|n| match n.strip_suffix(b"/") {
            // SAFETY: the VFS's names are UTF-8 (it refuses any other path), and an `OsStr` holds any bytes here.
            Some(d) => (unsafe { OsString::from_encoded_bytes_unchecked(d.to_vec()) }, true),
            None => (unsafe { OsString::from_encoded_bytes_unchecked(n.to_vec()) }, false),
        })
        .collect();
    Ok(ReadDir { root: p.to_path_buf(), abs, names: names.into_iter() })
}

impl DirBuilder {
    pub fn new() -> DirBuilder {
        DirBuilder {}
    }

    pub fn mkdir(&self, p: &Path) -> io::Result<()> {
        let abs = resolve(p)?;
        session()?.with_path(&abs, vfs::MKDIR, 0).map(|_| ())
    }
}

pub fn unlink(p: &Path) -> io::Result<()> {
    let abs = resolve(p)?;
    if stat_abs(&abs)?.dir {
        return Err(io::const_error!(io::ErrorKind::IsADirectory, "is a directory"));
    }
    session()?.with_path(&abs, vfs::UNLINK, 0).map(|_| ())
}

pub fn rmdir(p: &Path) -> io::Result<()> {
    let abs = resolve(p)?;
    if !stat_abs(&abs)?.dir {
        return Err(io::const_error!(io::ErrorKind::NotADirectory, "not a directory"));
    }
    session()?.with_path(&abs, vfs::UNLINK, 0).map(|_| ())
}

pub fn remove_dir_all(p: &Path) -> io::Result<()> {
    crate::sys::fs::common::remove_dir_all(p)
}

pub fn rename(old: &Path, new: &Path) -> io::Result<()> {
    let (a, b) = (resolve(old)?, resolve(new)?);
    session()?.with_two_paths(&a, &b, vfs::RENAME).map(|_| ())
}

pub fn set_perm(p: &Path, perm: FilePermissions) -> io::Result<()> {
    if stat(p)?.perm() == perm { Ok(()) } else { unsupported() }
}

pub fn set_perm_nofollow(p: &Path, perm: FilePermissions) -> io::Result<()> {
    set_perm(p, perm)
}

pub fn set_times(_p: &Path, _times: FileTimes) -> io::Result<()> {
    unsupported()
}

pub fn set_times_nofollow(_p: &Path, _times: FileTimes) -> io::Result<()> {
    unsupported()
}

pub fn readlink(_p: &Path) -> io::Result<PathBuf> {
    unsupported()
}

pub fn symlink(_original: &Path, _link: &Path) -> io::Result<()> {
    unsupported()
}

pub fn link(_src: &Path, _dst: &Path) -> io::Result<()> {
    unsupported()
}

pub fn stat(p: &Path) -> io::Result<FileAttr> {
    stat_abs(&resolve(p)?)
}

pub fn lstat(p: &Path) -> io::Result<FileAttr> {
    stat(p)
}

pub fn canonicalize(p: &Path) -> io::Result<PathBuf> {
    let abs = resolve(p)?;
    stat_abs(&abs)?;
    // SAFETY: `resolve` checked the bytes are UTF-8.
    Ok(PathBuf::from(unsafe { OsString::from_encoded_bytes_unchecked(abs) }))
}

/// Copy a file's bytes (there are no permissions to carry over: a copy out of `/system` is writable).
pub fn copy(from: &Path, to: &Path) -> io::Result<u64> {
    let mut reader = crate::fs::File::open(from)?;
    if !reader.metadata()?.is_file() {
        return Err(crate::sys::fs::common::NOT_FILE_ERROR);
    }
    let mut writer = crate::fs::File::create(to)?;
    let n = io::copy(&mut reader, &mut writer)?;
    writer.sync_all()?;
    Ok(n)
}

// ---- files ----------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct OpenOptions {
    read: bool,
    write: bool,
    append: bool,
    truncate: bool,
    create: bool,
    create_new: bool,
}

impl OpenOptions {
    pub fn new() -> OpenOptions {
        OpenOptions { read: false, write: false, append: false, truncate: false, create: false, create_new: false }
    }

    pub fn read(&mut self, read: bool) {
        self.read = read
    }
    pub fn write(&mut self, write: bool) {
        self.write = write
    }
    pub fn append(&mut self, append: bool) {
        self.append = append
    }
    pub fn truncate(&mut self, truncate: bool) {
        self.truncate = truncate
    }
    pub fn create(&mut self, create: bool) {
        self.create = create
    }
    pub fn create_new(&mut self, create_new: bool) {
        self.create_new = create_new
    }

    /// The VFS's flags (as POSIX's `open` checks the combination).
    fn flags(&self) -> io::Result<u64> {
        let writes = self.write || self.append;
        let invalid = io::const_error!(io::ErrorKind::InvalidInput, "invalid combination of open options");
        if !self.read && !writes {
            return Err(invalid);
        }
        if !writes && (self.truncate || self.create || self.create_new) {
            return Err(invalid);
        }
        if self.append && self.truncate && !self.create_new {
            return Err(invalid);
        }
        let mut f = 0;
        if self.read {
            f |= vfs::O_READ;
        }
        if writes {
            f |= vfs::O_WRITE;
        }
        if self.create || self.create_new {
            f |= vfs::O_CREATE;
        }
        if self.truncate {
            f |= vfs::O_TRUNC;
        }
        Ok(f)
    }
}

/// An open file. The VFS keeps the position too; this copy answers `tell` and relative seeks, and `hi` is the end of what
/// was written (the VFS reports a file's committed size until the handle closes).
pub struct File {
    fd: AtomicU64,
    pos: AtomicU64,
    hi: AtomicU64,
    path: Vec<u8>,
    flags: u64,
}

impl File {
    pub fn open(path: &Path, opts: &OpenOptions) -> io::Result<File> {
        let flags = opts.flags()?;
        let abs = resolve(path)?;
        let s = session()?;
        if opts.create_new {
            match s.with_path(&abs, vfs::STAT, 0) {
                Ok(_) => return Err(io::const_error!(io::ErrorKind::AlreadyExists, "file exists")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        let (fd, _) = s.with_path(&abs, vfs::OPEN, flags)?;
        let mut pos = 0;
        if opts.append {
            let (size, _) = s.with_path(&abs, vfs::STAT, 0)?;
            if let Err(e) = s.rpc(vfs::SEEK, fd, size) {
                let _ = s.rpc(vfs::CLOSE, fd, 0);
                return Err(e);
            }
            pos = size;
        }
        Ok(File { fd: AtomicU64::new(fd), pos: AtomicU64::new(pos), hi: AtomicU64::new(pos), path: abs, flags })
    }

    fn fd(&self) -> io::Result<u64> {
        match self.fd.load(Relaxed) {
            CLOSED => Err(vfs::bad_handle()),
            fd => Ok(fd),
        }
    }

    fn writer(&self) -> bool {
        self.flags & vfs::O_WRITE != 0
    }

    pub fn file_attr(&self) -> io::Result<FileAttr> {
        let mut a = stat_abs(&self.path)?;
        if self.writer() {
            a.size = a.size.max(self.hi.load(Relaxed));
        }
        Ok(a)
    }

    /// Commit what was written: close the handle (the VFS commits on close) and open the file again where it was.
    /// `truncate`: open it emptied.
    fn reopen(&self, truncate: bool) -> io::Result<()> {
        let s = session()?;
        let fd = self.fd()?;
        self.fd.store(CLOSED, Relaxed);
        s.rpc(vfs::CLOSE, fd, 0)?;
        let flags = (self.flags & !(vfs::O_CREATE | vfs::O_TRUNC)) | if truncate { vfs::O_TRUNC } else { 0 };
        let (fd, _) = s.with_path(&self.path, vfs::OPEN, flags)?;
        self.fd.store(fd, Relaxed);
        let pos = self.pos.load(Relaxed);
        if pos != 0 {
            s.rpc(vfs::SEEK, fd, pos)?;
        }
        Ok(())
    }

    pub fn fsync(&self) -> io::Result<()> {
        if self.writer() {
            self.reopen(false)?;
            session()?.rpc(vfs::SYNC, 0, 0)?;
        }
        Ok(())
    }

    pub fn datasync(&self) -> io::Result<()> {
        self.fsync()
    }

    pub fn lock(&self) -> io::Result<()> {
        unsupported()
    }

    pub fn lock_shared(&self) -> io::Result<()> {
        unsupported()
    }

    pub fn try_lock(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::UNSUPPORTED_PLATFORM))
    }

    pub fn try_lock_shared(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::UNSUPPORTED_PLATFORM))
    }

    pub fn unlock(&self) -> io::Result<()> {
        unsupported()
    }

    /// Only to empty the file, or to its present length: the VFS has no other truncation.
    pub fn truncate(&self, size: u64) -> io::Result<()> {
        if !self.writer() {
            return Err(vfs::bad_handle());
        }
        if size == self.file_attr()?.size {
            return Ok(());
        }
        if size == 0 {
            self.reopen(true)?;
            self.hi.store(0, Relaxed);
            return Ok(());
        }
        unsupported()
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let s = session()?;
        let want = buf.len().min(vfs::chunk());
        let (n, _) = s.rpc(vfs::READ, self.fd()?, want as u64)?;
        let n = (n as usize).min(want);
        s.get(vfs::DATA, &mut buf[..n]);
        self.pos.fetch_add(n as u64, Relaxed);
        Ok(n)
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        io::default_read_vectored(|b| self.read(b), bufs)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        io::default_read_buf(|b| self.read(b), cursor)
    }

    pub fn write(&self, data: &[u8]) -> io::Result<usize> {
        let s = session()?;
        let fd = self.fd()?;
        let mut done = 0;
        while done < data.len() {
            let n = (data.len() - done).min(vfs::chunk());
            s.put(vfs::DATA, &data[done..done + n]);
            let (wrote, _) = match s.rpc(vfs::WRITE, fd, n as u64) {
                Ok(r) => r,
                Err(e) if done == 0 => return Err(e),
                Err(_) => break,
            };
            if wrote == 0 {
                break;
            }
            done += (wrote as usize).min(n);
        }
        let end = self.pos.fetch_add(done as u64, Relaxed) + done as u64;
        self.hi.fetch_max(end, Relaxed);
        Ok(done)
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        io::default_write_vectored(|b| self.write(b), bufs)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }

    pub fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    pub fn seek(&self, pos: SeekFrom) -> io::Result<u64> {
        let target = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(d) => self.pos.load(Relaxed).checked_add_signed(d),
            SeekFrom::End(d) => self.file_attr()?.size.checked_add_signed(d),
        }
        .ok_or(io::const_error!(io::ErrorKind::InvalidInput, "invalid seek to a negative or overflowing position"))?;
        session()?.rpc(vfs::SEEK, self.fd()?, target)?;
        self.pos.store(target, Relaxed);
        Ok(target)
    }

    pub fn size(&self) -> Option<io::Result<u64>> {
        Some(self.file_attr().map(|a| a.size))
    }

    pub fn tell(&self) -> io::Result<u64> {
        Ok(self.pos.load(Relaxed))
    }

    pub fn duplicate(&self) -> io::Result<File> {
        unsupported()
    }

    pub fn set_permissions(&self, perm: FilePermissions) -> io::Result<()> {
        if perm.ro == read_only(&self.path) { Ok(()) } else { unsupported() }
    }

    pub fn set_times(&self, _times: FileTimes) -> io::Result<()> {
        unsupported()
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let fd = self.fd.load(Relaxed);
        if fd != CLOSED {
            if let Ok(s) = session() {
                let _ = s.rpc(vfs::CLOSE, fd, 0);
            }
        }
    }
}

impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("File")
            .field("fd", &self.fd.load(Relaxed))
            .field("path", &crate::str::from_utf8(&self.path).unwrap_or("?"))
            .finish()
    }
}
