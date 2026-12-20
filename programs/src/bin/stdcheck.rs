//! The std port's end-to-end check, run by the kernel's QEMU suite. Started as `stdcheck one two` with `K=V` in its
//! environment, `first\nsecond\n` on standard input and an allowance of 8 threads. Exit code 0: everything held; otherwise
//! section * 100 + the number of the check that did not (and a line on standard error says which). With file access it
//! also works in `/data/stdcheck` (and removes it again); without, it checks that files are refused.
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier, Condvar, Mutex, OnceLock, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

macro_rules! check {
    ($sect:expr, $n:expr, $cond:expr) => {
        if !$cond {
            eprintln!("stdcheck: check {} of section {} failed: {}", $n, $sect, stringify!($cond));
            return Err($sect * 100 + $n);
        }
    };
}

type R = Result<(), i32>;

fn heap() -> R {
    let v: Vec<u64> = (0..200_000u64).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
    check!(1, 1, v.iter().enumerate().all(|(i, &x)| x == (i as u64).wrapping_mul(0x9E37_79B9)));
    let mut m = BTreeMap::new();
    for i in 0..5000 {
        m.insert(format!("key{i:05}"), vec![i as u8; i % 64]);
    }
    check!(1, 2, m.len() == 5000 && m["key04999"].len() == 4999 % 64);
    let mut h: HashMap<String, usize> = HashMap::new();
    for w in "a b c a b a".split(' ') {
        *h.entry(w.into()).or_default() += 1;
    }
    check!(1, 3, h["a"] == 3 && h["b"] == 2 && h["c"] == 1);
    let s: HashSet<u32> = (0..1000).collect();
    check!(1, 4, s.len() == 1000 && s.contains(&999));
    let mut q: VecDeque<u32> = VecDeque::new();
    q.extend(0..10);
    q.rotate_left(3);
    check!(1, 5, q.front() == Some(&3));
    let b: Box<dyn Fn(u32) -> u32> = Box::new(|x| x * 3);
    check!(1, 6, b(7) == 21);
    // big allocations and freeing them again (the heap grows; a freed block is used again)
    let big = vec![0xA5u8; 4 << 20];
    check!(1, 7, big.iter().all(|&x| x == 0xA5));
    drop(big);
    let again = vec![1u8; 2 << 20];
    check!(1, 8, again.len() == 2 << 20);
    check!(1, 9, format!("{:>8.3}|{:#x}|{:?}", 3.14159f64, 255, Some("x")) == "   3.142|0xff|Some(\"x\")");
    println!("stdcheck: heap, collections and formatting ok");
    Ok(())
}

fn startup() -> R {
    let args: Vec<String> = std::env::args().collect();
    check!(2, 1, args == ["stdcheck", "one", "two"]);
    check!(2, 2, std::env::var("K").as_deref() == Ok("V"));
    check!(2, 3, std::env::var("NOT_THERE").is_err());
    // SAFETY: no other thread is running yet.
    unsafe { std::env::set_var("NEW", "value") };
    check!(2, 4, std::env::var("NEW").as_deref() == Ok("value"));
    unsafe { std::env::remove_var("K") };
    check!(2, 5, std::env::var("K").is_err() && std::env::vars().any(|(k, _)| k == "NEW"));
    println!("stdcheck: arguments and environment ok");
    Ok(())
}

fn streams() -> R {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    check!(3, 1, lines.next().and_then(|l| l.ok()).as_deref() == Some("first"));
    check!(3, 2, lines.next().and_then(|l| l.ok()).as_deref() == Some("second"));
    // (the lock that `lines` holds must go before standard input is read through another handle)
    drop(lines);
    let mut rest = Vec::new();
    check!(3, 3, std::io::stdin().read_to_end(&mut rest).is_ok() && rest.is_empty());
    let mut out = std::io::stdout().lock();
    check!(3, 4, writeln!(out, "stdcheck: a long line through standard output, longer than one call carries: {}", "x".repeat(60)).is_ok());
    eprintln!("stdcheck: to standard error");
    println!("stdcheck: streams ok");
    Ok(())
}

fn time() -> R {
    let t0 = Instant::now();
    thread::sleep(Duration::from_millis(30));
    let d = t0.elapsed();
    check!(4, 1, d >= Duration::from_millis(30) && d < Duration::from_secs(5));
    let t1 = Instant::now();
    check!(4, 2, t1 > t0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // (QEMU's PL031 gives the real date; a machine without a real-time clock counts from boot)
    check!(4, 3, now > 0);
    let x = 2.0f64;
    check!(4, 4, (x.sqrt() - std::f64::consts::SQRT_2).abs() < 1e-12 && (x.powi(10) - 1024.0).abs() < 1e-9);
    println!("stdcheck: clocks and floating point ok ({d:?} for a 30 ms sleep)");
    Ok(())
}

struct Dropped(Arc<AtomicUsize>);
impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

thread_local! {
    static COUNT: Cell<u32> = const { Cell::new(0) };
    static ON_EXIT: std::cell::RefCell<Option<Dropped>> = const { std::cell::RefCell::new(None) };
}

fn threads() -> R {
    check!(5, 1, thread::available_parallelism().map(|n| n.get() >= 1).unwrap_or(false));
    // results through join
    let hs: Vec<_> = (0..4u64).map(|k| thread::spawn(move || (0..100_000u64).map(|i| i * k).sum::<u64>())).collect();
    let sums: Vec<u64> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    check!(5, 2, sums == (0..4u64).map(|k| k * (99_999 * 100_000 / 2)).collect::<Vec<_>>());
    // a contended Mutex
    let n = Arc::new(Mutex::new(0u64));
    let hs: Vec<_> = (0..4).map(|_| { let n = n.clone(); thread::spawn(move || for _ in 0..20_000 { *n.lock().unwrap() += 1 }) }).collect();
    hs.into_iter().for_each(|h| h.join().unwrap());
    check!(5, 3, *n.lock().unwrap() == 80_000);
    // a Condvar hand-off
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let p2 = pair.clone();
    let h = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        *p2.0.lock().unwrap() = true;
        p2.1.notify_one();
    });
    let mut ready = pair.0.lock().unwrap();
    while !*ready {
        ready = pair.1.wait(ready).unwrap();
    }
    drop(ready);
    h.join().unwrap();
    // a Condvar wait that times out
    let (m, c) = (Mutex::new(()), Condvar::new());
    let t0 = Instant::now();
    let (_g, to) = c.wait_timeout(m.lock().unwrap(), Duration::from_millis(30)).unwrap();
    check!(5, 4, to.timed_out() && t0.elapsed() >= Duration::from_millis(30));
    // channels
    let (tx, rx) = mpsc::channel();
    let hs: Vec<_> = (0..3).map(|k| { let tx = tx.clone(); thread::spawn(move || for i in 0..100 { tx.send(k * 1000 + i).unwrap() }) }).collect();
    drop(tx);
    let got: Vec<u32> = rx.iter().collect();
    hs.into_iter().for_each(|h| h.join().unwrap());
    check!(5, 5, got.len() == 300);
    // RwLock, Barrier, scoped threads, OnceLock
    let rw = RwLock::new(vec![1, 2, 3]);
    let barrier = Barrier::new(3);
    let once = OnceLock::new();
    thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                barrier.wait();
                let _ = rw.read().unwrap().len();
                once.get_or_init(|| 42);
            });
        }
        s.spawn(|| rw.write().unwrap().push(4));
    });
    check!(5, 6, rw.read().unwrap().len() == 4 && once.get() == Some(&42));
    // thread-locals: separate per thread, and their destructors run when the thread ends
    COUNT.with(|c| c.set(5));
    let dropped = Arc::new(AtomicUsize::new(0));
    let hs: Vec<_> = (0..3).map(|_| {
        let d = dropped.clone();
        thread::spawn(move || {
            COUNT.with(|c| c.set(c.get() + 1));
            ON_EXIT.with(|e| *e.borrow_mut() = Some(Dropped(d)));
            COUNT.with(|c| c.get())
        })
    }).collect();
    let counts: Vec<u32> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    check!(5, 7, counts == [1, 1, 1] && COUNT.with(|c| c.get()) == 5);
    check!(5, 8, dropped.load(Ordering::SeqCst) == 3);
    // names
    let h = thread::Builder::new().name("worker".into()).spawn(|| thread::current().name().map(String::from)).unwrap();
    check!(5, 9, h.join().unwrap().as_deref() == Some("worker"));
    // more threads than the allowance at once: the extra one is refused with an error, not a crash
    let stop = Arc::new(AtomicUsize::new(0));
    let mut held = Vec::new();
    let mut refused = false;
    for _ in 0..12 {
        let stop = stop.clone();
        match thread::Builder::new().spawn(move || while stop.load(Ordering::Acquire) == 0 { thread::sleep(Duration::from_millis(5)) }) {
            Ok(h) => held.push(h),
            Err(_) => {
                refused = true;
                break;
            }
        }
    }
    stop.store(1, Ordering::Release);
    let n_held = held.len();
    held.into_iter().for_each(|h| h.join().unwrap());
    check!(5, 10, refused && n_held == 8);
    println!("stdcheck: threads, locks, channels and thread-locals ok");
    Ok(())
}

fn files() -> R {
    use std::fs::{self, File, OpenOptions};
    use std::io::{BufReader, BufWriter, ErrorKind, Seek, SeekFrom};
    use std::path::Path;
    fn kind<T>(r: std::io::Result<T>) -> Option<ErrorKind> {
        r.err().map(|e| e.kind())
    }
    check!(6, 1, Path::new("/data/x").is_absolute() && !Path::new("data/x").is_absolute());
    // the image: read-only
    let me = fs::metadata("/system/bin/stdcheck");
    check!(6, 2, me.as_ref().is_ok_and(|m| m.is_file() && m.len() > 10_000 && m.permissions().readonly()));
    let bin: Vec<_> = fs::read_dir("/system/bin").map_or(Vec::new(), |d| d.filter_map(|e| e.ok()).collect());
    check!(6, 3, bin.iter().any(|e| e.file_name() == "stdcheck" && e.file_type().is_ok_and(|t| t.is_file())));
    check!(6, 4, fs::read("/system/bin/stdcheck").is_ok_and(|v| v.len() as u64 == me.as_ref().unwrap().len() && v[..4] == *b"\x7fELF"));
    check!(6, 5, kind(File::create("/system/bin/nope")) == Some(ErrorKind::ReadOnlyFilesystem));
    check!(6, 6, kind(File::open("/data/stdcheck-missing")) == Some(ErrorKind::NotFound));
    // a directory of our own, written, read back, sought in
    let _ = fs::remove_dir_all("/data/stdcheck");
    check!(6, 7, fs::create_dir_all("/data/stdcheck/a/b").is_ok() && fs::metadata("/data/stdcheck/a/b").is_ok_and(|m| m.is_dir()));
    let data: Vec<u8> = (0..50_000u32).map(|i| (i * 7 % 251) as u8).collect();
    check!(6, 8, fs::write("/data/stdcheck/big", &data).is_ok());
    check!(6, 9, fs::read("/data/stdcheck/big").is_ok_and(|v| v == data));
    let mut f = File::open("/data/stdcheck/big").unwrap();
    let mut buf = [0u8; 10];
    check!(6, 10, f.seek(SeekFrom::Start(30_000)).is_ok() && f.read_exact(&mut buf).is_ok() && buf[..] == data[30_000..30_010]);
    check!(6, 11, f.seek(SeekFrom::End(-10)).ok() == Some(49_990) && f.read_exact(&mut buf).is_ok() && buf[..] == data[49_990..]);
    check!(6, 12, f.stream_position().ok() == Some(50_000) && f.read(&mut buf).ok() == Some(0));
    drop(f);
    // append, create_new
    let mut a = OpenOptions::new().append(true).open("/data/stdcheck/big").unwrap();
    check!(6, 13, a.write_all(b"xyz").is_ok());
    drop(a);
    check!(6, 14, fs::read("/data/stdcheck/big").is_ok_and(|v| v.len() == 50_003 && v.ends_with(b"xyz") && v[..50_000] == data[..]));
    check!(6, 15, kind(OpenOptions::new().write(true).create_new(true).open("/data/stdcheck/big")) == Some(ErrorKind::AlreadyExists));
    // sync_all commits while the file stays open
    let mut w = File::create("/data/stdcheck/log").unwrap();
    w.write_all(&[1u8; 100]).unwrap();
    check!(6, 16, w.sync_all().is_ok() && fs::metadata("/data/stdcheck/log").is_ok_and(|m| m.len() == 100));
    w.write_all(&[2u8; 50]).unwrap();
    check!(6, 17, w.metadata().is_ok_and(|m| m.len() == 150));
    drop(w);
    check!(6, 18, fs::read("/data/stdcheck/log").is_ok_and(|v| v.len() == 150 && v[99] == 1 && v[100] == 2));
    // buffered lines, set_len(0)
    {
        let mut bw = BufWriter::new(File::create("/data/stdcheck/lines").unwrap());
        for i in 0..300 {
            writeln!(bw, "line {i}").unwrap();
        }
    }
    let lines: Vec<String> = BufReader::new(File::open("/data/stdcheck/lines").unwrap()).lines().map(|l| l.unwrap()).collect();
    check!(6, 19, lines.len() == 300 && lines[299] == "line 299");
    let t = OpenOptions::new().write(true).open("/data/stdcheck/lines").unwrap();
    check!(6, 20, t.set_len(0).is_ok());
    drop(t);
    check!(6, 21, fs::metadata("/data/stdcheck/lines").is_ok_and(|m| m.len() == 0));
    // rename, copy, the working directory, relative paths
    check!(6, 22, fs::rename("/data/stdcheck/log", "/data/stdcheck/a/log2").is_ok() && !fs::exists("/data/stdcheck/log").unwrap());
    check!(6, 23, std::env::set_current_dir("/data/stdcheck/a").is_ok() && std::env::current_dir().is_ok_and(|d| d == Path::new("/data/stdcheck/a")));
    check!(6, 24, fs::read("log2").is_ok_and(|v| v.len() == 150) && fs::metadata("b/../b/./").is_ok_and(|m| m.is_dir()));
    check!(6, 25, fs::copy("../big", "big-copy").ok() == Some(50_003) && fs::read("/data/stdcheck/a/big-copy").is_ok_and(|v| v.len() == 50_003));
    check!(6, 26, fs::canonicalize("b/..").is_ok_and(|p| p == Path::new("/data/stdcheck/a")));
    check!(6, 27, kind(std::env::set_current_dir("log2")) == Some(ErrorKind::NotADirectory));
    let mut names: Vec<(String, bool)> = fs::read_dir(".").unwrap().map(|e| e.unwrap()).map(|e| (e.file_name().into_string().unwrap(), e.file_type().unwrap().is_dir())).collect();
    names.sort();
    check!(6, 28, names == [("b".into(), true), ("big-copy".into(), false), ("log2".into(), false)]);
    check!(6, 29, fs::read_dir(".").unwrap().all(|e| e.unwrap().path().starts_with(".")));
    // removal
    check!(6, 30, kind(fs::remove_file("b")) == Some(ErrorKind::IsADirectory) && kind(fs::remove_dir("log2")) == Some(ErrorKind::NotADirectory));
    check!(6, 31, kind(fs::remove_dir("/data/stdcheck/a")) == Some(ErrorKind::DirectoryNotEmpty));
    check!(6, 32, std::env::set_current_dir("/").is_ok() && fs::remove_dir_all("/data/stdcheck").is_ok() && !fs::exists("/data/stdcheck").unwrap());
    println!("stdcheck: files ok");
    Ok(())
}

fn processes() -> R {
    use std::io::ErrorKind;
    use std::process::{Command, Stdio};
    let child = || Command::new("stdchild");
    let out = child().args(["echo", "hello", "world"]).output();
    check!(7, 1, out.as_ref().is_ok_and(|o| o.status.success() && o.stdout == b"hello world\n" && o.stderr.is_empty()));
    check!(7, 2, child().args(["exit", "7"]).status().is_ok_and(|s| s.code() == Some(7) && !s.success()));
    let out = child().args(["env", "GREETING"]).env("GREETING", "hi").current_dir("/system/bin").output().unwrap();
    check!(7, 3, out.stdout == b"hi /system/bin\n");
    check!(7, 4, child().args(["env", "K"]).env_clear().output().is_ok_and(|o| o.stdout.starts_with(b" ")));
    // a child that reads what we write while we read what it writes: 200 KB each way, more than a pipe holds
    let t0 = Instant::now();
    let mut c = child().arg("cat").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    check!(7, 5, c.id() > 0 && c.id() != std::process::id());
    let data: Vec<u8> = (0..200_000u32).map(|i| b'a' + (i % 26) as u8).collect();
    let (mut sin, mut sout, mut serr) = (c.stdin.take().unwrap(), c.stdout.take().unwrap(), c.stderr.take().unwrap());
    let mut back = Vec::new();
    thread::scope(|sc| {
        sc.spawn(|| {
            sin.write_all(&data).unwrap();
            drop(sin);
        });
        sout.read_to_end(&mut back).unwrap();
    });
    let mut err = String::new();
    serr.read_to_string(&mut err).unwrap();
    check!(7, 6, back == data.to_ascii_uppercase() && err == "cat: 200000 bytes\n" && c.wait().is_ok_and(|s| s.success()));
    println!("stdcheck: 200 KB each way through a child in {:?}", t0.elapsed());
    // a lot of output, both streams at once
    let out = child().args(["big", "300000"]).output().unwrap();
    check!(7, 7, out.status.success() && out.stdout.len() == 300_000 && out.stdout[299_999] == b'a' + (299_999 % 26) as u8 && out.stderr == b"big: wrote 300000\n");
    // a short input, then its end
    let mut c = child().arg("cat").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(b"short input\n").unwrap();
    let out = c.wait_with_output().unwrap();
    check!(7, 8, out.status.success() && out.stdout == b"SHORT INPUT\n");
    // one child's output into another's input
    let mut first = child().args(["echo", "through", "a", "pipe"]).stdout(Stdio::piped()).spawn().unwrap();
    let second = child().arg("cat").stdin(Stdio::from(first.stdout.take().unwrap())).stderr(Stdio::null()).output().unwrap();
    check!(7, 9, second.stdout == b"THROUGH A PIPE\n" && first.wait().is_ok_and(|s| s.success()));
    // std::io::pipe: between threads, and as a child's output
    let (mut r, mut w) = std::io::pipe().unwrap();
    let t = thread::spawn(move || w.write_all(&[7u8; 100_000]).is_ok());
    let mut got = Vec::new();
    check!(7, 10, r.read_to_end(&mut got).is_ok() && got.len() == 100_000 && t.join().unwrap());
    let (mut r, w) = std::io::pipe().unwrap();
    let mut c = child().args(["echo", "into", "io::pipe"]).stdout(w).spawn().unwrap();
    let mut got = String::new();
    check!(7, 11, r.read_to_string(&mut got).is_ok() && got == "into io::pipe\n" && c.wait().is_ok_and(|s| s.success()));
    // a child with our own streams; one that panics; one we kill; one that is not there
    check!(7, 12, child().arg("inherit").status().is_ok_and(|s| s.success()));
    let s = child().arg("panic").stderr(Stdio::null()).status().unwrap();
    check!(7, 13, !s.success() && s.code() == Some(101));
    let mut sleeper = child().arg("sleep").spawn().unwrap();
    check!(7, 14, sleeper.try_wait().is_ok_and(|s| s.is_none()) && sleeper.kill().is_ok());
    check!(7, 15, sleeper.wait().is_ok_and(|s| s.code().is_none() && !s.success()));
    check!(7, 16, Command::new("no-such-program").spawn().err().map(|e| e.kind()) == Some(ErrorKind::NotFound));
    check!(7, 17, child().arg("").spawn().err().map(|e| e.kind()) == Some(ErrorKind::InvalidInput));
    println!("stdcheck: processes and pipes ok");
    Ok(())
}

/// A drop that says it ran.
struct Flag<'a>(&'a std::sync::atomic::AtomicUsize);
impl Drop for Flag<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn recurse(n: u32, f: &std::sync::atomic::AtomicUsize) -> u32 {
    let _g = Flag(f);
    if n == 0 {
        panic!("bottom of {}", 200);
    }
    recurse(n - 1, f) + 1
}

fn unwinding() -> R {
    use std::panic::{self, catch_unwind, resume_unwind, AssertUnwindSafe};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    // (the messages of these panics are not for the log: a hook counts them instead)
    let seen = Arc::new(AtomicUsize::new(0));
    let s2 = seen.clone();
    panic::set_hook(Box::new(move |info| {
        s2.fetch_add(1, Ordering::SeqCst);
        let _ = info.location();
    }));
    // a panic is caught, with its message (a literal as &str, a formatted one as String)
    let e = catch_unwind(|| panic!("plain")).unwrap_err();
    check!(8, 1, e.downcast_ref::<&str>() == Some(&"plain"));
    let seven = std::hint::black_box(7);
    let e = catch_unwind(|| panic!("formatted {}", seven)).unwrap_err();
    check!(8, 2, e.downcast_ref::<String>().map(|s| s.as_str()) == Some("formatted 7"));
    check!(8, 3, catch_unwind(|| 5).ok() == Some(5));
    // what is on the stack is dropped on the way: through 200 frames
    let drops = AtomicUsize::new(0);
    let r = catch_unwind(AssertUnwindSafe(|| recurse(200, &drops)));
    check!(8, 4, r.is_err() && drops.load(Ordering::SeqCst) == 201);
    // another payload type, and rethrowing
    let e = catch_unwind(|| panic::panic_any(42i32)).unwrap_err();
    check!(8, 5, e.downcast_ref::<i32>() == Some(&42));
    let e2 = catch_unwind(AssertUnwindSafe(|| resume_unwind(e))).unwrap_err();
    check!(8, 6, e2.downcast_ref::<i32>() == Some(&42));
    // a thread that panics ends with its payload; this one goes on
    let d = Arc::new(AtomicUsize::new(0));
    let d2 = d.clone();
    let e = thread::spawn(move || {
        let _f = Flag(&d2);
        let v: Vec<u8> = Vec::new();
        v[3]
    })
    .join()
    .unwrap_err();
    check!(8, 7, e.downcast_ref::<String>().is_some_and(|m| m.contains("index out of bounds")));
    check!(8, 8, Arc::strong_count(&d) == 1);
    // a lock held by a panicking thread is poisoned, and gives its data back
    let m = Arc::new(Mutex::new(10));
    let m2 = m.clone();
    let _ = thread::spawn(move || {
        let mut g = m2.lock().unwrap();
        *g += 1;
        panic!("while holding the lock");
    })
    .join();
    check!(8, 9, m.is_poisoned() && *m.lock().unwrap_or_else(|p| p.into_inner()) == 11);
    // a catch inside a drop that runs during unwinding
    struct CatchesInDrop<'a>(&'a AtomicUsize);
    impl Drop for CatchesInDrop<'_> {
        fn drop(&mut self) {
            if catch_unwind(|| panic!("inner")).is_err() {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
    let inner = AtomicUsize::new(0);
    let r = catch_unwind(AssertUnwindSafe(|| {
        let _c = CatchesInDrop(&inner);
        panic!("outer");
    }));
    check!(8, 10, r.is_err() && inner.load(Ordering::SeqCst) == 1);
    // many panics in a row: nothing piles up
    let t0 = Instant::now();
    let mut caught = 0;
    for i in 0..500 {
        if catch_unwind(|| if i % 2 == 0 { panic!("n{i}") } else { panic::panic_any(i) }).is_err() {
            caught += 1;
        }
    }
    check!(8, 11, caught == 500);
    println!("stdcheck: 500 panics caught in {:?}", t0.elapsed());
    // every panic reached the hook; a panic in a scoped thread comes out of the scope
    check!(8, 12, seen.load(Ordering::SeqCst) >= 508);
    let r = catch_unwind(|| thread::scope(|sc| { sc.spawn(|| panic!("in scope")); }));
    check!(8, 13, r.is_err());
    let _ = panic::take_hook();
    println!("stdcheck: unwinding ok");
    Ok(())
}

fn no_files() -> R {
    let e = std::fs::metadata("/system/bin/stdcheck").err().map(|e| e.kind());
    check!(6, 50, e == Some(std::io::ErrorKind::PermissionDenied));
    println!("stdcheck: files refused without file access, as they should be");
    Ok(())
}

fn main() {
    let fs_section: fn() -> R = if std::env::var_os("STDCHECK_FILES").is_some() { files } else { no_files };
    let proc_section: fn() -> R = if std::env::var_os("STDCHECK_PROCESSES").is_some() { processes } else { || Ok(()) };
    let sections: [fn() -> R; 8] = [heap, startup, streams, time, threads, fs_section, proc_section, unwinding];
    for s in sections {
        if let Err(code) = s() {
            std::process::exit(code);
        }
    }
    println!("stdcheck: all sections ok");
}
