//! The std port's network check, run by the kernel's network tests (QEMU's user network, with the networking
//! repository's tools/netpeer.py on the host at 10.0.2.2). Exit code 0: everything held; otherwise the number of the check
//! that did not (and a line on standard error says which).
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            eprintln!("stdnet: check {} failed: {}", $n, stringify!($cond));
            std::process::exit($n);
        }
    };
}

const HOST: &str = "10.0.2.2";

/// Byte i of the host peer's test pattern.
fn pattern(n: usize, seed: u32) -> Vec<u8> {
    (0..n).map(|i| ((((i as u32).wrapping_mul(2654435761)).wrapping_add(seed)) >> 16) as u8).collect()
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

fn at(port: u16) -> SocketAddr {
    format!("{HOST}:{port}").parse().unwrap()
}

/// Connect, waiting for the machine's address if DHCP has not finished yet.
fn connect(port: u16) -> std::io::Result<TcpStream> {
    let t0 = Instant::now();
    loop {
        match TcpStream::connect(at(port)) {
            Err(e) if e.kind() == ErrorKind::AddrNotAvailable && t0.elapsed() < Duration::from_secs(20) => thread::sleep(Duration::from_millis(200)),
            r => return r,
        }
    }
}

fn main() {
    // names
    let v: Vec<SocketAddr> = ("localhost", 7002).to_socket_addrs().map(|i| i.collect()).unwrap_or_default();
    check!(1, v == [SocketAddr::from(([127, 0, 0, 1], 7002))]);
    check!(2, "10.0.2.2:7002".to_socket_addrs().is_ok_and(|mut i| i.next() == Some(at(7002))));
    let t0 = Instant::now();
    check!(3, "no-such-host.invalid:80".to_socket_addrs().is_err() && t0.elapsed() < Duration::from_secs(25));
    check!(4, TcpStream::connect("[::1]:80").err().map(|e| e.kind()) == Some(ErrorKind::Unsupported));
    println!("stdnet: names ok");

    // TCP echo, written by one thread and read by another through the same stream
    let s = connect(7002);
    check!(5, s.is_ok());
    let s = s.unwrap();
    check!(6, s.peer_addr().ok() == Some(at(7002)) && s.set_nodelay(true).is_ok() && s.nodelay().ok() == Some(true));
    // this end of the connection, and a peek that leaves the bytes for the read
    check!(32, s.local_addr().is_ok_and(|a| a.port() >= 49152 && !a.ip().is_unspecified()));
    (&s).write_all(b"peek me").unwrap();
    let mut pk = [0u8; 16];
    let n1 = s.peek(&mut pk).unwrap();
    let n2 = s.peek(&mut pk[..3]).unwrap();
    check!(33, n1 >= 1 && n2 == 3.min(n1) && &pk[..n2] == &b"peek me"[..n2]);
    let mut got = vec![0u8; 7];
    (&s).read_exact(&mut got).unwrap();
    check!(34, got == b"peek me");
    let data = pattern(300_000, 3);
    let mut back = Vec::new();
    thread::scope(|sc| {
        sc.spawn(|| {
            (&s).write_all(&data).unwrap();
            s.shutdown(Shutdown::Write).unwrap();
        });
        (&s).read_to_end(&mut back).unwrap();
    });
    check!(7, back == data);
    drop(s);
    println!("stdnet: 300 KB echoed over TCP");

    // a 2 MiB stream from the host; 1 MiB to the host's sink, which answers its checksum
    let mut src = Vec::new();
    check!(8, connect(7003).and_then(|mut s| s.read_to_end(&mut src)).is_ok() && src == pattern(2 << 20, 7));
    let out = pattern(1 << 20, 11);
    let mut sink = connect(7004).unwrap();
    let mut answer = [0u8; 8];
    check!(9, sink.write_all(&out).is_ok() && sink.shutdown(Shutdown::Write).is_ok() && sink.read_exact(&mut answer).is_ok());
    check!(10, u32::from_be_bytes(answer[..4].try_into().unwrap()) == crc32(&out) && u32::from_be_bytes(answer[4..].try_into().unwrap()) == 1 << 20);
    println!("stdnet: 2 MiB in and 1 MiB out, checksums agree");

    // refusal, timeouts, non-blocking reads, lines through a buffered reader
    let t0 = Instant::now();
    check!(11, TcpStream::connect(at(7999)).err().map(|e| e.kind()) == Some(ErrorKind::ConnectionRefused) && t0.elapsed() < Duration::from_secs(5));
    let mut quiet = connect(7002).unwrap();
    check!(12, quiet.set_read_timeout(Some(Duration::ZERO)).is_err() && quiet.set_read_timeout(Some(Duration::from_millis(200))).is_ok());
    let t0 = Instant::now();
    let e = quiet.read(&mut [0u8; 10]).err().map(|e| e.kind());
    let took = t0.elapsed();
    check!(13, matches!(e, Some(ErrorKind::TimedOut | ErrorKind::WouldBlock)) && took >= Duration::from_millis(150) && took < Duration::from_millis(1500));
    quiet.set_nonblocking(true).unwrap();
    check!(14, quiet.read(&mut [0u8; 10]).err().map(|e| e.kind()) == Some(ErrorKind::WouldBlock));
    quiet.set_nonblocking(false).unwrap();
    quiet.set_read_timeout(None).unwrap();
    let mut slow = connect(7005).unwrap();
    let text: String = (0..40).map(|i| format!("line {i} of the slow echo\n")).collect();
    slow.write_all(text.as_bytes()).unwrap();
    let lines: Vec<String> = BufReader::new(&slow).lines().take(40).map(|l| l.unwrap()).collect();
    check!(15, lines.len() == 40 && lines[39] == "line 39 of the slow echo");
    drop((quiet, slow));
    println!("stdnet: refusal, timeouts, non-blocking reads and buffered lines ok");

    // UDP
    let u = UdpSocket::bind("0.0.0.0:0");
    check!(16, u.is_ok());
    let u = u.unwrap();
    check!(17, u.local_addr().is_ok_and(|a| a.port() != 0) && u.set_read_timeout(Some(Duration::from_secs(3))).is_ok());
    for len in [1usize, 512, 1472] {
        let d = pattern(len, len as u32);
        let mut buf = vec![0u8; 4096];
        check!(18, u.send_to(&d, at(7001)).ok() == Some(len));
        let got = u.recv_from(&mut buf);
        check!(19, got.as_ref().is_ok_and(|&(n, from)| n == len && from == at(7001) && buf[..n] == d[..]));
    }
    check!(20, u.send_to(&[0u8; 1473], at(7001)).err().map(|e| e.kind()) == Some(ErrorKind::InvalidInput));
    check!(21, u.connect(at(7001)).is_ok() && u.peer_addr().ok() == Some(at(7001)) && u.send(b"connected").ok() == Some(9));
    let mut buf = [0u8; 64];
    check!(22, u.recv(&mut buf).ok() == Some(9) && &buf[..9] == b"connected");
    u.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    let t0 = Instant::now();
    // a datagram can be looked at before it is received
    check!(35, u.send(b"peeked").ok() == Some(6));
    let mut pb = [0u8; 16];
    let (pn, pf) = loop { match u.peek_from(&mut pb) { Ok(x) => break x, Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)), Err(_) => break (0, at(0)) } };
    check!(36, pn == 6 && &pb[..6] == b"peeked" && pf == at(7001));
    let mut rb = [0u8; 16];
    check!(37, u.recv(&mut rb).ok() == Some(6) && &rb[..6] == b"peeked");
    check!(23, u.recv(&mut buf).is_err() && t0.elapsed() >= Duration::from_millis(250));
    let taken = u.local_addr().unwrap().port();
    check!(24, UdpSocket::bind(("0.0.0.0", taken)).err().map(|e| e.kind()) == Some(ErrorKind::AddrInUse));
    drop(u);
    println!("stdnet: UDP datagrams of 1 to 1472 bytes, connected sockets and timeouts ok");

    // a listener: the host connects in through QEMU's forwarded port when asked to
    let l = TcpListener::bind("0.0.0.0:7777");
    check!(25, l.is_ok());
    let l = l.unwrap();
    check!(26, l.local_addr().is_ok_and(|a| a.port() == 7777));
    check!(27, TcpListener::bind("0.0.0.0:7777").err().map(|e| e.kind()) == Some(ErrorKind::AddrInUse));
    let any = TcpListener::bind("0.0.0.0:0");
    check!(28, any.as_ref().is_ok_and(|a| a.local_addr().is_ok_and(|s| s.port() >= 49152)));
    drop(any);
    let server = thread::spawn(move || -> Option<SocketAddr> {
        // (the host retries until one connection answers right; a connection that hangs up early is skipped)
        loop {
            let (c, peer) = l.accept().ok()?;
            let mut line = String::new();
            if BufReader::new(&c).read_line(&mut line).is_ok() && line == "ping-from-host\n" {
                (&c).write_all(line.to_uppercase().as_bytes()).ok()?;
                return Some(peer);
            }
        }
    });
    let mut verdict = String::new();
    check!(29, connect(7012).and_then(|mut t| t.read_to_string(&mut verdict)).is_ok());
    check!(30, verdict == "inbound ok\n");
    let peer = server.join().unwrap();
    check!(31, peer.is_some_and(|p| p.ip().to_string() == HOST || p.ip().is_loopback() || p.ip().to_string().starts_with("10.0.2.")));
    println!("stdnet: a listener accepted the host's connection ({})", peer.unwrap());
    println!("stdnet: all ok");
}
