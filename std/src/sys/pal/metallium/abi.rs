//! The kernel's system calls that std uses (numbers and meanings: the kernel's docs/ABI.md). `svc #0` with the number in
//! x0 and up to five arguments in x1..x5; the kernel answers in x0 (a negative value is an error) and x1..x5.
#![deny(unsafe_op_in_unsafe_fn)]

use crate::sync::atomic::{Atomic, Ordering};

pub const IPC_CALL: u64 = 3;
pub const YIELD: u64 = 7;
pub const LOG: u64 = 9;
pub const EXIT: u64 = 11;
pub const HEAP_GROW: u64 = 15;
pub const NCPUS: u64 = 20;
pub const THREAD_CREATE: u64 = 30;
pub const THREAD_EXIT: u64 = 31;
pub const WAIT_WORD: u64 = 32;
pub const WAKE_WORD: u64 = 33;
pub const CLOCK: u64 = 34;
pub const GETRANDOM: u64 = 43;
pub const SLEEP_US: u64 = 44;

/// The console capability every program has, and the standard input/output endpoint a parent may give in slot 7.
pub const CONSOLE_SLOT: u64 = 15;
pub const STDIO_SLOT: u64 = 7;

/// `WAIT_WORD`: the word differed, the wait timed out.
pub const E_AGAIN: i64 = -10;
pub const E_TIMEDOUT: i64 = -9;
/// `GETRANDOM`, `CLOCK`: not available here.
pub const E_NOSYS: i64 = -7;

/// The exit code of a program that aborted (as the native runtime's panics, `EXIT_FAULTED - 2`).
pub const EXIT_ABORTED: u64 = u64::MAX - 2;

/// Ticks of `WAIT_WORD`'s timeout: 100 a second.
pub const TICKS_PER_SEC: u64 = 100;

#[inline(always)]
pub fn svc(id: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> [u64; 6] {
    let (mut r0, mut r1, mut r2, mut r3, mut r4, mut r5) = (id, a1, a2, a3, a4, a5);
    // SAFETY: `svc #0` enters the kernel, which changes only x0..x5 (all declared here) and uses no stack of ours; the
    // default options keep it a compiler barrier, so memory passed by address is written before and read after.
    unsafe {
        core::arch::asm!("svc #0", inout("x0") r0, inout("x1") r1, inout("x2") r2, inout("x3") r3, inout("x4") r4,
            inout("x5") r5, options(nostack));
    }
    [r0, r1, r2, r3, r4, r5]
}

pub fn exit(code: u64) -> ! {
    svc(EXIT, code, 0, 0, 0, 0);
    loop {
        core::hint::spin_loop();
    }
}

/// Sleep while `*word == expected`, at most `ticks` ticks (0: no limit): 0 woken, `E_AGAIN` the word differed,
/// `E_TIMEDOUT` the time ran out.
pub fn wait_word(word: &Atomic<u32>, expected: u32, ticks: u64) -> i64 {
    svc(WAIT_WORD, word.as_ptr().expose_provenance() as u64, expected as u64, ticks, 0, 0)[0] as i64
}

/// Wake at most `count` of the threads sleeping on `word`; how many were.
pub fn wake_word(word: &Atomic<u32>, count: u64) -> i64 {
    svc(WAKE_WORD, word.as_ptr().expose_provenance() as u64, count, 0, 0, 0)[0] as i64
}

/// Nanoseconds: since the machine started (`wall` false) or since 1970 (true; None where there is no real-time clock).
pub fn clock_ns(wall: bool) -> Option<u64> {
    let r = svc(CLOCK, wall as u64, 0, 0, 0, 0)[0] as i64;
    if r < 0 { None } else { Some(r as u64) }
}

/// A lock for the runtime's own use (the heap): 0 free, 1 held, 2 held with sleepers.
pub struct RawLock(Atomic<u32>);

impl RawLock {
    pub const fn new() -> RawLock {
        RawLock(crate::sync::atomic::AtomicU32::new(0))
    }

    pub fn lock(&self) -> RawLockGuard<'_> {
        if self.0.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            while self.0.swap(2, Ordering::Acquire) != 0 {
                wait_word(&self.0, 2, 0);
            }
        }
        RawLockGuard(self)
    }
}

pub struct RawLockGuard<'a>(&'a RawLock);

impl Drop for RawLockGuard<'_> {
    fn drop(&mut self) {
        if self.0.0.swap(0, Ordering::Release) == 2 {
            wake_word(&self.0.0, 1);
        }
    }
}
