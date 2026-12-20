//! MetalliumOS: the working directory (the program's own: it starts as the shell's `PWD`), `PATH`-style lists separated
//! by ':', `HOME` and `TMPDIR`.
use crate::ffi::{OsStr, OsString};
use crate::os::metallium::ffi::{OsStrExt, OsStringExt};
use crate::path::{self, Path, PathBuf};
use crate::sys::pal::vfs;
use crate::{fmt, io, iter, slice};

const PATH_SEPARATOR: u8 = b':';

pub fn getcwd() -> io::Result<PathBuf> {
    Ok(PathBuf::from(OsString::from_vec(vfs::cwd())))
}

pub fn chdir(p: &path::Path) -> io::Result<()> {
    let abs = vfs::resolve(p)?;
    let (_, kind) = vfs::session()?.with_path(&abs, vfs::STAT, 0)?;
    if kind != vfs::KIND_DIR {
        return Err(io::const_error!(io::ErrorKind::NotADirectory, "not a directory"));
    }
    vfs::set_cwd(abs);
    Ok(())
}

pub type SplitPaths<'a> = iter::Map<slice::Split<'a, u8, fn(&u8) -> bool>, fn(&'a [u8]) -> PathBuf>;

pub fn split_paths(unparsed: &OsStr) -> SplitPaths<'_> {
    fn is_separator(b: &u8) -> bool {
        *b == PATH_SEPARATOR
    }
    fn into_pathbuf(part: &[u8]) -> PathBuf {
        PathBuf::from(OsStr::from_bytes(part))
    }
    unparsed.as_bytes().split(is_separator as fn(&u8) -> bool).map(into_pathbuf as fn(&[u8]) -> PathBuf)
}

pub type SplitPathsRef<'a> = iter::Map<slice::Split<'a, u8, fn(&u8) -> bool>, fn(&'a [u8]) -> &'a Path>;

pub fn split_paths_ref(unparsed: &OsStr) -> Option<SplitPathsRef<'_>> {
    fn is_separator(b: &u8) -> bool {
        *b == PATH_SEPARATOR
    }
    fn into_path(part: &[u8]) -> &Path {
        Path::new(OsStr::from_bytes(part))
    }
    Some(unparsed.as_bytes().split(is_separator as fn(&u8) -> bool).map(into_path as fn(&[u8]) -> &Path))
}

#[derive(Debug)]
pub struct JoinPathsError;

pub fn join_paths<I, T>(paths: I) -> Result<OsString, JoinPathsError>
where
    I: Iterator<Item = T>,
    T: AsRef<OsStr>,
{
    let mut joined = Vec::new();
    for (i, path) in paths.enumerate() {
        let path = path.as_ref().as_bytes();
        if i > 0 {
            joined.push(PATH_SEPARATOR);
        }
        if path.contains(&PATH_SEPARATOR) {
            return Err(JoinPathsError);
        }
        joined.extend_from_slice(path);
    }
    Ok(OsStringExt::from_vec(joined))
}

impl fmt::Display for JoinPathsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "path segment contains separator `{}`", PATH_SEPARATOR as char)
    }
}

impl crate::error::Error for JoinPathsError {}

/// Programs live in `/system/bin` under the name they were started with.
pub fn current_exe() -> io::Result<PathBuf> {
    let name = crate::env::args_os().next().ok_or(io::const_error!(io::ErrorKind::NotFound, "no program name"))?;
    let p = Path::new(&name);
    if p.is_absolute() { Ok(p.to_path_buf()) } else { Ok(Path::new("/system/bin").join(p)) }
}

pub fn temp_dir() -> PathBuf {
    crate::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/data/tmp"))
}

pub fn home_dir() -> Option<PathBuf> {
    crate::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from)
}
