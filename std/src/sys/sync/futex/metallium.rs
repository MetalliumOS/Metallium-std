//! MetalliumOS: `WAIT_WORD` and `WAKE_WORD` (the kernel checks the word and puts the thread to sleep as one step, so a
//! wake-up between "the word changed" and "sleep" is not lost). Timeouts are in ticks (100 a second), rounded up.
use crate::sync::atomic::Atomic;
use crate::sys::pal::abi;
use crate::time::Duration;

/// An atomic for use as a futex that is at least 32-bits but may be larger
pub type Futex = Atomic<Primitive>;
/// Must be the underlying type of Futex
pub type Primitive = u32;

/// An atomic for use as a futex that is at least 8-bits but may be larger.
pub type SmallFutex = Atomic<SmallPrimitive>;
/// Must be the underlying type of SmallFutex
pub type SmallPrimitive = u32;

/// Waits while `*futex == expected`, at most `timeout`; false only if the time ran out.
pub fn futex_wait(futex: &Atomic<u32>, expected: u32, timeout: Option<Duration>) -> bool {
    let ticks = match timeout {
        None => 0,
        Some(d) if d.is_zero() => return abi::wait_word(futex, expected, 1) != abi::E_TIMEDOUT,
        Some(d) => {
            let t = d.as_nanos().div_ceil(1_000_000_000 / abi::TICKS_PER_SEC as u128);
            // (longer than a u64 of ticks: no limit)
            u64::try_from(t).unwrap_or(0).max(1)
        }
    };
    abi::wait_word(futex, expected, ticks) != abi::E_TIMEDOUT
}

#[inline]
pub fn futex_wake(futex: &Atomic<u32>) -> bool {
    abi::wake_word(futex, 1) > 0
}

#[inline]
pub fn futex_wake_all(futex: &Atomic<u32>) {
    abi::wake_word(futex, u32::MAX as u64);
}
