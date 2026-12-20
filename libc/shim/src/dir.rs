//! `opendir` and friends over std::fs::read_dir (the whole listing is read when the directory is opened).
use super::errno::{self, fail_with};
use std::ffi::{c_char, c_int};

#[repr(C)]
pub struct Dirent {
    d_ino: u64,
    d_type: u8,
    d_name: [u8; 256],
}

pub struct Dir {
    entries: Vec<(String, u8)>,
    pos: usize,
    ent: Dirent,
}

const DT_DIR: u8 = 3;
const DT_REG: u8 = 6;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn opendir(p: *const c_char) -> *mut Dir {
    let Some(p) = (unsafe { super::path(p) }) else {
        super::errno::set_errno(errno::EINVAL);
        return std::ptr::null_mut();
    };
    let rd = match std::fs::read_dir(p) {
        Ok(r) => r,
        Err(e) => {
            super::errno::set_errno(errno::of_error(&e));
            return std::ptr::null_mut();
        }
    };
    let mut entries = vec![(".".to_string(), DT_DIR), ("..".to_string(), DT_DIR)];
    for e in rd.flatten() {
        let t = if e.file_type().is_ok_and(|t| t.is_dir()) { DT_DIR } else { DT_REG };
        entries.push((e.file_name().to_string_lossy().into_owned(), t));
    }
    Box::into_raw(Box::new(Dir { entries, pos: 0, ent: Dirent { d_ino: 0, d_type: 0, d_name: [0; 256] } }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn readdir(d: *mut Dir) -> *mut Dirent {
    let d = unsafe { &mut *d };
    let Some((name, t)) = d.entries.get(d.pos) else { return std::ptr::null_mut() };
    d.pos += 1;
    d.ent.d_ino = d.pos as u64;
    d.ent.d_type = *t;
    let n = name.len().min(255);
    d.ent.d_name[..n].copy_from_slice(&name.as_bytes()[..n]);
    d.ent.d_name[n] = 0;
    &raw mut d.ent
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rewinddir(d: *mut Dir) {
    unsafe { (*d).pos = 0 };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn closedir(d: *mut Dir) -> c_int {
    if d.is_null() {
        return fail_with(errno::EBADF);
    }
    drop(unsafe { Box::from_raw(d) });
    0
}
