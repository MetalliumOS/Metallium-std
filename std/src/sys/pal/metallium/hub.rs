//! Pipes and the standard streams of child programs.
//!
//! A program's standard streams are one endpoint (its slot 7) that it calls: op 1 writes to standard output, op 3 to
//! standard error, op 2 reads standard input (the kernel's docs/ABI.md, "Console"). A parent that redirects a child's
//! streams makes an endpoint, gives the child a send copy as its slot 7, and serves it: that is a `Hub`. Bytes for the
//! parent travel through a `Chan`, an in-memory pipe (also what `std::io::pipe` makes).
//!
//! Nothing runs in the background: the hub is served whenever the parent reads or writes a pipe of the child, or waits
//! for it (`pump`). A child whose standard output goes to a pipe nobody reads stops at its first write, as a Unix child
//! does once the pipe is full. A write the parent cannot take yet (the pipe holds `CAP` bytes) and a read with no input
//! yet are parked (`IPC_DEFER`) and answered when they can be.
#![deny(unsafe_op_in_unsafe_fn)]

use super::abi;
use crate::collections::VecDeque;
use crate::io::{self, Read, Write};
use crate::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use crate::sync::{Arc, Mutex, MutexGuard};

const IPC_RECV: u64 = 2;
const IPC_REPLY: u64 = 8;
const IPC_DEFER: u64 = 47;
const IPC_REPLY_TO: u64 = 48;
const WAIT: u64 = 25;
const CAP_REVOKE: u64 = 6;

/// How much a pipe holds before its writer waits.
pub const CAP: usize = 64 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- Chan: an in-memory pipe ------------------------------------------------------------------------------------------

pub struct Chan {
    st: Mutex<ChanState>,
    /// Bumped (and woken) on every change, for waiters without a hub to serve.
    ver: AtomicU32,
}

struct ChanState {
    buf: VecDeque<u8>,
    readers: usize,
    writers: usize,
    /// The hub whose child writes into this pipe (serving it brings bytes).
    feeder: Option<Arc<Hub>>,
    /// The hub whose child reads this pipe (serving it takes bytes).
    consumer: Option<Arc<Hub>>,
}

impl Chan {
    pub fn new() -> Arc<Chan> {
        Arc::new(Chan {
            st: Mutex::new(ChanState { buf: VecDeque::new(), readers: 0, writers: 0, feeder: None, consumer: None }),
            ver: AtomicU32::new(0),
        })
    }

    fn bump(&self) {
        self.ver.fetch_add(1, Ordering::Release);
        abi::wake_word(&self.ver, u32::MAX as u64);
    }

    pub fn add_reader(&self) {
        lock(&self.st).readers += 1;
    }

    pub fn add_writer(&self) {
        lock(&self.st).writers += 1;
    }

    /// The last reader gone: what is written is thrown away, and no hub is kept alive for it any more.
    pub fn drop_reader(&self) {
        let feeder = {
            let mut st = lock(&self.st);
            st.readers -= 1;
            if st.readers == 0 {
                st.buf.clear();
                st.feeder.take()
            } else {
                None
            }
        };
        drop(feeder);
        self.bump();
    }

    /// The last writer gone: the reader sees the end once the bytes are read.
    pub fn drop_writer(&self) {
        let consumer = {
            let mut st = lock(&self.st);
            st.writers -= 1;
            if st.writers == 0 { st.consumer.take() } else { None }
        };
        if let Some(h) = consumer {
            h.step(); // (a child waiting for input gets its end now)
        }
        self.bump();
    }

    pub fn set_feeder(&self, h: &Arc<Hub>) {
        lock(&self.st).feeder = Some(h.clone());
    }

    pub fn set_consumer(&self, h: &Arc<Hub>) {
        lock(&self.st).consumer = Some(h.clone());
    }

    fn feeder(&self) -> Option<Arc<Hub>> {
        lock(&self.st).feeder.clone()
    }

    fn consumer(&self) -> Option<Arc<Hub>> {
        lock(&self.st).consumer.clone()
    }

    fn len(&self) -> usize {
        lock(&self.st).buf.len()
    }

    /// Bytes if there are any, `Some(0)` at the end, `None` if a reader would have to wait.
    pub fn try_read(&self, out: &mut [u8]) -> Option<usize> {
        let n = {
            let mut st = lock(&self.st);
            if st.buf.is_empty() {
                return if st.writers == 0 { Some(0) } else { None };
            }
            let n = out.len().min(st.buf.len());
            for (o, b) in out.iter_mut().zip(st.buf.drain(..n)) {
                *o = b;
            }
            n
        };
        self.bump();
        Some(n)
    }

    /// Take `data` whatever the fill (a hub cannot refuse a child's write); whether the pipe is now over `CAP`. Without a
    /// reader the bytes are dropped.
    fn push_all(&self, data: &[u8]) -> bool {
        let full = {
            let mut st = lock(&self.st);
            if st.readers == 0 {
                return false;
            }
            st.buf.extend(data);
            st.buf.len() > CAP
        };
        self.bump();
        full
    }

    fn try_write(&self, data: &[u8]) -> io::Result<Option<usize>> {
        let n = {
            let mut st = lock(&self.st);
            if st.readers == 0 {
                return Err(io::const_error!(io::ErrorKind::BrokenPipe, "the reading end of the pipe is closed"));
            }
            let room = CAP.saturating_sub(st.buf.len());
            if room == 0 {
                return Ok(None);
            }
            let n = room.min(data.len());
            st.buf.extend(&data[..n]);
            n
        };
        self.bump();
        Ok(Some(n))
    }

    pub fn read(&self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let seen = self.ver.load(Ordering::Acquire);
            if let Some(n) = self.try_read(out) {
                if let Some(h) = self.feeder() {
                    h.step(); // (room again: a parked writer can go on)
                }
                return Ok(n);
            }
            match self.feeder() {
                Some(h) => h.pump(),
                None => {
                    abi::wait_word(&self.ver, seen, 0);
                }
            }
        }
    }

    pub fn write(&self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        loop {
            let seen = self.ver.load(Ordering::Acquire);
            if let Some(n) = self.try_write(data)? {
                if let Some(h) = self.consumer() {
                    h.step(); // (a parked read of the child's can be answered)
                }
                return Ok(n);
            }
            match self.consumer() {
                Some(h) => h.pump(),
                None => {
                    abi::wait_word(&self.ver, seen, 0);
                }
            }
        }
    }

    /// Wait (serving whatever feeds the pipe) until it may have changed since `seen`, for at most a tick.
    pub fn wait_change(&self, seen: u32) {
        match self.feeder() {
            Some(h) => h.pump(),
            None => {
                abi::wait_word(&self.ver, seen, 1);
            }
        }
    }

    pub fn version(&self) -> u32 {
        self.ver.load(Ordering::Acquire)
    }
}

// ---- Hub: the parent's side of a child's standard streams ---------------------------------------------------------------

pub enum Sink {
    Discard,
    ParentOut,
    ParentErr,
    File(crate::sys::fs::File),
    /// (counted as a writer of the pipe)
    Chan(Arc<Chan>),
}

pub enum Source {
    Eof,
    ParentIn,
    File(crate::sys::fs::File),
    /// (counted as a reader of the pipe)
    Chan(Arc<Chan>),
}

impl Sink {
    /// Whether the writer has to wait.
    fn put(&mut self, data: &[u8]) -> bool {
        match self {
            Sink::Discard => false,
            Sink::ParentOut => {
                let _ = crate::sys::stdio::Stdout::new().write_all(data);
                false
            }
            Sink::ParentErr => {
                let _ = crate::sys::stdio::Stderr::new().write_all(data);
                false
            }
            Sink::File(f) => {
                let mut rest = data;
                while !rest.is_empty() {
                    match f.write(rest) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => rest = &rest[n..],
                    }
                }
                false
            }
            Sink::Chan(c) => c.push_all(data),
        }
    }

    fn full(&self) -> bool {
        matches!(self, Sink::Chan(c) if c.len() > CAP)
    }

    fn close(&mut self) {
        if let Sink::Chan(c) = crate::mem::replace(self, Sink::Discard) {
            let feeder = lock(&c.st).feeder.take();
            drop(feeder);
            c.drop_writer();
        }
    }
}

impl Source {
    /// Up to `want` bytes of input, `Some(empty)` at its end, `None` if there are none yet.
    fn take(&mut self, want: usize) -> Option<([u8; 23], usize)> {
        let mut b = [0u8; 23];
        let want = want.min(23);
        let n = match self {
            Source::Eof => 0,
            Source::ParentIn => crate::sys::stdio::Stdin::new().read(&mut b[..want]).unwrap_or(0),
            Source::File(f) => f.read(&mut b[..want]).unwrap_or(0),
            Source::Chan(c) => c.try_read(&mut b[..want])?,
        };
        Some((b, n))
    }

    fn close(&mut self) {
        if let Source::Chan(c) = crate::mem::replace(self, Source::Eof) {
            let consumer = lock(&c.st).consumer.take();
            drop(consumer);
            c.drop_reader();
        }
    }
}

pub struct Hub {
    /// The endpoint (send, receive, grant); the child holds a send copy.
    ep: u64,
    tid: AtomicU64,
    st: Mutex<HubState>,
    /// Pumps in a row that found nothing to do.
    idle: AtomicU32,
}

struct HubState {
    out: Sink,
    err: Sink,
    inp: Source,
    /// A read of the child's that is waiting for input: (token, bytes wanted).
    reader: Option<(u64, usize)>,
    /// Writes of the child's waiting for room in a pipe.
    writers: crate::vec::Vec<u64>,
    /// The child's exit code, once it has ended (and been collected).
    status: Option<u64>,
}

fn reply(w: [u64; 3]) {
    abi::svc(IPC_REPLY, w[0], w[1], w[2], 0, 0);
}

fn reply_to(token: u64, w: [u64; 3]) {
    abi::svc(IPC_REPLY_TO, token, w[0], w[1], w[2], 0);
}

/// Park the call being served; its token.
fn defer() -> Option<u64> {
    let r = abi::svc(IPC_DEFER, 0, 0, 0, 0, 0)[0] as i64;
    (r >= 0).then_some(r as u64)
}

/// The answer to a read: the count in the low byte, then the bytes (23 at most) in the rest of the three words.
fn input_words(b: &[u8; 23], n: usize) -> [u64; 3] {
    let mut w = [0u8; 24];
    w[1..24].copy_from_slice(b);
    w[0] = n as u8;
    let word = |o: usize| u64::from_le_bytes(w[o..o + 8].try_into().unwrap());
    [word(0), word(8), word(16)]
}

impl Hub {
    /// A hub for a child not started yet, on the endpoint in slot `ep` (it takes it: dropping the hub revokes it).
    pub fn new(ep: u64) -> Arc<Hub> {
        Arc::new(Hub {
            ep,
            tid: AtomicU64::new(0),
            idle: AtomicU32::new(0),
            st: Mutex::new(HubState {
                out: Sink::Discard,
                err: Sink::Discard,
                inp: Source::Eof,
                reader: None,
                writers: crate::vec::Vec::new(),
                status: None,
            }),
        })
    }

    pub fn set_streams(&self, inp: Source, out: Sink, err: Sink) {
        let mut st = lock(&self.st);
        st.inp = inp;
        st.out = out;
        st.err = err;
    }

    /// The endpoint's slot (what the child is given, send only).
    pub fn ep_slot(&self) -> u64 {
        self.ep
    }

    pub fn set_child(&self, tid: u64) {
        self.tid.store(tid, Ordering::Relaxed);
    }

    pub fn status(&self) -> Option<u64> {
        lock(&self.st).status
    }

    /// Serve what can be served now, without waiting: queued calls of the child, a parked read whose input has come, parked
    /// writes whose pipe has room. Whether anything happened.
    pub fn step(&self) -> bool {
        let mut st = lock(&self.st);
        let mut progress = false;
        if !st.writers.is_empty() && !st.out.full() && !st.err.full() {
            for t in crate::mem::take(&mut st.writers) {
                reply_to(t, [0, 0, 0]);
            }
            progress = true;
        }
        if let Some((tok, want)) = st.reader {
            if let Some((b, n)) = st.inp.take(want) {
                reply_to(tok, input_words(&b, n));
                st.reader = None;
                progress = true;
            }
        }
        loop {
            let r = abi::svc(IPC_RECV, self.ep, 1, 0, 0, 0);
            if r[0] != 0 {
                break; // nothing queued (or the endpoint is gone)
            }
            progress = true;
            let (call, w0, w1, w2) = (r[5] == 1, r[2], r[3], r[4]);
            match w0 & 0xFF {
                op @ (1 | 3) => {
                    let n = (((w0 >> 8) & 0xFF) as usize).min(22);
                    let mut b = [0u8; 22];
                    b[..6].copy_from_slice(&(w0 >> 16).to_le_bytes()[..6]);
                    b[6..14].copy_from_slice(&w1.to_le_bytes());
                    b[14..22].copy_from_slice(&w2.to_le_bytes());
                    let sink = if op == 1 { &mut st.out } else { &mut st.err };
                    let wait = sink.put(&b[..n]);
                    if call {
                        match wait.then(defer).flatten() {
                            Some(t) => st.writers.push(t),
                            None => reply([0, 0, 0]),
                        }
                    }
                }
                2 if call => {
                    let want = (((w0 >> 8) & 0xFF) as usize).clamp(1, 23);
                    match st.inp.take(want) {
                        Some((b, n)) => reply(input_words(&b, n)),
                        None => match defer() {
                            Some(t) => st.reader = Some((t, want)),
                            None => reply(input_words(&[0; 23], 0)),
                        },
                    }
                }
                _ if call => reply([0, 0, 0]),
                _ => {}
            }
        }
        if progress {
            self.idle.store(0, Ordering::Relaxed);
        }
        progress
    }

    /// Has the child ended? Then collect it, serve what it left queued, and close its pipes.
    pub fn check_exit(&self) -> bool {
        if lock(&self.st).status.is_some() {
            return true;
        }
        let tid = self.tid.load(Ordering::Relaxed);
        if tid == 0 {
            return false;
        }
        let r = abi::svc(WAIT, tid, 1, 0, 0, 0)[0] as i64;
        if r == abi::E_AGAIN {
            return false;
        }
        self.step();
        let mut st = lock(&self.st);
        st.status = Some(r as u64);
        st.reader = None;
        st.writers.clear();
        st.out.close();
        st.err.close();
        st.inp.close();
        true
    }

    /// Serve the child once, waiting a little if there was nothing to do: what blocking pipe operations and waits run in a
    /// loop. Also serves the hubs at the other ends of the child's pipes (one child's output going to another's input).
    pub fn pump(&self) {
        if self.step() {
            return;
        }
        let (src, sinks) = {
            let st = lock(&self.st);
            let src = match &st.inp {
                Source::Chan(c) => c.feeder(),
                _ => None,
            };
            let sink = |s: &Sink| match s {
                Sink::Chan(c) => c.consumer(),
                _ => None,
            };
            (src, [sink(&st.out), sink(&st.err)])
        };
        let mut moved = false;
        for h in src.iter().chain(sinks.iter().flatten()) {
            if !crate::ptr::eq(Arc::as_ptr(h), self) {
                // (that child ending is what ends this one's input: its pipe closes when it is collected)
                let ended = h.status().is_some();
                moved |= h.step() || (!ended && h.check_exit());
            }
        }
        if moved || self.check_exit() {
            return;
        }
        // nothing yet. A child that is streaming calls again within microseconds of our answer, so keep looking for a
        // few milliseconds (each call carries only 22 bytes: sleeping between them would make a stream crawl); a child
        // that has been quiet for a while is only looked at every tick.
        let quiet = self.idle.fetch_add(1, Ordering::Relaxed);
        if quiet < 200 {
            let t0 = abi::clock_ns(false).unwrap_or(0);
            let mut i = 0u32;
            loop {
                abi::svc(abi::YIELD, 0, 0, 0, 0, 0);
                if self.step() {
                    return;
                }
                i += 1;
                if i % 32 == 0 && (self.check_exit() || abi::clock_ns(false).unwrap_or(u64::MAX).saturating_sub(t0) > 3_000_000) {
                    break;
                }
            }
        }
        abi::svc(abi::SLEEP_US, 1000, 0, 0, 0, 0);
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        let st = self.st.get_mut().unwrap_or_else(|e| e.into_inner());
        st.out.close();
        st.err.close();
        st.inp.close();
        // (a child still running finds its streams gone and writes to the kernel console instead)
        abi::svc(CAP_REVOKE, self.ep, 1, 0, 0, 0);
    }
}
