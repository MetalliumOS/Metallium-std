//! Clocks and sleeping.
use std::ffi::{c_int, c_long};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[repr(C)]
pub struct timespec {
    pub tv_sec: i64,
    pub tv_nsec: c_long,
}

#[repr(C)]
pub struct timeval {
    pub tv_sec: i64,
    pub tv_usec: c_long,
}

fn start() -> Instant {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// (picolibc: CLOCK_REALTIME 1, CLOCK_MONOTONIC 4, and the CPU-time clocks 2 and 3)
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_gettime(clock: c_int, t: *mut timespec) -> c_int {
    let d = match clock {
        1 => SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default(),
        4 | 2 | 3 => {
            // (monotonic: from the first call, plus a day so that it is never near zero)
            start();
            start().elapsed() + Duration::from_secs(86_400)
        }
        _ => return super::errno::fail_with(super::errno::EINVAL),
    };
    unsafe {
        (*t).tv_sec = d.as_secs() as i64;
        (*t).tv_nsec = d.subsec_nanos() as c_long;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_getres(_clock: c_int, t: *mut timespec) -> c_int {
    if !t.is_null() {
        unsafe {
            (*t).tv_sec = 0;
            (*t).tv_nsec = 10_000_000;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gettimeofday(tv: *mut timeval, _tz: *mut std::ffi::c_void) -> c_int {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    if !tv.is_null() {
        unsafe {
            (*tv).tv_sec = d.as_secs() as i64;
            (*tv).tv_usec = d.subsec_micros() as c_long;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nanosleep(req: *const timespec, rem: *mut timespec) -> c_int {
    let r = unsafe { &*req };
    if r.tv_sec < 0 || !(0..1_000_000_000).contains(&r.tv_nsec) {
        return super::errno::fail_with(super::errno::EINVAL);
    }
    std::thread::sleep(Duration::new(r.tv_sec as u64, r.tv_nsec as u32));
    if !rem.is_null() {
        unsafe {
            (*rem).tv_sec = 0;
            (*rem).tv_nsec = 0;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn usleep(us: u32) -> c_int {
    std::thread::sleep(Duration::from_micros(us as u64));
    0
}
