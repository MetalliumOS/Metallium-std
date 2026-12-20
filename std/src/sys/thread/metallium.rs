//! MetalliumOS: threads. `THREAD_CREATE` starts a task in the program's address space on a stack the kernel makes (at most
//! 1 MiB, with an unmapped page on each side); the program needs a thread allowance from its parent, or the call is refused.
//! A thread ends with `THREAD_EXIT`, which stores 1 in its word once the thread is wholly gone and wakes who waits on it.
use crate::io;
use crate::num::NonZero;
use crate::sync::atomic::{AtomicU32, Ordering};
use crate::sys::pal::abi;
use crate::thread::ThreadInit;
use crate::time::Duration;

pub const DEFAULT_MIN_STACK_SIZE: usize = 256 * 1024;
const MAX_STACK_SIZE: usize = 1024 * 1024;

/// Capability slots a new thread gets copies of: all of the program's (its console, standard I/O, file and network sessions).
const CAPS: u64 = 0xFFFF_FFFF;

pub struct Thread {
    /// Set to 1 by the kernel when the thread has ended (shared with it: freed by `join`, or left to the thread's end).
    done: *const AtomicU32,
}

unsafe impl Send for Thread {}
unsafe impl Sync for Thread {}

struct Start {
    init: Box<ThreadInit>,
    done: *const AtomicU32,
}

impl Thread {
    // unsafe: see thread::Builder::spawn_unchecked for safety requirements
    pub unsafe fn new(stack: usize, init: Box<ThreadInit>) -> io::Result<Thread> {
        let done = Box::into_raw(Box::new(AtomicU32::new(0))) as *const AtomicU32;
        let start = Box::into_raw(Box::new(Start { init, done }));
        let bytes = stack.clamp(16 * 1024, MAX_STACK_SIZE);
        let r = abi::svc(abi::THREAD_CREATE, thread_start as usize as u64, 0, start.expose_provenance() as u64, CAPS, bytes as u64)[0] as i64;
        if r < 0 {
            // SAFETY: the thread did not start, so nothing else holds these.
            unsafe {
                drop(Box::from_raw(start));
                drop(Box::from_raw(done as *mut AtomicU32));
            }
            return Err(io::const_error!(io::ErrorKind::Other, "the kernel refused a new thread (is the program's thread allowance used up?)"));
        }
        return Ok(Thread { done });

        #[inline(never)]
        fn run(init: Box<ThreadInit>) {
            let rust_start = init.init();
            rust_start();
        }

        extern "C" fn thread_start(arg: u64) -> ! {
            // SAFETY: `arg` is the `Start` that `new` leaked for this thread.
            let start = unsafe { Box::from_raw(crate::ptr::with_exposed_provenance_mut::<Start>(arg as usize)) };
            let done = start.done;
            // (not inlined: nothing of the thread's own is used after its thread-locals are destroyed)
            run(start.init);
            // SAFETY: the thread's Rust code has finished.
            unsafe { crate::sys::thread_local::key::destroy_tls() };
            abi::svc(abi::THREAD_EXIT, done.expose_provenance() as u64, 1, 0, 0, 0);
            loop {
                core::hint::spin_loop();
            }
        }
    }

    pub fn join(self) {
        // SAFETY: `done` lives until here (a thread that is joined does not free it).
        let done = unsafe { &*self.done };
        while done.load(Ordering::Acquire) == 0 {
            abi::wait_word(done, 0, 0);
        }
        // SAFETY: the thread is wholly gone, and no one else holds the word.
        unsafe { drop(Box::from_raw(self.done as *mut AtomicU32)) };
    }
}

// (a thread that is not joined keeps its word: four bytes, so that its end has somewhere to be told)

pub fn available_parallelism() -> io::Result<NonZero<usize>> {
    let n = abi::svc(abi::NCPUS, 0, 0, 0, 0, 0)[0] as i64;
    Ok(NonZero::new(n.max(1) as usize).unwrap())
}

pub fn yield_now() {
    abi::svc(abi::YIELD, 0, 0, 0, 0, 0);
}

pub fn sleep(dur: Duration) {
    // (`SLEEP_US` sleeps at most a second at a time)
    let mut us = dur.as_micros();
    if us == 0 && !dur.is_zero() {
        us = 1;
    }
    while us > 0 {
        let n = us.min(1_000_000);
        abi::svc(abi::SLEEP_US, n as u64, 0, 0, 0, 0);
        us -= n;
    }
}
