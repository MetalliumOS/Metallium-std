//! "Rust std": an application written against Rust's standard library, on the system's application SDK and window toolkit. It shows that threads, locks,
//! files, clocks and collections of `std` run on the phone, next to the SDK's lifecycle, storage and glass windows. A tap on the button runs the checks
//! again (on a thread of its own, so the window keeps answering).
#![feature(metallium_ext)]
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::{AppContext, UIAbility};
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{Frame, Ink, Tone};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// What one check found: a line for the screen.
#[derive(Clone)]
struct Line {
    name: &'static str,
    summary: String,
    ok: bool,
}

fn check_threads() -> Line {
    let t0 = Instant::now();
    let total = Arc::new(Mutex::new(0u64));
    let hits = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::channel();
    let workers: Vec<_> = (0..3u64)
        .map(|k| {
            let (total, hits, tx) = (total.clone(), hits.clone(), tx.clone());
            std::thread::Builder::new()
                .name(format!("worker-{k}"))
                .spawn(move || {
                    for i in 0..10_000u64 {
                        *total.lock().unwrap() += i * (k + 1);
                        hits.fetch_add(1, Ordering::Relaxed);
                    }
                    tx.send(k).unwrap();
                })
        })
        .collect();
    drop(tx);
    let spawned = workers.iter().filter(|w| w.is_ok()).count();
    for w in workers.into_iter().flatten() {
        let _ = w.join();
    }
    let done = rx.iter().count();
    let expect: u64 = (0..3u64).map(|k| (k + 1) * (0..10_000u64).sum::<u64>()).sum();
    Line {
        name: "Threads",
        summary: format!("{done} of {spawned} threads, {} updates, {:?}", hits.load(Ordering::Relaxed), t0.elapsed()),
        ok: spawned > 0 && done == spawned && (spawned < 3 || *total.lock().unwrap() == expect),
    }
}

fn check_files() -> Line {
    let t0 = Instant::now();
    let path = "/data/stdapp-check.txt";
    let data: Vec<u8> = (0..20_000u32).map(|i| (i % 251) as u8).collect();
    let r = std::fs::write(path, &data).and_then(|_| std::fs::read(path));
    let _ = std::fs::remove_file(path);
    match r {
        Ok(back) => Line { name: "Files", summary: format!("{} bytes written and read back, {:?}", back.len(), t0.elapsed()), ok: back == data },
        Err(e) => Line { name: "Files", summary: format!("{e}"), ok: false },
    }
}

fn check_time() -> Line {
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_millis(25));
    let slept = t0.elapsed();
    Line { name: "Clock", summary: format!("a 25 ms sleep took {slept:?}"), ok: slept >= Duration::from_millis(25) && slept < Duration::from_millis(250) }
}

fn check_collections() -> Line {
    let t0 = Instant::now();
    let mut m: HashMap<String, usize> = HashMap::new();
    for i in 0..5000 {
        *m.entry(format!("key{}", i % 700)).or_default() += i;
    }
    let sum: usize = m.values().sum();
    let mut sorted: Vec<_> = m.keys().cloned().collect();
    sorted.sort();
    Line { name: "Collections", summary: format!("{} keys, sum {sum}, {:?}", m.len(), t0.elapsed()), ok: m.len() == 700 && sum == (0..5000).sum::<usize>() && sorted[0] == "key0" }
}

/// A panic is caught, its message comes out, and what was on the stack was dropped on the way.
fn check_panics() -> Line {
    struct Mark(Arc<AtomicUsize>);
    impl Drop for Mark {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let t0 = Instant::now();
    let dropped = Arc::new(AtomicUsize::new(0));
    let d = dropped.clone();
    // (the message is for this line, not for the log)
    std::panic::set_hook(Box::new(|_| {}));
    let caught = std::panic::catch_unwind(move || {
        let _m = Mark(d);
        let v: Vec<u32> = Vec::new();
        v[std::hint::black_box(5)]
    });
    let threaded = std::thread::spawn(|| -> u32 { panic!("a thread's panic") }).join();
    let _ = std::panic::take_hook();
    let message = caught.as_ref().err().and_then(|e| e.downcast_ref::<String>().cloned()).unwrap_or_default();
    Line {
        name: "Panics",
        summary: format!("caught, stack unwound ({} dropped), thread join: {}, {:?}", dropped.load(Ordering::SeqCst), if threaded.is_err() { "Err" } else { "Ok" }, t0.elapsed()),
        ok: caught.is_err() && message.contains("index out of bounds") && dropped.load(Ordering::SeqCst) == 1 && threaded.is_err(),
    }
}

/// Sound through `std::os::metallium::audio`: a short tone at 22.05 kHz mono, as bytes through `io::Write`, played to the end.
fn check_audio() -> Line {
    use std::io::Write;
    use std::os::metallium::audio::AudioStream;
    let t0 = Instant::now();
    let mut stream = match AudioStream::open(22_050, 1) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => return Line { name: "Sound", summary: "no sound service on this machine".into(), ok: true },
        Err(e) => return Line { name: "Sound", summary: format!("could not open a stream: {e}"), ok: false },
    };
    // 300 ms of 660 Hz (a triangle wave), faded in and out
    let n = 22_050 * 3 / 10;
    let mut bytes = Vec::with_capacity(n * 2);
    for i in 0..n {
        let ph = (i as u64 * 660 * 65_536 / 22_050) as u32 & 0xFFFF;
        let tri = if ph < 0x8000 { ph as i32 * 2 - 0x8000 } else { 0x17FFF - ph as i32 * 2 };
        let fade = (i.min(n - 1 - i).min(220) * 1000 / 220) as i32;
        bytes.extend_from_slice(&((tri * 4 / 10 * fade / 1000) as i16).to_le_bytes());
    }
    let wrote = stream.write_all(&bytes).and_then(|_| stream.flush());
    let denied = std::os::metallium::audio::set_master_volume(50).err().map(|e| e.kind());
    Line {
        name: "Sound",
        summary: format!("{} bytes played, {} underruns, volume refused: {}, {:?}", bytes.len(), stream.underruns(), denied == Some(std::io::ErrorKind::PermissionDenied), t0.elapsed()),
        ok: wrote.is_ok() && denied == Some(std::io::ErrorKind::PermissionDenied),
    }
}

/// A check that panics is a failed check, not a dead app.
fn guarded(name: &'static str, f: fn() -> Line) -> Line {
    std::panic::catch_unwind(f).unwrap_or_else(|_| Line { name, summary: "the check panicked".into(), ok: false })
}

fn run_checks() -> Vec<Line> {
    vec![
        guarded("Threads", check_threads),
        guarded("Files", check_files),
        guarded("Clock", check_time),
        guarded("Collections", check_collections),
        guarded("Panics", check_panics),
        guarded("Sound", check_audio),
    ]
}

#[derive(Default)]
struct Shared {
    lines: Vec<Line>,
    running: bool,
    runs: u32,
    /// Something changed that the window has not drawn yet (the checks' thread cannot reach the window: it is not `Send`).
    stale: bool,
}

struct StdView {
    shared: Arc<Mutex<Shared>>,
    button: Rect,
    pressed: bool,
    taps: u32,
    started: Instant,
}

impl StdView {
    /// Run the checks on a thread of their own; the window is drawn again when they are done.
    fn start(&mut self) {
        {
            let mut s = self.shared.lock().unwrap();
            if s.running {
                return;
            }
            s.running = true;
        }
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new().name("checks".into()).spawn(move || {
            let lines = run_checks();
            let mut s = shared.lock().unwrap();
            s.lines = lines;
            s.running = false;
            s.runs += 1;
            s.stale = true;
        });
        if spawned.is_err() {
            let mut s = self.shared.lock().unwrap();
            s.running = false;
            s.stale = true;
            s.lines = vec![Line { name: "Threads", summary: "the program may not start a thread".into(), ok: false }];
        }
    }
}

impl View for StdView {
    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let top = f.title("Rust std");
        let m = f.margin();
        let (lines, running, runs) = {
            let mut s = self.shared.lock().unwrap();
            s.stale = false;
            (s.lines.clone(), s.running, s.runs)
        };
        f.text(c.x, top, FaceId::Body, Ink::Secondary, &format!("{} threads of the machine, up {:.0?}, {} taps, {} runs", std::thread::available_parallelism().map_or(1, |n| n.get()), self.started.elapsed(), self.taps, runs));
        let mut y = top + 60;
        let rh = f.row_height();
        for l in &lines {
            let r = Rect::new(c.x, y, c.w, rh);
            f.row(r, l.name, &l.summary, if l.ok { "ok" } else { "FAILED" }, false, false);
            y += rh + m / 2;
        }
        if lines.is_empty() {
            f.text(c.x, y, FaceId::Body, Ink::Dim, if running { "Running the checks..." } else { "Tap the button to run the checks" });
            y += 80;
        }
        let bh = 150.min(f.safe().h / 6).max(90);
        self.button = Rect::new(c.x, y + m, c.w, bh);
        f.button(self.button, Tone::Accent, if running { "Running..." } else { "Run the checks" }, self.pressed);
    }

    /// Drawn again every tick while the checks run, and once more when they are done.
    fn animating(&self, _now: u64) -> bool {
        let s = self.shared.lock().unwrap();
        s.running || s.stale
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
        let inside = self.button.contains(x, y);
        match phase {
            Phase::Down => {
                self.pressed = inside;
                inside
            }
            Phase::Up => {
                let hit = self.pressed && inside;
                let was = self.pressed;
                self.pressed = false;
                if hit {
                    self.taps += 1;
                    self.start();
                }
                was
            }
            Phase::Cancel => {
                let was = self.pressed;
                self.pressed = false;
                was
            }
            _ => false,
        }
    }
}

#[derive(Default)]
struct StdApp {
    win: Option<AppWindow>,
}

impl UIAbility for StdApp {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[stdapp] started (std {} threads)", std::thread::available_parallelism().map_or(1, |n| n.get()));
        let shared = Arc::new(Mutex::new(Shared::default()));
        let mut view = StdView { shared, button: Rect::default(), pressed: false, taps: 0, started: Instant::now() };
        view.start();
        self.win = Some(app::open(ctx, "Rust std", view));
    }
}

fn main() {
    let (arg, parent) = std::os::metallium::start_arg();
    let (args_ptr, args_len) = std::os::metallium::arg_block();
    // SAFETY: the values std recorded from the kernel's start-up, and the argument block stays valid for the life of the program.
    let code = unsafe {
        metallium_programs::rt::run_hosted(
            |c: &metallium_programs::Ctx| metallium_programs::ability::run(metallium_programs::app::UiAdapter::new(StdApp::default(), c), c.arg),
            arg,
            parent,
            args_ptr as u64,
            args_len as u64,
        )
    };
    std::process::exit(code as u32 as i32);
}
