//! MetalliumOS: TCP, UDP and name lookup through the program's session with the network service `netd` (endpoint in slot
//! 10, session page in slot 11; the program needs network access from its parent). See the kernel's docs/ABI.md, "Network".
//! Every call is answered at once; a call that "would block" leaves a watch in the service, which bumps and wakes the
//! event word at the start of the page when it may be satisfied, so a blocking operation sleeps on that word between tries
//! (at most half a second at a time, in case a wake-up is lost). IPv4 only; a datagram fits one frame (1472 bytes).
#![deny(unsafe_op_in_unsafe_fn)]

use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV4, ToSocketAddrs};
use crate::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use crate::sys::pal::abi::{self, RawLock};
use crate::sys::unsupported;
use crate::time::{Duration, Instant};

const EP_SLOT: u64 = 10;
const PAGE_SLOT: u64 = 11;
const MEM_MAP: u64 = 4;
const DATA: usize = 256;
const MAXIO: usize = 4096 - DATA;
/// The largest datagram: one Ethernet frame (the stack does not fragment).
const MAX_DATAGRAM: usize = 1500 - 28;

const N_STATUS: u64 = 100;
const N_UDP_BIND: u64 = 110;
const N_UDP_SEND: u64 = 111;
const N_UDP_RECV: u64 = 112;
const N_UDP_CLOSE: u64 = 113;
const N_TCP_CONNECT: u64 = 120;
const N_TCP_STATE: u64 = 121;
const N_TCP_WRITE: u64 = 122;
const N_TCP_READ: u64 = 123;
const N_TCP_CLOSE: u64 = 124;
const N_TCP_LISTEN: u64 = 126;
const N_TCP_ACCEPT: u64 = 127;
const N_TCP_UNLISTEN: u64 = 128;
const N_TCP_NODELAY: u64 = 129;
const N_DNS_START: u64 = 130;
const N_DNS_RESULT: u64 = 131;
const N_DNS_RELEASE: u64 = 132;
const N_TCP_SHUTDOWN: u64 = 133;

const S_OK: u64 = 0;
const S_WOULD_BLOCK: u64 = 1;
const S_EOF: u64 = 2;
const S_NO_ADDRESS: u64 = 3;
const S_EXHAUSTED: u64 = 4;
const S_IN_USE: u64 = 5;
const S_BAD_HANDLE: u64 = 6;
const S_FAILED: u64 = 8;
const S_DENIED: u64 = 9;

/// A connection attempt gives up after this long (as the native client does).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const DNS_TIMEOUT: Duration = Duration::from_secs(20);

static LOCK: RawLock = RawLock::new();
/// The page's address (0: not mapped yet; 1: the program has no network access).
static VA: AtomicUsize = AtomicUsize::new(0);

const NO_NET: io::Error = io::const_error!(io::ErrorKind::PermissionDenied, "this program was started without network access");
const NO_V6: io::Error = io::const_error!(io::ErrorKind::Unsupported, "IPv6 is not supported");
const TIMED_OUT: io::Error = io::const_error!(io::ErrorKind::TimedOut, "timed out");
const WOULD_BLOCK: io::Error = io::const_error!(io::ErrorKind::WouldBlock, "the operation would block");
const ZERO_TIMEOUT: io::Error = io::const_error!(io::ErrorKind::InvalidInput, "cannot set a 0 duration timeout");

fn status_error(s: u64, detail: u64) -> io::Error {
    match s {
        S_WOULD_BLOCK => WOULD_BLOCK,
        S_NO_ADDRESS => io::const_error!(io::ErrorKind::AddrNotAvailable, "the machine has no network address yet"),
        S_EXHAUSTED => io::const_error!(io::ErrorKind::OutOfMemory, "the network service is out of sockets"),
        S_IN_USE => io::const_error!(io::ErrorKind::AddrInUse, "address in use"),
        S_BAD_HANDLE => io::const_error!(io::ErrorKind::NotConnected, "not connected"),
        S_DENIED => io::const_error!(io::ErrorKind::PermissionDenied, "not permitted"),
        S_FAILED => conn_error(detail),
        _ => io::const_error!(io::ErrorKind::InvalidInput, "invalid argument"),
    }
}

fn conn_error(code: u64) -> io::Error {
    match code {
        1 => io::const_error!(io::ErrorKind::ConnectionRefused, "connection refused"),
        2 => io::const_error!(io::ErrorKind::ConnectionReset, "connection reset"),
        3 => TIMED_OUT,
        _ => io::const_error!(io::ErrorKind::Other, "the connection failed"),
    }
}

/// The page while the session lock is held.
struct Page<'a> {
    _guard: abi::RawLockGuard<'a>,
    va: usize,
}

fn page() -> io::Result<Page<'static>> {
    let guard = LOCK.lock();
    let mut va = VA.load(Relaxed);
    if va == 0 {
        let r = abi::svc(MEM_MAP, PAGE_SLOT, 0, 1, 0, 0)[0] as i64;
        va = if r <= 0 { 1 } else { r as usize };
        VA.store(va, Relaxed);
    }
    if va == 1 { Err(NO_NET) } else { Ok(Page { _guard: guard, va }) }
}

impl Page<'_> {
    fn put(&self, src: &[u8]) {
        assert!(src.len() <= MAXIO);
        // SAFETY: `va` is the mapped 4096-byte session page; data goes at DATA, `src` fits (checked above) and cannot
        // overlap the foreign mapping. Only touched with the session lock held.
        unsafe { crate::ptr::copy_nonoverlapping(src.as_ptr(), crate::ptr::with_exposed_provenance_mut::<u8>(self.va + DATA), src.len()) }
    }

    fn get(&self, dst: &mut [u8]) {
        assert!(dst.len() <= MAXIO);
        // SAFETY: as in `put`.
        unsafe { crate::ptr::copy_nonoverlapping(crate::ptr::with_exposed_provenance::<u8>(self.va + DATA), dst.as_mut_ptr(), dst.len()) }
    }

    fn call(&self, op: u64, a: u64, b: u64) -> io::Result<[u64; 2]> {
        let r = abi::svc(abi::IPC_CALL, EP_SLOT, op, a, b, 0);
        if r[0] != 0 {
            return Err(crate::sys::pal::vfs::kernel_error(r[0]));
        }
        if r[1] != S_OK {
            return Err(if r[1] == S_EOF { io::const_error!(io::ErrorKind::UnexpectedEof, "end of stream") } else { status_error(r[1], r[2]) });
        }
        Ok([r[2], r[3]])
    }

    fn event(&self) -> &AtomicU32 {
        // SAFETY: offset 0 of the mapped page is a 4-aligned word the service updates atomically; the mapping lives as
        // long as the program.
        unsafe { AtomicU32::from_ptr(crate::ptr::with_exposed_provenance_mut::<u32>(self.va)) }
    }
}

fn simple(op: u64, a: u64, b: u64) -> io::Result<[u64; 2]> {
    page()?.call(op, a, b)
}

/// The event counter, read before a call that may say "would block".
fn event() -> u32 {
    page().map_or(0, |p| p.event().load(crate::sync::atomic::Ordering::Acquire))
}

/// Sleep until the event counter is no longer `seen`, `remaining` is over, or half a second has passed.
fn pause(seen: u32, remaining: Option<Duration>) {
    let va = VA.load(Relaxed);
    if va <= 1 {
        return;
    }
    let mut ticks = 50u64;
    if let Some(r) = remaining {
        ticks = ticks.min(r.as_millis().div_ceil(10).max(1) as u64);
    }
    // SAFETY: as in `Page::event` (the page stays mapped once mapped); waiting needs no lock.
    let word = unsafe { AtomicU32::from_ptr(crate::ptr::with_exposed_provenance_mut::<u32>(va)) };
    abi::wait_word(word, seen, ticks);
}

/// Run `op` until it no longer says "would block": with `nonblocking` once, else up to `timeout` (`None`: no limit).
fn blocking<T>(nonblocking: bool, timeout: Option<Duration>, mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let t0 = Instant::now();
    loop {
        let seen = event();
        match op() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && !nonblocking => {}
            r => return r,
        }
        let remaining = match timeout {
            Some(t) => match t.checked_sub(t0.elapsed()) {
                Some(r) if !r.is_zero() => Some(r),
                _ => return Err(TIMED_OUT),
            },
            None => None,
        };
        pause(seen, remaining);
    }
}

fn v4(addr: &SocketAddr) -> io::Result<SocketAddrV4> {
    match addr {
        SocketAddr::V4(a) => Ok(*a),
        SocketAddr::V6(_) => Err(NO_V6),
    }
}

fn ip_word(ip: &Ipv4Addr) -> u64 {
    u32::from(*ip) as u64
}

fn word_ip(w: u64) -> Ipv4Addr {
    Ipv4Addr::from(w as u32)
}

/// Our own address, if the machine has one.
fn own_ip() -> Ipv4Addr {
    simple(N_STATUS, 0, 0).map_or(Ipv4Addr::UNSPECIFIED, |r| word_ip(r[0] & 0xFFFF_FFFF))
}

/// A timeout as std hands it over: `None` for none; zero is refused.
fn timeout_word(t: Option<Duration>) -> io::Result<u64> {
    match t {
        None => Ok(u64::MAX),
        Some(d) if d.is_zero() => Err(ZERO_TIMEOUT),
        Some(d) => Ok(d.as_nanos().min(u64::MAX as u128 - 1) as u64),
    }
}

fn word_timeout(w: u64) -> Option<Duration> {
    (w != u64::MAX).then(|| Duration::from_nanos(w))
}

// ---- TCP ------------------------------------------------------------------------------------------------------------

pub struct TcpStream {
    id: u64,
    peer: SocketAddrV4,
    nonblocking: AtomicBool,
    nodelay: AtomicBool,
    read_shut: AtomicBool,
    read_timeout: AtomicU64,
    write_timeout: AtomicU64,
    /// Bytes `peek` has taken from the service: the next reads give them first.
    peeked: crate::sync::Mutex<crate::vec::Vec<u8>>,
}

impl TcpStream {
    fn from_handle(id: u64, peer: SocketAddrV4) -> TcpStream {
        TcpStream {
            id,
            peer,
            nonblocking: AtomicBool::new(false),
            nodelay: AtomicBool::new(false),
            read_shut: AtomicBool::new(false),
            read_timeout: AtomicU64::new(u64::MAX),
            write_timeout: AtomicU64::new(u64::MAX),
            peeked: crate::sync::Mutex::new(crate::vec::Vec::new()),
        }
    }

    pub fn connect<A: ToSocketAddrs>(addr: A) -> io::Result<TcpStream> {
        super::each_addr(addr, |a| TcpStream::connect_timeout(a, CONNECT_TIMEOUT))
    }

    pub fn connect_timeout(addr: &SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        if timeout.is_zero() {
            return Err(ZERO_TIMEOUT);
        }
        let a = v4(addr)?;
        let id = simple(N_TCP_CONNECT, ip_word(a.ip()), a.port() as u64)?[0];
        let s = TcpStream::from_handle(id, a); // (dropping it on failure closes the handle)
        blocking(false, Some(timeout), || match s.state()? {
            (1 | 2, ..) => Ok(()),
            (4, e, ..) => Err(conn_error(e)),
            _ => Err(WOULD_BLOCK),
        })?;
        Ok(s)
    }

    /// (state, error, readable, space): state 0 connecting, 1 up, 2 the peer finished sending, 3 closing, 4 closed.
    fn state(&self) -> io::Result<(u64, u64, usize, usize)> {
        let r = simple(N_TCP_STATE, self.id, 0)?;
        Ok((r[0] & 0xFF, (r[0] >> 8) & 0xFF, (r[1] & 0xFFFF_FFFF) as usize, (r[1] >> 32) as usize))
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.read_timeout.store(timeout_word(t)?, Relaxed);
        Ok(())
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.write_timeout.store(timeout_word(t)?, Relaxed);
        Ok(())
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(word_timeout(self.read_timeout.load(Relaxed)))
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(word_timeout(self.write_timeout.load(Relaxed)))
    }

    pub fn peek(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.read_shut.load(Relaxed) {
            return Ok(0);
        }
        let mut pk = self.peeked.lock().unwrap_or_else(|e| e.into_inner());
        if pk.is_empty() {
            let mut tmp = crate::vec![0u8; buf.len().min(MAXIO)];
            let n = blocking(self.nonblocking.load(Relaxed), word_timeout(self.read_timeout.load(Relaxed)), || self.read_once(&mut tmp))?;
            pk.extend_from_slice(&tmp[..n]);
        }
        let n = buf.len().min(pk.len());
        buf[..n].copy_from_slice(&pk[..n]);
        Ok(n)
    }

    /// This end of the connection, as the service reports it in the connection's state.
    fn local(&self) -> io::Result<SocketAddrV4> {
        let r = simple(N_TCP_STATE, self.id, 0)?;
        Ok(SocketAddrV4::new(word_ip(r[0] >> 32), ((r[0] >> 16) & 0xFFFF) as u16))
    }

    fn read_once(&self, buf: &mut [u8]) -> io::Result<usize> {
        let p = page()?;
        let max = buf.len().min(MAXIO);
        match p.call(N_TCP_READ, self.id, max as u64) {
            Ok(r) => {
                let n = (r[0] as usize).min(max);
                p.get(&mut buf[..n]);
                Ok(n)
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
            Err(e) => Err(e),
        }
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.read_shut.load(Relaxed) {
            return Ok(0);
        }
        {
            let mut pk = self.peeked.lock().unwrap_or_else(|e| e.into_inner());
            if !pk.is_empty() {
                let n = buf.len().min(pk.len());
                buf[..n].copy_from_slice(&pk[..n]);
                pk.drain(..n);
                return Ok(n);
            }
        }
        blocking(self.nonblocking.load(Relaxed), word_timeout(self.read_timeout.load(Relaxed)), || self.read_once(buf))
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

    fn write_once(&self, data: &[u8]) -> io::Result<usize> {
        let p = page()?;
        let n = data.len().min(MAXIO);
        p.put(&data[..n]);
        p.call(N_TCP_WRITE, self.id, n as u64).map(|r| (r[0] as usize).min(n))
    }

    pub fn write(&self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        blocking(self.nonblocking.load(Relaxed), word_timeout(self.write_timeout.load(Relaxed)), || self.write_once(data))
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        io::default_write_vectored(|b| self.write(b), bufs)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        Ok(SocketAddr::V4(self.peer))
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        self.local().map(SocketAddr::V4)
    }

    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        if matches!(how, Shutdown::Read | Shutdown::Both) {
            self.read_shut.store(true, Relaxed);
        }
        if matches!(how, Shutdown::Write | Shutdown::Both) {
            simple(N_TCP_SHUTDOWN, self.id, 0)?;
        }
        Ok(())
    }

    pub fn duplicate(&self) -> io::Result<TcpStream> {
        unsupported()
    }

    pub fn set_linger(&self, _: Option<Duration>) -> io::Result<()> {
        unsupported()
    }

    pub fn linger(&self) -> io::Result<Option<Duration>> {
        unsupported()
    }

    pub fn set_keepalive(&self, _: bool) -> io::Result<()> {
        unsupported()
    }

    pub fn keepalive(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_nodelay(&self, on: bool) -> io::Result<()> {
        simple(N_TCP_NODELAY, self.id, on as u64)?;
        self.nodelay.store(on, Relaxed);
        Ok(())
    }

    pub fn nodelay(&self) -> io::Result<bool> {
        Ok(self.nodelay.load(Relaxed))
    }

    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn ttl(&self) -> io::Result<u32> {
        unsupported()
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        let (_, e, ..) = self.state()?;
        Ok((e != 0).then(|| conn_error(e)))
    }

    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
        self.nonblocking.store(on, Relaxed);
        Ok(())
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        let _ = simple(N_TCP_CLOSE, self.id, 0);
    }
}

impl fmt::Debug for TcpStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpStream").field("peer", &self.peer).field("handle", &self.id).finish()
    }
}

pub struct TcpListener {
    id: u64,
    addr: SocketAddrV4,
    nonblocking: AtomicBool,
}

impl TcpListener {
    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<TcpListener> {
        super::each_addr(addr, |a| {
            let a = v4(a)?;
            // the service needs a port: for 0, try free-looking ones from the dynamic range
            let ports: crate::vec::Vec<u16> = if a.port() != 0 {
                crate::vec![a.port()]
            } else {
                let (k0, _) = crate::sys::random::hashmap_random_keys();
                (0..16u64).map(|i| 49152 + ((k0.wrapping_add(i.wrapping_mul(7919))) % 16384) as u16).collect()
            };
            let mut last = None;
            for port in ports {
                match simple(N_TCP_LISTEN, port as u64, 16) {
                    Ok(r) => {
                        return Ok(TcpListener {
                            id: r[0],
                            addr: SocketAddrV4::new(*a.ip(), port),
                            nonblocking: AtomicBool::new(false),
                        });
                    }
                    Err(e) => last = Some(e),
                }
            }
            Err(last.unwrap_or(io::Error::NO_ADDRESSES))
        })
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        let ip = if self.addr.ip().is_unspecified() { own_ip() } else { *self.addr.ip() };
        Ok(SocketAddr::V4(SocketAddrV4::new(ip, self.addr.port())))
    }

    pub fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        let r = blocking(self.nonblocking.load(Relaxed), None, || simple(N_TCP_ACCEPT, self.id, 0))?;
        let peer = SocketAddrV4::new(word_ip(r[1] & 0xFFFF_FFFF), (r[1] >> 32) as u16);
        Ok((TcpStream::from_handle(r[0], peer), SocketAddr::V4(peer)))
    }

    pub fn duplicate(&self) -> io::Result<TcpListener> {
        unsupported()
    }

    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn ttl(&self) -> io::Result<u32> {
        unsupported()
    }

    pub fn set_only_v6(&self, _: bool) -> io::Result<()> {
        Err(NO_V6)
    }

    pub fn only_v6(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
        self.nonblocking.store(on, Relaxed);
        Ok(())
    }
}

impl Drop for TcpListener {
    fn drop(&mut self) {
        let _ = simple(N_TCP_UNLISTEN, self.id, 0);
    }
}

impl fmt::Debug for TcpListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpListener").field("addr", &self.addr).field("handle", &self.id).finish()
    }
}

// ---- UDP ------------------------------------------------------------------------------------------------------------

/// No peer set (`connect`).
const NO_PEER: u64 = u64::MAX;

pub struct UdpSocket {
    id: u64,
    addr: SocketAddrV4,
    /// The `connect`ed peer: address | port << 32, or NO_PEER.
    peer: AtomicU64,
    nonblocking: AtomicBool,
    read_timeout: AtomicU64,
    write_timeout: AtomicU64,
    /// A datagram `peek_from` took from the service: the next receive gives it.
    peeked: crate::sync::Mutex<Option<(crate::vec::Vec<u8>, SocketAddrV4)>>,
}

impl UdpSocket {
    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<UdpSocket> {
        super::each_addr(addr, |a| {
            let a = v4(a)?;
            let r = simple(N_UDP_BIND, a.port() as u64, 0)?;
            Ok(UdpSocket {
                id: r[0],
                addr: SocketAddrV4::new(*a.ip(), r[1] as u16),
                peer: AtomicU64::new(NO_PEER),
                nonblocking: AtomicBool::new(false),
                read_timeout: AtomicU64::new(u64::MAX),
                write_timeout: AtomicU64::new(u64::MAX),
                peeked: crate::sync::Mutex::new(None),
            })
        })
    }

    fn connected(&self) -> Option<SocketAddrV4> {
        match self.peer.load(Relaxed) {
            NO_PEER => None,
            w => Some(SocketAddrV4::new(word_ip(w & 0xFFFF_FFFF), (w >> 32) as u16)),
        }
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.connected().map(SocketAddr::V4).ok_or(io::const_error!(io::ErrorKind::NotConnected, "not connected"))
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        Ok(SocketAddr::V4(self.addr))
    }

    fn recv_once(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddrV4)> {
        let p = page()?;
        let r = p.call(N_UDP_RECV, self.id, 0)?;
        let n = ((r[0] & 0xFFFF_FFFF) as usize).min(buf.len()).min(MAXIO);
        p.get(&mut buf[..n]);
        Ok((n, SocketAddrV4::new(word_ip(r[1]), (r[0] >> 32) as u16)))
    }

    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        if let Some((d, from)) = self.peeked.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let n = buf.len().min(d.len());
            buf[..n].copy_from_slice(&d[..n]);
            return Ok((n, SocketAddr::V4(from)));
        }
        let peer = self.connected();
        blocking(self.nonblocking.load(Relaxed), word_timeout(self.read_timeout.load(Relaxed)), || {
            let (n, from) = self.recv_once(buf)?;
            // a connected socket takes datagrams from its peer only
            if peer.is_some_and(|p| p != from) { Err(WOULD_BLOCK) } else { Ok((n, SocketAddr::V4(from))) }
        })
    }

    pub fn peek_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let mut st = self.peeked.lock().unwrap_or_else(|e| e.into_inner());
        if st.is_none() {
            let peer = self.connected();
            let mut tmp = crate::vec![0u8; MAX_DATAGRAM];
            let (n, from) = blocking(self.nonblocking.load(Relaxed), word_timeout(self.read_timeout.load(Relaxed)), || {
                let (n, from) = self.recv_once(&mut tmp)?;
                if peer.is_some_and(|p| p != from) { Err(WOULD_BLOCK) } else { Ok((n, from)) }
            })?;
            tmp.truncate(n);
            *st = Some((tmp, from));
        }
        let (d, from) = st.as_ref().unwrap();
        let n = buf.len().min(d.len());
        buf[..n].copy_from_slice(&d[..n]);
        Ok((n, SocketAddr::V4(*from)))
    }

    pub fn send_to(&self, data: &[u8], to: &SocketAddr) -> io::Result<usize> {
        let to = v4(to)?;
        if data.len() > MAX_DATAGRAM {
            return Err(io::const_error!(io::ErrorKind::InvalidInput, "datagram too large (at most 1472 bytes: no fragmentation)"));
        }
        let p = page()?;
        p.put(data);
        p.call(N_UDP_SEND, self.id | (data.len() as u64) << 32, ip_word(to.ip()) | (to.port() as u64) << 32)?;
        Ok(data.len())
    }

    pub fn duplicate(&self) -> io::Result<UdpSocket> {
        unsupported()
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.read_timeout.store(timeout_word(t)?, Relaxed);
        Ok(())
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.write_timeout.store(timeout_word(t)?, Relaxed);
        Ok(())
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(word_timeout(self.read_timeout.load(Relaxed)))
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(word_timeout(self.write_timeout.load(Relaxed)))
    }

    pub fn set_broadcast(&self, _: bool) -> io::Result<()> {
        unsupported()
    }

    pub fn broadcast(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_multicast_loop_v4(&self, _: bool) -> io::Result<()> {
        unsupported()
    }

    pub fn multicast_loop_v4(&self) -> io::Result<bool> {
        unsupported()
    }

    pub fn set_multicast_ttl_v4(&self, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn multicast_ttl_v4(&self) -> io::Result<u32> {
        unsupported()
    }

    pub fn set_multicast_loop_v6(&self, _: bool) -> io::Result<()> {
        Err(NO_V6)
    }

    pub fn multicast_loop_v6(&self) -> io::Result<bool> {
        Err(NO_V6)
    }

    pub fn join_multicast_v4(&self, _: &Ipv4Addr, _: &Ipv4Addr) -> io::Result<()> {
        unsupported()
    }

    pub fn join_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        Err(NO_V6)
    }

    pub fn leave_multicast_v4(&self, _: &Ipv4Addr, _: &Ipv4Addr) -> io::Result<()> {
        unsupported()
    }

    pub fn leave_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        Err(NO_V6)
    }

    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn ttl(&self) -> io::Result<u32> {
        unsupported()
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
        self.nonblocking.store(on, Relaxed);
        Ok(())
    }

    pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.recv_from(buf).map(|(n, _)| n)
    }

    pub fn peek(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.peek_from(buf).map(|(n, _)| n)
    }

    pub fn send(&self, data: &[u8]) -> io::Result<usize> {
        let peer = self.connected().ok_or(io::const_error!(io::ErrorKind::NotConnected, "not connected"))?;
        self.send_to(data, &SocketAddr::V4(peer))
    }

    pub fn connect<A: ToSocketAddrs>(&self, addr: A) -> io::Result<()> {
        super::each_addr(addr, |a| {
            let a = v4(a)?;
            self.peer.store(ip_word(a.ip()) | (a.port() as u64) << 32, Relaxed);
            Ok(())
        })
    }
}

impl Drop for UdpSocket {
    fn drop(&mut self) {
        let _ = simple(N_UDP_CLOSE, self.id, 0);
    }
}

impl fmt::Debug for UdpSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UdpSocket").field("addr", &self.addr).field("handle", &self.id).finish()
    }
}

// ---- names ----------------------------------------------------------------------------------------------------------

pub struct LookupHost {
    addrs: crate::vec::IntoIter<Ipv4Addr>,
    port: u16,
}

impl Iterator for LookupHost {
    type Item = SocketAddr;

    fn next(&mut self) -> Option<SocketAddr> {
        self.addrs.next().map(|ip| SocketAddr::V4(SocketAddrV4::new(ip, self.port)))
    }
}

/// A host's addresses: `localhost` is 127.0.0.1, a dotted quad is itself, anything else asks the name server (through
/// the network service).
pub fn lookup_host(host: &str, port: u16) -> io::Result<LookupHost> {
    let found = |v: crate::vec::Vec<Ipv4Addr>| Ok(LookupHost { addrs: v.into_iter(), port });
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return found(crate::vec![ip]);
    }
    if host.eq_ignore_ascii_case("localhost") {
        return found(crate::vec![Ipv4Addr::LOCALHOST]);
    }
    if host.is_empty() || host.len() > 253 {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "invalid host name"));
    }
    let q = {
        let p = page()?;
        p.put(host.as_bytes());
        p.call(N_DNS_START, host.len() as u64, 0)?[0]
    };
    let r = blocking(false, Some(DNS_TIMEOUT), || {
        let p = page()?;
        let n = (p.call(N_DNS_RESULT, q, 0)?[0] as usize).min(MAXIO / 4);
        let mut raw = crate::vec![0u8; n * 4];
        p.get(&mut raw);
        Ok(raw.chunks(4).map(|c| Ipv4Addr::new(c[0], c[1], c[2], c[3])).collect::<crate::vec::Vec<_>>())
    });
    let _ = simple(N_DNS_RELEASE, q, 0);
    match r {
        Ok(v) if !v.is_empty() => found(v),
        Ok(_) => Err(io::const_error!(io::ErrorKind::NotFound, "the name has no addresses")),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => Err(io::const_error!(io::ErrorKind::NotFound, "no such host")),
        Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {
            Err(io::const_error!(io::ErrorKind::Other, "the name server did not answer"))
        }
        Err(e) => Err(e),
    }
}
