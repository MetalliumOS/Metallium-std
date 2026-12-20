//! MetalliumOS: pipes are in-memory buffers inside the program (`sys::pal::hub::Chan`); a child program's piped stream
//! is one too, filled and drained as its parent serves the child's stream endpoint.
use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::sync::Arc;
use crate::sys::pal::hub::Chan;

pub struct Pipe {
    pub(crate) chan: Arc<Chan>,
    pub(crate) writer: bool,
}

pub fn pipe() -> io::Result<(Pipe, Pipe)> {
    let c = Chan::new();
    Ok((Pipe::reader(c.clone()), Pipe::writer(c)))
}

impl Pipe {
    pub(crate) fn reader(chan: Arc<Chan>) -> Pipe {
        chan.add_reader();
        Pipe { chan, writer: false }
    }

    pub(crate) fn writer(chan: Arc<Chan>) -> Pipe {
        chan.add_writer();
        Pipe { chan, writer: true }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(if self.writer { Pipe::writer(self.chan.clone()) } else { Pipe::reader(self.chan.clone()) })
    }

    fn wrong_end() -> io::Error {
        io::const_error!(io::ErrorKind::Unsupported, "this is the other end of the pipe")
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        if self.writer {
            return Err(Self::wrong_end());
        }
        self.chan.read(buf)
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        io::default_read_buf(|b| self.read(b), cursor)
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        io::default_read_vectored(|b| self.read(b), bufs)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    pub fn read_to_end(&self, buf: &mut Vec<u8>) -> io::Result<usize> {
        let start = buf.len();
        let mut chunk = [0u8; 4096];
        loop {
            match self.read(&mut chunk)? {
                0 => return Ok(buf.len() - start),
                n => buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        if !self.writer {
            return Err(Self::wrong_end());
        }
        self.chan.write(buf)
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        io::default_write_vectored(|b| self.write(b), bufs)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        if self.writer { self.chan.drop_writer() } else { self.chan.drop_reader() }
    }
}

impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pipe").field("writer", &self.writer).finish_non_exhaustive()
    }
}
