//! BSD sockets over std::net (TCP and UDP over IPv4), `poll` and `select`, `getaddrinfo`, and the `inet_*` helpers.
//! A blocking call runs on a handle taken out of the descriptor table first (`Arc`), so a thread waiting in `recv` does not stop another from `send`ing on the same socket.
use super::errno::{self, fail, fail_with};
use super::fd::{self, Obj};
use std::ffi::{c_char, c_int, c_void};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

const AF_INET: c_int = 2;
const SOCK_STREAM: c_int = 1;
const SOCK_DGRAM: c_int = 2;
const SOCK_NONBLOCK: c_int = 0x4000;
const MSG_PEEK: c_int = 2;
const MSG_DONTWAIT: c_int = 0x40;
const EAFNOSUPPORT: c_int = 106;
const ENOTSOCK: c_int = 108;
const EPROTONOSUPPORT: c_int = 123;
const ENOTCONN: c_int = 128;
const EOPNOTSUPP: c_int = 95;
const EISCONN: c_int = 127;

pub enum Inner {
    Fresh,
    Tcp(Arc<TcpStream>),
    Listen(Arc<TcpListener>),
    Udp(Arc<UdpSocket>),
}

pub struct Sock {
    kind: c_int,
    inner: Inner,
    nonblock: bool,
    rcv: Option<Duration>,
    snd: Option<Duration>,
    bound: Option<SocketAddr>,
    nodelay: bool,
    /// A connection `poll` accepted ahead of the program's `accept`.
    pending: Option<(TcpStream, SocketAddr)>,
}

#[repr(C)]
pub struct SockAddrIn {
    family: u16,
    port: u16, // network order
    addr: [u8; 4],
    zero: [u8; 8],
}

unsafe fn to_addr(a: *const c_void, len: u32) -> Result<SocketAddr, c_int> {
    if a.is_null() || (len as usize) < size_of::<SockAddrIn>() {
        return Err(errno::EINVAL);
    }
    let a = unsafe { &*(a as *const SockAddrIn) };
    if a.family as c_int != AF_INET {
        return Err(EAFNOSUPPORT);
    }
    Ok(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(a.addr), u16::from_be(a.port))))
}

unsafe fn put_addr(a: SocketAddr, out: *mut c_void, len: *mut u32) {
    let SocketAddr::V4(v4) = a else { return };
    if out.is_null() || len.is_null() {
        return;
    }
    let sa = SockAddrIn { family: AF_INET as u16, port: v4.port().to_be(), addr: v4.ip().octets(), zero: [0; 8] };
    unsafe {
        let n = (*len as usize).min(size_of::<SockAddrIn>());
        std::ptr::copy_nonoverlapping(&sa as *const _ as *const u8, out as *mut u8, n);
        *len = size_of::<SockAddrIn>() as u32;
    }
}

fn with<R>(fd: c_int, f: impl FnOnce(&mut Sock) -> Result<R, c_int>) -> Result<R, c_int> {
    let Some(s) = fd::get(fd) else { return Err(errno::EBADF) };
    match &mut *s.lock().unwrap() {
        Obj::Sock(s) => f(s),
        _ => Err(ENOTSOCK),
    }
}

fn err_of<T>(r: Result<T, c_int>) -> c_int
where
    T: Into<i64>,
{
    match r {
        Ok(v) => v.into() as c_int,
        Err(e) => fail_with(e),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn socket(domain: c_int, ty: c_int, _proto: c_int) -> c_int {
    if domain != AF_INET {
        return fail_with(EAFNOSUPPORT);
    }
    let kind = ty & 0xff;
    if kind != SOCK_STREAM && kind != SOCK_DGRAM {
        return fail_with(EPROTONOSUPPORT);
    }
    fd::put(Obj::Sock(Sock { kind, inner: Inner::Fresh, nonblock: ty & SOCK_NONBLOCK != 0, rcv: None, snd: None, bound: None, nodelay: false, pending: None }))
}

impl Sock {
    /// Close both directions of a connected stream (when its descriptor is closed).
    pub fn shutdown_all(&self) {
        if let Inner::Tcp(t) = &self.inner {
            let _ = t.shutdown(Shutdown::Both);
        }
    }
    fn udp(&mut self) -> Result<Arc<UdpSocket>, c_int> {
        match &self.inner {
            Inner::Udp(u) => Ok(u.clone()),
            Inner::Fresh if self.kind == SOCK_DGRAM => {
                let u = UdpSocket::bind(self.bound.unwrap_or(SocketAddr::from(([0, 0, 0, 0], 0)))).map_err(|e| errno::of_error(&e))?;
                u.set_read_timeout(self.rcv).ok();
                u.set_write_timeout(self.snd).ok();
                let u = Arc::new(u);
                self.inner = Inner::Udp(u.clone());
                Ok(u)
            }
            _ => Err(EOPNOTSUPP),
        }
    }
    fn tcp(&self) -> Result<Arc<TcpStream>, c_int> {
        match &self.inner {
            Inner::Tcp(t) => Ok(t.clone()),
            Inner::Listen(_) => Err(EOPNOTSUPP),
            _ => Err(ENOTCONN),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bind(fd: c_int, a: *const c_void, len: u32) -> c_int {
    let addr = match unsafe { to_addr(a, len) } {
        Ok(a) => a,
        Err(e) => return fail_with(e),
    };
    err_of(with(fd, |s| {
        if s.bound.is_some() || !matches!(s.inner, Inner::Fresh) {
            return Err(errno::EINVAL);
        }
        s.bound = Some(addr);
        if s.kind == SOCK_DGRAM {
            s.udp()?;
        }
        Ok(0i32)
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn listen(fd: c_int, _backlog: c_int) -> c_int {
    err_of(with(fd, |s| {
        if s.kind != SOCK_STREAM {
            return Err(EOPNOTSUPP);
        }
        if matches!(s.inner, Inner::Listen(_)) {
            return Ok(0i32);
        }
        let l = TcpListener::bind(s.bound.unwrap_or(SocketAddr::from(([0, 0, 0, 0], 0)))).map_err(|e| errno::of_error(&e))?;
        s.inner = Inner::Listen(Arc::new(l));
        Ok(0)
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn connect(fd: c_int, a: *const c_void, len: u32) -> c_int {
    let addr = match unsafe { to_addr(a, len) } {
        Ok(a) => a,
        Err(e) => return fail_with(e),
    };
    err_of(with(fd, |s| match s.kind {
        SOCK_STREAM => {
            if !matches!(s.inner, Inner::Fresh) {
                return Err(EISCONN);
            }
            let t = TcpStream::connect(addr).map_err(|e| errno::of_error(&e))?;
            t.set_read_timeout(s.rcv).ok();
            t.set_write_timeout(s.snd).ok();
            t.set_nodelay(s.nodelay).ok();
            t.set_nonblocking(s.nonblock).ok();
            s.inner = Inner::Tcp(Arc::new(t));
            Ok(0i32)
        }
        _ => {
            let u = s.udp()?;
            u.connect(addr).map_err(|e| errno::of_error(&e))?;
            Ok(0)
        }
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn accept(fd: c_int, out: *mut c_void, len: *mut u32) -> c_int {
    let (l, nonblock, rcv, snd, pending) = match with(fd, |s| match &s.inner {
        Inner::Listen(l) => Ok((l.clone(), s.nonblock, s.rcv, s.snd, s.pending.take())),
        _ => Err(errno::EINVAL),
    }) {
        Ok(x) => x,
        Err(e) => return fail_with(e),
    };
    let got = match pending {
        Some(p) => Ok(p),
        None => {
            l.set_nonblocking(nonblock).ok();
            l.accept()
        }
    };
    match got {
        Ok((t, peer)) => {
            t.set_nonblocking(false).ok();
            t.set_read_timeout(rcv).ok();
            t.set_write_timeout(snd).ok();
            unsafe { put_addr(peer, out, len) };
            fd::put(Obj::Sock(Sock { kind: SOCK_STREAM, inner: Inner::Tcp(Arc::new(t)), nonblock, rcv, snd, bound: None, nodelay: false, pending: None }))
        }
        Err(e) => fail(e),
    }
}

/// How a call waits: blocking, or the socket's nonblocking flag, or this call's MSG_DONTWAIT.
fn nb(s: &Sock, flags: c_int) -> bool {
    s.nonblock || flags & MSG_DONTWAIT != 0
}

fn result_len(r: Result<usize, c_int>) -> isize {
    match r {
        Ok(n) => n as isize,
        Err(e) => fail_with(e),
    }
}

fn code(e: std::io::Error) -> c_int {
    errno::of_error(&e)
}

pub fn read_sock(s: &mut Sock, buf: &mut [u8], flags: c_int, from: Option<&mut Option<SocketAddr>>) -> Result<usize, c_int> {
    let nonblock = nb(s, flags);
    match s.kind {
        SOCK_STREAM => {
            let t = s.tcp()?;
            t.set_nonblocking(nonblock).ok();
            (if flags & MSG_PEEK != 0 { t.peek(buf) } else { (&*t).read(buf) }).map_err(code)
        }
        _ => {
            let u = s.udp()?;
            u.set_nonblocking(nonblock).ok();
            let (n, a) = (if flags & MSG_PEEK != 0 { u.peek_from(buf) } else { u.recv_from(buf) }).map_err(code)?;
            if let Some(f) = from {
                *f = Some(a);
            }
            Ok(n)
        }
    }
}

/// Run `f` on the socket's own handle outside the table lock (a blocking call must not hold it).
fn io_on<R>(fd: c_int, f: impl FnOnce(&mut Sock) -> Result<R, c_int>) -> Result<R, c_int> {
    let Some(slot) = fd::get(fd) else { return Err(errno::EBADF) };
    // (the table lock is held only to copy what the call needs: the handles are `Arc`s)
    let mut copy = match &*slot.lock().unwrap() {
        Obj::Sock(s) => Sock {
            kind: s.kind,
            inner: match &s.inner {
                Inner::Fresh => Inner::Fresh,
                Inner::Tcp(t) => Inner::Tcp(t.clone()),
                Inner::Listen(l) => Inner::Listen(l.clone()),
                Inner::Udp(u) => Inner::Udp(u.clone()),
            },
            nonblock: s.nonblock,
            rcv: s.rcv,
            snd: s.snd,
            bound: s.bound,
            nodelay: s.nodelay,
            pending: None,
        },
        _ => return Err(ENOTSOCK),
    };
    let r = f(&mut copy);
    // (a datagram socket bound by its first use is kept bound)
    if let (Inner::Udp(u), Obj::Sock(s)) = (&copy.inner, &mut *slot.lock().unwrap()) {
        if matches!(s.inner, Inner::Fresh) {
            s.inner = Inner::Udp(u.clone());
        }
    }
    r
}

/// `read` and `write` on a socket descriptor.
pub fn read_fd(fd: c_int, b: &mut [u8]) -> isize {
    result_len(io_on(fd, |s| read_sock(s, b, 0, None)))
}
pub fn write_fd(fd: c_int, b: &[u8]) -> isize {
    result_len(io_on(fd, |s| write_sock(s, b, 0, None)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn recv(fd: c_int, buf: *mut c_void, n: usize, flags: c_int) -> isize {
    unsafe { recvfrom(fd, buf, n, flags, std::ptr::null_mut(), std::ptr::null_mut()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn recvfrom(fd: c_int, buf: *mut c_void, n: usize, flags: c_int, from: *mut c_void, flen: *mut u32) -> isize {
    let b = unsafe { std::slice::from_raw_parts_mut(buf as *mut u8, n) };
    let mut peer = None;
    match io_on(fd, |s| read_sock(s, b, flags, Some(&mut peer))) {
        Ok(k) => {
            if let Some(p) = peer {
                unsafe { put_addr(p, from, flen) };
            }
            k as isize
        }
        Err(e) => fail_with(e),
    }
}

pub fn write_sock(s: &mut Sock, buf: &[u8], flags: c_int, to: Option<SocketAddr>) -> Result<usize, c_int> {
    let nonblock = nb(s, flags);
    match s.kind {
        SOCK_STREAM => {
            let t = s.tcp()?;
            t.set_nonblocking(nonblock).ok();
            (&*t).write(buf).map_err(code)
        }
        _ => {
            let u = s.udp()?;
            u.set_nonblocking(nonblock).ok();
            match to {
                Some(a) => u.send_to(buf, a),
                None => u.send(buf),
            }
            .map_err(code)
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn send(fd: c_int, buf: *const c_void, n: usize, flags: c_int) -> isize {
    unsafe { sendto(fd, buf, n, flags, std::ptr::null(), 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendto(fd: c_int, buf: *const c_void, n: usize, flags: c_int, to: *const c_void, tlen: u32) -> isize {
    let b = unsafe { std::slice::from_raw_parts(buf as *const u8, n) };
    let to = if to.is_null() {
        None
    } else {
        match unsafe { to_addr(to, tlen) } {
            Ok(a) => Some(a),
            Err(e) => return fail_with(e),
        }
    };
    result_len(io_on(fd, |s| write_sock(s, b, flags, to)))
}

#[unsafe(no_mangle)]
pub extern "C" fn shutdown(fd: c_int, how: c_int) -> c_int {
    err_of(with(fd, |s| match &s.inner {
        Inner::Tcp(t) => t
            .shutdown(match how {
                0 => Shutdown::Read,
                1 => Shutdown::Write,
                _ => Shutdown::Both,
            })
            .map(|_| 0i32)
            .map_err(|e| errno::of_error(&e)),
        _ => Err(ENOTCONN),
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getsockname(fd: c_int, out: *mut c_void, len: *mut u32) -> c_int {
    err_of(with(fd, |s| {
        let a = match &s.inner {
            Inner::Tcp(t) => t.local_addr(),
            Inner::Listen(l) => l.local_addr(),
            Inner::Udp(u) => u.local_addr(),
            Inner::Fresh => return s.bound.ok_or(errno::EINVAL).map(|a| unsafe { put_addr(a, out, len) }).map(|_| 0i32),
        }
        .map_err(|e| errno::of_error(&e))?;
        unsafe { put_addr(a, out, len) };
        Ok(0i32)
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getpeername(fd: c_int, out: *mut c_void, len: *mut u32) -> c_int {
    err_of(with(fd, |s| {
        let a = match &s.inner {
            Inner::Tcp(t) => t.peer_addr(),
            Inner::Udp(u) => u.peer_addr(),
            _ => return Err(ENOTCONN),
        }
        .map_err(|e| errno::of_error(&e))?;
        unsafe { put_addr(a, out, len) };
        Ok(0i32)
    }))
}

#[repr(C)]
pub struct Timeval {
    sec: i64,
    usec: i64,
}

fn timeout_of(tv: &Timeval) -> Option<Duration> {
    if tv.sec == 0 && tv.usec == 0 { None } else { Some(Duration::new(tv.sec.max(0) as u64, (tv.usec.clamp(0, 999_999) * 1000) as u32)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setsockopt(fd: c_int, level: c_int, name: c_int, val: *const c_void, len: u32) -> c_int {
    let int = if len as usize >= 4 && !val.is_null() { unsafe { *(val as *const c_int) } } else { 0 };
    err_of(with(fd, |s| {
        match (level, name) {
            (1, 20) | (1, 21) if len as usize >= size_of::<Timeval>() => {
                let t = timeout_of(unsafe { &*(val as *const Timeval) });
                if name == 20 {
                    s.rcv = t;
                } else {
                    s.snd = t;
                }
                match &s.inner {
                    Inner::Tcp(x) => {
                        x.set_read_timeout(s.rcv).ok();
                        x.set_write_timeout(s.snd).ok();
                    }
                    Inner::Udp(x) => {
                        x.set_read_timeout(s.rcv).ok();
                        x.set_write_timeout(s.snd).ok();
                    }
                    _ => {}
                }
            }
            (6, 1) => {
                s.nodelay = int != 0;
                if let Inner::Tcp(t) = &s.inner {
                    t.set_nodelay(s.nodelay).ok();
                }
            }
            // (accepted and ignored: reuse of addresses, buffer sizes, keep-alive, broadcast, linger)
            (1, 2 | 6 | 7 | 8 | 9 | 13 | 15) => {}
            _ => return Err(errno::ENOSYS),
        }
        Ok(0i32)
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getsockopt(fd: c_int, level: c_int, name: c_int, val: *mut c_void, len: *mut u32) -> c_int {
    err_of(with(fd, |s| {
        let v: c_int = match (level, name) {
            (1, 3) => s.kind,
            (1, 4) => 0,
            (6, 1) => s.nodelay as c_int,
            (1, 2 | 6 | 7 | 8 | 9) => 0,
            _ => return Err(errno::ENOSYS),
        };
        if !val.is_null() && !len.is_null() && unsafe { *len } as usize >= 4 {
            unsafe {
                *(val as *mut c_int) = v;
                *len = 4;
            }
        }
        Ok(0i32)
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn fcntl(fd: c_int, cmd: c_int, arg: c_int) -> c_int {
    const O_NONBLOCK: c_int = 0x4000;
    match cmd {
        0 => fd::dup(fd), // F_DUPFD
        1 | 2 => 0,       // F_GETFD, F_SETFD
        3 => err_of(with(fd, |s| Ok(if s.nonblock { O_NONBLOCK } else { 0 })).or(Ok(0))),
        4 => {
            let _ = with(fd, |s| {
                s.nonblock = arg & O_NONBLOCK != 0;
                Ok(0i32)
            });
            0
        }
        _ => fail_with(errno::EINVAL),
    }
}

// ---- poll and select ------------------------------------------------------------------------------------------------------------

const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const POLLERR: i16 = 8;
const POLLHUP: i16 = 0x10;
const POLLNVAL: i16 = 0x20;

#[repr(C)]
pub struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

/// What `fd` can do now, among POLLIN and POLLOUT.
fn ready(fd: c_int, want: i16) -> i16 {
    if (0..3).contains(&fd) {
        return want & (POLLIN | POLLOUT); // (the standard streams: a read may wait, which is what poll was asked to find out; reported ready)
    }
    let Some(slot) = fd::get(fd) else { return POLLNVAL };
    let mut g = slot.lock().unwrap();
    match &mut *g {
        Obj::Sock(s) => {
            let mut r = 0;
            if want & POLLOUT != 0 {
                r |= POLLOUT;
            }
            if want & POLLIN != 0 {
                match &s.inner {
                    Inner::Listen(l) => {
                        if s.pending.is_none() {
                            l.set_nonblocking(true).ok();
                            if let Ok(p) = l.accept() {
                                s.pending = Some(p);
                            }
                        }
                        if s.pending.is_some() {
                            r |= POLLIN;
                        }
                    }
                    Inner::Tcp(t) => {
                        t.set_nonblocking(true).ok();
                        let mut b = [0u8; 1];
                        match t.peek(&mut b) {
                            Ok(0) => r |= POLLIN | POLLHUP,
                            Ok(_) => r |= POLLIN,
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                            Err(_) => r |= POLLERR | POLLIN,
                        }
                        t.set_nonblocking(s.nonblock).ok();
                    }
                    Inner::Udp(u) => {
                        u.set_nonblocking(true).ok();
                        let mut b = [0u8; 1];
                        match u.peek_from(&mut b) {
                            Ok(_) => r |= POLLIN,
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                            Err(_) => r |= POLLERR | POLLIN,
                        }
                        u.set_nonblocking(s.nonblock).ok();
                    }
                    Inner::Fresh => {}
                }
            }
            r
        }
        _ => want & (POLLIN | POLLOUT),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poll(fds: *mut PollFd, n: u64, timeout_ms: c_int) -> c_int {
    let list = unsafe { std::slice::from_raw_parts_mut(fds, n as usize) };
    let deadline = (timeout_ms >= 0).then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));
    loop {
        let mut count = 0;
        for p in list.iter_mut() {
            p.revents = if p.fd < 0 { 0 } else { ready(p.fd, p.events) & (p.events | POLLERR | POLLHUP | POLLNVAL) };
            count += (p.revents != 0) as c_int;
        }
        if count > 0 || deadline.is_some_and(|d| Instant::now() >= d) {
            return count;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[repr(C)]
pub struct FdSet {
    bits: [u64; 4], // FD_SETSIZE 256
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn select(n: c_int, r: *mut FdSet, w: *mut FdSet, x: *mut FdSet, tv: *const Timeval) -> c_int {
    let deadline = if tv.is_null() { None } else { Some(Instant::now() + Duration::new(unsafe { (*tv).sec.max(0) } as u64, (unsafe { (*tv).usec.clamp(0, 999_999) } * 1000) as u32)) };
    let isset = |s: *mut FdSet, i: c_int| !s.is_null() && unsafe { (*s).bits[i as usize / 64] >> (i % 64) & 1 != 0 };
    let n = n.clamp(0, 256);
    let (mut rin, mut win) = ([0u64; 4], [0u64; 4]);
    for i in 0..n {
        if isset(r, i) {
            rin[i as usize / 64] |= 1 << (i % 64);
        }
        if isset(w, i) {
            win[i as usize / 64] |= 1 << (i % 64);
        }
    }
    loop {
        let (mut rout, mut wout, mut count) = ([0u64; 4], [0u64; 4], 0);
        for i in 0..n {
            let (br, bw) = (rin[i as usize / 64] >> (i % 64) & 1 != 0, win[i as usize / 64] >> (i % 64) & 1 != 0);
            if !br && !bw {
                continue;
            }
            let got = ready(i, (br as i16) * POLLIN | (bw as i16) * POLLOUT);
            if br && got & (POLLIN | POLLHUP | POLLERR) != 0 {
                rout[i as usize / 64] |= 1 << (i % 64);
                count += 1;
            }
            if bw && got & POLLOUT != 0 {
                wout[i as usize / 64] |= 1 << (i % 64);
                count += 1;
            }
        }
        if count > 0 || deadline.is_some_and(|d| Instant::now() >= d) {
            unsafe {
                if !r.is_null() {
                    (*r).bits = rout;
                }
                if !w.is_null() {
                    (*w).bits = wout;
                }
                if !x.is_null() {
                    (*x).bits = [0; 4];
                }
            }
            return count;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

// ---- names ------------------------------------------------------------------------------------------------------------------------

#[repr(C)]
pub struct AddrInfo {
    flags: c_int,
    family: c_int,
    socktype: c_int,
    protocol: c_int,
    addrlen: u32,
    addr: *mut SockAddrIn,
    canonname: *mut c_char,
    next: *mut AddrInfo,
}

struct AiBox {
    ai: AddrInfo,
    sa: SockAddrIn,
}

fn service_port(s: &str) -> Option<u16> {
    s.parse().ok().or(match s {
        "http" => Some(80),
        "https" => Some(443),
        "ftp" => Some(21),
        "ssh" => Some(22),
        "telnet" => Some(23),
        "smtp" => Some(25),
        "domain" => Some(53),
        "ntp" => Some(123),
        "echo" => Some(7),
        _ => None,
    })
}

const EAI_NONAME: c_int = -2;
const EAI_FAMILY: c_int = -6;
const EAI_SERVICE: c_int = -8;
const EAI_MEMORY: c_int = -10;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getaddrinfo(host: *const c_char, serv: *const c_char, hints: *const AddrInfo, out: *mut *mut AddrInfo) -> c_int {
    let (flags, family, socktype) = if hints.is_null() { (0, 0, 0) } else { unsafe { ((*hints).flags, (*hints).family, (*hints).socktype) } };
    if family != 0 && family != AF_INET {
        return EAI_FAMILY;
    }
    let port = match unsafe { super::path(serv) } {
        Some(s) => match service_port(s) {
            Some(p) => p,
            None => return EAI_SERVICE,
        },
        None => 0,
    };
    let addrs: Vec<Ipv4Addr> = match unsafe { super::path(host) } {
        None => vec![if flags & 1 != 0 { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST }],
        Some(h) => match h.parse::<Ipv4Addr>() {
            Ok(a) => vec![a],
            Err(_) if flags & 4 != 0 => return EAI_NONAME,
            Err(_) => match (h, port).to_socket_addrs() {
                Ok(it) => it.filter_map(|a| if let SocketAddr::V4(v) = a { Some(*v.ip()) } else { None }).collect(),
                Err(_) => return EAI_NONAME,
            },
        },
    };
    if addrs.is_empty() {
        return EAI_NONAME;
    }
    let kinds: Vec<(c_int, c_int)> = match socktype {
        SOCK_STREAM => vec![(SOCK_STREAM, 6)],
        SOCK_DGRAM => vec![(SOCK_DGRAM, 17)],
        _ => vec![(SOCK_STREAM, 6), (SOCK_DGRAM, 17)],
    };
    let mut head: *mut AddrInfo = std::ptr::null_mut();
    let mut tail: *mut AddrInfo = std::ptr::null_mut();
    for a in addrs {
        for &(st, proto) in &kinds {
            let b = Box::into_raw(Box::new(AiBox {
                ai: AddrInfo { flags, family: AF_INET, socktype: st, protocol: proto, addrlen: size_of::<SockAddrIn>() as u32, addr: std::ptr::null_mut(), canonname: std::ptr::null_mut(), next: std::ptr::null_mut() },
                sa: SockAddrIn { family: AF_INET as u16, port: port.to_be(), addr: a.octets(), zero: [0; 8] },
            }));
            unsafe {
                (*b).ai.addr = &raw mut (*b).sa;
                let node = &raw mut (*b).ai;
                if tail.is_null() {
                    head = node;
                } else {
                    (*tail).next = node;
                }
                tail = node;
            }
        }
    }
    if head.is_null() {
        return EAI_MEMORY;
    }
    unsafe { *out = head };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn freeaddrinfo(mut p: *mut AddrInfo) {
    while !p.is_null() {
        // (each node is the first field of its `AiBox`)
        let next = unsafe { (*p).next };
        drop(unsafe { Box::from_raw(p as *mut AiBox) });
        p = next;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gai_strerror(code: c_int) -> *const c_char {
    match code {
        0 => c"Success",
        EAI_NONAME => c"Name or service not known",
        EAI_FAMILY => c"Address family not supported",
        EAI_SERVICE => c"Service not supported",
        EAI_MEMORY => c"Out of memory",
        _ => c"Unknown error",
    }
    .as_ptr()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getnameinfo(sa: *const c_void, len: u32, host: *mut c_char, hlen: u32, serv: *mut c_char, slen: u32, _flags: c_int) -> c_int {
    let a = match unsafe { to_addr(sa, len) } {
        Ok(a) => a,
        Err(_) => return EAI_FAMILY,
    };
    let put = |dst: *mut c_char, n: u32, s: String| -> bool {
        if dst.is_null() || n == 0 {
            return true;
        }
        if s.len() + 1 > n as usize {
            return false;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr(), dst as *mut u8, s.len());
            *dst.add(s.len()) = 0;
        }
        true
    };
    if put(host, hlen, a.ip().to_string()) && put(serv, slen, a.port().to_string()) { 0 } else { -12 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_pton(af: c_int, s: *const c_char, dst: *mut c_void) -> c_int {
    if af != AF_INET {
        return fail_with::<c_int>(EAFNOSUPPORT).min(-1);
    }
    match unsafe { super::path(s) }.and_then(|s| s.parse::<Ipv4Addr>().ok()) {
        Some(a) => {
            unsafe { std::ptr::copy_nonoverlapping(a.octets().as_ptr(), dst as *mut u8, 4) };
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_ntop(af: c_int, src: *const c_void, dst: *mut c_char, size: u32) -> *const c_char {
    if af != AF_INET {
        errno::set_errno(EAFNOSUPPORT);
        return std::ptr::null();
    }
    let o = unsafe { *(src as *const [u8; 4]) };
    let s = Ipv4Addr::from(o).to_string();
    if s.len() + 1 > size as usize {
        errno::set_errno(errno::ENOSPC);
        return std::ptr::null();
    }
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr(), dst as *mut u8, s.len());
        *dst.add(s.len()) = 0;
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_aton(s: *const c_char, out: *mut [u8; 4]) -> c_int {
    match unsafe { super::path(s) }.and_then(|s| s.parse::<Ipv4Addr>().ok()) {
        Some(a) => {
            if !out.is_null() {
                unsafe { *out = a.octets() };
            }
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_addr(s: *const c_char) -> u32 {
    let mut o = [0u8; 4];
    if unsafe { inet_aton(s, &mut o) } == 1 { u32::from_ne_bytes(o) } else { u32::MAX }
}

#[unsafe(no_mangle)]
pub extern "C" fn inet_ntoa(a: u32) -> *const c_char {
    use std::sync::Mutex;
    static BUF: Mutex<[u8; 16]> = Mutex::new([0; 16]);
    let s = Ipv4Addr::from(a.to_ne_bytes()).to_string();
    let mut b = BUF.lock().unwrap();
    b[..s.len()].copy_from_slice(s.as_bytes());
    b[s.len()] = 0;
    b.as_ptr() as *const c_char
}
