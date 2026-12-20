//! MetalliumOS: the environment. It starts as the `KEY=VALUE` strings of the argument block after the empty string that
//! ends the command line; `set_var` and `remove_var` change this program's copy (programs it starts get what it passes them).
pub use super::common::Env;
use crate::ffi::{OsStr, OsString};
use crate::io;
use crate::os::metallium::ffi::{OsStrExt, OsStringExt};
use crate::sync::Mutex;

static VARS: Mutex<Option<Vec<(OsString, OsString)>>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Vec<(OsString, OsString)>) -> R) -> R {
    let mut g = VARS.lock().unwrap_or_else(|e| e.into_inner());
    let v = g.get_or_insert_with(|| {
        crate::sys::pal::arg_block()
            .split(|&b| b == 0)
            .skip_while(|s| !s.is_empty())
            .skip(1)
            .filter_map(|e| {
                let i = e.iter().position(|&b| b == b'=')?;
                Some((OsString::from_vec(e[..i].to_vec()), OsString::from_vec(e[i + 1..].to_vec())))
            })
            .collect()
    });
    f(v)
}

pub fn env() -> Env {
    Env::new(with(|v| v.clone()))
}

pub fn getenv(key: &OsStr) -> Option<OsString> {
    with(|v| v.iter().find(|(k, _)| k.as_os_str() == key).map(|(_, val)| val.clone()))
}

pub unsafe fn setenv(key: &OsStr, val: &OsStr) -> io::Result<()> {
    if key.is_empty() || key.as_bytes().contains(&b'=') || key.as_bytes().contains(&0) || val.as_bytes().contains(&0) {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "invalid environment variable"));
    }
    with(|v| match v.iter_mut().find(|(k, _)| k.as_os_str() == key) {
        Some(e) => e.1 = val.to_os_string(),
        None => v.push((key.to_os_string(), val.to_os_string())),
    });
    Ok(())
}

pub unsafe fn unsetenv(key: &OsStr) -> io::Result<()> {
    with(|v| v.retain(|(k, _)| k.as_os_str() != key));
    Ok(())
}
