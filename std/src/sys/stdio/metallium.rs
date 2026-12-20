//! MetalliumOS: standard input, output and error. When the parent gave the program an endpoint in slot 7 they go through it,
//! one call at a time (WRITE: `w0` = 1 (output) or 3 (error) | n << 8 | the first 6 bytes << 16, `w1`, `w2` the next 16,
//! n <= 22; READ: `w0` = 2 | max << 8, max <= 23, the reply `w0` = n | the first 7 bytes << 8, `w1`, `w2` the next 16, n = 0
//! the end of input). Without one (or once a call fails) output goes to the kernel's console and input is empty.
use crate::io;
use crate::sync::atomic::{AtomicU8, Ordering::Relaxed};
use crate::sys::pal::abi;

pub const STDIN_BUF_SIZE: usize = crate::sys::io::DEFAULT_BUF_SIZE;

/// 0 not tried yet, 1 the endpoint works, 2 there is none.
static ENDPOINT: AtomicU8 = AtomicU8::new(0);

fn le(b: &[u8]) -> u64 {
    b.iter().enumerate().fold(0, |v, (i, &x)| v | (x as u64) << (8 * i))
}

fn unle(v: u64, out: &mut [u8]) {
    for (i, o) in out.iter_mut().enumerate() {
        *o = (v >> (8 * i)) as u8;
    }
}

fn write(op: u64, bytes: &[u8]) {
    let mut rest = bytes;
    while ENDPOINT.load(Relaxed) != 2 && !rest.is_empty() {
        let n = rest.len().min(22);
        let c = &rest[..n];
        let w0 = op | (n as u64) << 8 | le(&c[..n.min(6)]) << 16;
        let w1 = if n > 6 { le(&c[6..n.min(14)]) } else { 0 };
        let w2 = if n > 14 { le(&c[14..n]) } else { 0 };
        if abi::svc(abi::IPC_CALL, abi::STDIO_SLOT, w0, w1, w2, 0)[0] != 0 {
            ENDPOINT.store(2, Relaxed);
            break;
        }
        ENDPOINT.store(1, Relaxed);
        rest = &rest[n..];
    }
    for chunk in rest.chunks(200) {
        abi::svc(abi::LOG, abi::CONSOLE_SLOT, chunk.as_ptr().expose_provenance() as u64, chunk.len() as u64, 0, 0);
    }
}

pub struct Stdin;
pub struct Stdout;
pub struct Stderr;

impl Stdin {
    pub const fn new() -> Stdin {
        Stdin
    }
}

impl io::Read for Stdin {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if ENDPOINT.load(Relaxed) == 2 || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min(23);
        let r = abi::svc(abi::IPC_CALL, abi::STDIO_SLOT, 2 | (want as u64) << 8, 0, 0, 0);
        if r[0] != 0 {
            ENDPOINT.store(2, Relaxed);
            return Ok(0);
        }
        ENDPOINT.store(1, Relaxed);
        let n = ((r[1] & 0xFF) as usize).min(want);
        let mut tmp = [0u8; 23];
        unle(r[1] >> 8, &mut tmp[..7]);
        unle(r[2], &mut tmp[7..15]);
        unle(r[3], &mut tmp[15..23]);
        buf[..n].copy_from_slice(&tmp[..n]);
        Ok(n)
    }
}

impl Stdout {
    pub const fn new() -> Stdout {
        Stdout
    }
}

impl io::Write for Stdout {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write(1, buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stderr {
    pub const fn new() -> Stderr {
        Stderr
    }
}

impl io::Write for Stderr {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write(3, buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Whether this program's standard streams may be an endpoint in slot 7 (not yet known counts as yes): what a child
/// that inherits them is given.
pub fn has_endpoint() -> bool {
    ENDPOINT.load(Relaxed) != 2
}

/// Slot 7 turned out to be empty (a start that delegated it failed).
pub fn no_endpoint() {
    ENDPOINT.store(2, Relaxed);
}

pub fn is_ebadf(_err: &io::Error) -> bool {
    false
}

pub fn panic_output() -> Option<impl io::Write> {
    Some(Stderr::new())
}
