//! POSIX threads over std's threads, and mutexes, condition variables, read-write locks, once, semaphores and keys over the kernel's futex (`std::os::metallium::futex_*`).
//! The C types are zero-initialisable (see include/pthread.h), so none of this needs an init call to be valid.
use super::errno::{ENOMEM, EINVAL};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::os::metallium::{futex_wait, futex_wake};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;

const EAGAIN: c_int = 11;
const EBUSY: c_int = 16;
const EDEADLK: c_int = 45;
const EPERM: c_int = 1;
const ESRCH: c_int = 3;
const ETIMEDOUT: c_int = 116;

type StartFn = extern "C" fn(*mut c_void) -> *mut c_void;

// ---- threads ------------------------------------------------------------------------------------------------------------

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static THREADS: Mutex<Option<HashMap<u64, JoinHandle<usize>>>> = Mutex::new(None);

thread_local! {
    static SELF: Cell<u64> = const { Cell::new(0) };
    static KEY_VALUES: RefCell<KeyValues> = const { RefCell::new(KeyValues(Vec::new())) };
}

pub fn self_id() -> u64 {
    SELF.with(|s| {
        if s.get() == 0 {
            s.set(NEXT_ID.fetch_add(1, Relaxed));
        }
        s.get()
    })
}

#[repr(C)]
pub struct Attr {
    stacksize: usize,
    detach: c_int,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_create(t: *mut u64, attr: *const Attr, f: StartFn, arg: *mut c_void) -> c_int {
    let id = NEXT_ID.fetch_add(1, Relaxed);
    let (stack, detach) = if attr.is_null() { (0, 0) } else { unsafe { ((*attr).stacksize, (*attr).detach) } };
    let mut b = std::thread::Builder::new();
    if stack > 0 {
        b = b.stack_size(stack);
    }
    let arg = arg as usize;
    let h = b.spawn(move || {
        SELF.with(|s| s.set(id));
        f(arg as *mut c_void) as usize
    });
    match h {
        Ok(h) => {
            if detach == 0 {
                THREADS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, h);
            }
            unsafe { *t = id };
            0
        }
        Err(_) => EAGAIN,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_join(t: u64, ret: *mut *mut c_void) -> c_int {
    let h = THREADS.lock().unwrap().as_mut().and_then(|m| m.remove(&t));
    let Some(h) = h else { return ESRCH };
    match h.join() {
        Ok(v) => {
            if !ret.is_null() {
                unsafe { *ret = v as *mut c_void };
            }
            0
        }
        Err(_) => EINVAL,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pthread_detach(t: u64) -> c_int {
    match THREADS.lock().unwrap().as_mut().and_then(|m| m.remove(&t)) {
        Some(_) => 0,
        None => ESRCH,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pthread_self() -> u64 {
    self_id()
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_equal(a: u64, b: u64) -> c_int {
    (a == b) as c_int
}
#[unsafe(no_mangle)]
pub extern "C" fn sched_yield() -> c_int {
    std::thread::yield_now();
    0
}
/// A thread cannot be ended from the middle of C frames (they have no unwind tables); a thread function ends by returning.
#[unsafe(no_mangle)]
pub extern "C" fn pthread_exit(_v: *mut c_void) -> ! {
    eprintln!("pthread_exit: not supported (return from the thread function instead)");
    std::process::abort()
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_setname_np(_t: u64, _n: *const std::ffi::c_char) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_attr_init(a: *mut Attr) -> c_int {
    unsafe { *a = Attr { stacksize: 0, detach: 0 } };
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_attr_destroy(_a: *mut Attr) -> c_int {
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_attr_setstacksize(a: *mut Attr, n: usize) -> c_int {
    unsafe { (*a).stacksize = n };
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_attr_getstacksize(a: *const Attr, n: *mut usize) -> c_int {
    unsafe { *n = (*a).stacksize };
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_attr_setdetachstate(a: *mut Attr, d: c_int) -> c_int {
    unsafe { (*a).detach = d };
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_attr_getdetachstate(a: *const Attr, d: *mut c_int) -> c_int {
    unsafe { *d = (*a).detach };
    0
}

// ---- waiting with a deadline ----------------------------------------------------------------------------------------------

/// How long until the absolute time `abs` on `clock` (1 realtime, 4 monotonic); zero when it is past.
unsafe fn until(abs: *const super::time::timespec, clock: c_int) -> Duration {
    let mut now = super::time::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { super::time::clock_gettime(clock, &mut now) };
    let (a, n) = unsafe { ((*abs).tv_sec as i128 * 1_000_000_000 + (*abs).tv_nsec as i128, now.tv_sec as i128 * 1_000_000_000 + now.tv_nsec as i128) };
    Duration::from_nanos((a - n).max(0) as u64)
}

// ---- mutexes -------------------------------------------------------------------------------------------------------------

#[repr(C)]
pub struct Mutex_ {
    state: AtomicU32, // 0 free, 1 locked, 2 locked with sleepers
    kind: c_int,      // 0 normal, 1 recursive, 2 error-checking
    owner: AtomicU64,
    count: u32,
    pad: u32,
}

#[repr(C)]
pub struct MutexAttr {
    kind: c_int,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_init(a: *mut MutexAttr) -> c_int {
    unsafe { (*a).kind = 0 };
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_mutexattr_destroy(_a: *mut MutexAttr) -> c_int {
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_settype(a: *mut MutexAttr, k: c_int) -> c_int {
    if !(0..=2).contains(&k) {
        return EINVAL;
    }
    unsafe { (*a).kind = k };
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_gettype(a: *const MutexAttr, k: *mut c_int) -> c_int {
    unsafe { *k = (*a).kind };
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_init(m: *mut Mutex_, a: *const MutexAttr) -> c_int {
    unsafe { std::ptr::write_bytes(m, 0, 1) };
    if !a.is_null() {
        unsafe { (*m).kind = (*a).kind };
    }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_mutex_destroy(_m: *mut Mutex_) -> c_int {
    0
}

fn lock(m: &mut Mutex_, wait: bool, timeout: Option<Duration>) -> c_int {
    let me = self_id();
    if m.owner.load(Relaxed) == me && m.state.load(Relaxed) != 0 {
        match m.kind {
            1 => {
                m.count += 1;
                return 0;
            }
            2 => return EDEADLK,
            _ => {}
        }
    }
    if m.state.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
        if !wait {
            return EBUSY;
        }
        let deadline = timeout.map(|t| std::time::Instant::now() + t);
        loop {
            if m.state.swap(2, Acquire) == 0 {
                break;
            }
            let left = deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()));
            if left == Some(Duration::ZERO) {
                return ETIMEDOUT;
            }
            futex_wait(&m.state, 2, left);
        }
    }
    m.owner.store(me, Relaxed);
    m.count = 1;
    0
}

fn unlock(m: &mut Mutex_) -> c_int {
    if m.kind != 0 && (m.owner.load(Relaxed) != self_id() || m.state.load(Relaxed) == 0) {
        return EPERM;
    }
    if m.kind == 1 && m.count > 1 {
        m.count -= 1;
        return 0;
    }
    m.owner.store(0, Relaxed);
    if m.state.swap(0, Release) == 2 {
        futex_wake(&m.state, 1);
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_lock(m: *mut Mutex_) -> c_int {
    lock(unsafe { &mut *m }, true, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_trylock(m: *mut Mutex_) -> c_int {
    lock(unsafe { &mut *m }, false, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_timedlock(m: *mut Mutex_, abs: *const super::time::timespec) -> c_int {
    lock(unsafe { &mut *m }, true, Some(unsafe { until(abs, 1) }))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_unlock(m: *mut Mutex_) -> c_int {
    unlock(unsafe { &mut *m })
}

// ---- condition variables -------------------------------------------------------------------------------------------------------

#[repr(C)]
pub struct Cond {
    seq: AtomicU32,
    clock: c_int, // 0: realtime (the default), else the clock set by the attribute
}

#[repr(C)]
pub struct CondAttr {
    clock: c_int,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_condattr_init(a: *mut CondAttr) -> c_int {
    unsafe { (*a).clock = 0 };
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_condattr_destroy(_a: *mut CondAttr) -> c_int {
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_condattr_setclock(a: *mut CondAttr, c: c_int) -> c_int {
    unsafe { (*a).clock = c };
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_init(c: *mut Cond, a: *const CondAttr) -> c_int {
    unsafe {
        std::ptr::write_bytes(c, 0, 1);
        if !a.is_null() {
            (*c).clock = (*a).clock;
        }
    }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_cond_destroy(_c: *mut Cond) -> c_int {
    0
}

fn cond_wait(c: &Cond, m: &mut Mutex_, timeout: Option<Duration>) -> c_int {
    let seq = c.seq.load(Acquire);
    unlock(m);
    let woken = futex_wait(&c.seq, seq, timeout);
    lock(m, true, None);
    if woken { 0 } else { ETIMEDOUT }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_wait(c: *mut Cond, m: *mut Mutex_) -> c_int {
    cond_wait(unsafe { &*c }, unsafe { &mut *m }, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_timedwait(c: *mut Cond, m: *mut Mutex_, abs: *const super::time::timespec) -> c_int {
    let clock = if unsafe { (*c).clock } == 4 { 4 } else { 1 };
    cond_wait(unsafe { &*c }, unsafe { &mut *m }, Some(unsafe { until(abs, clock) }))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_signal(c: *mut Cond) -> c_int {
    let c = unsafe { &*c };
    c.seq.fetch_add(1, Release);
    futex_wake(&c.seq, 1);
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_broadcast(c: *mut Cond) -> c_int {
    let c = unsafe { &*c };
    c.seq.fetch_add(1, Release);
    futex_wake(&c.seq, u32::MAX);
    0
}

// ---- read-write locks, once, semaphores ----------------------------------------------------------------------------------------

#[repr(C)]
pub struct RwLock {
    state: AtomicU32, // 0 free, u32::MAX a writer, else the readers
    pad: u32,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_init(l: *mut RwLock, _a: *const c_void) -> c_int {
    unsafe { std::ptr::write_bytes(l, 0, 1) };
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_rwlock_destroy(_l: *mut RwLock) -> c_int {
    0
}

fn rd(l: &RwLock, wait: bool) -> c_int {
    loop {
        let s = l.state.load(Relaxed);
        if s != u32::MAX && l.state.compare_exchange(s, s + 1, Acquire, Relaxed).is_ok() {
            return 0;
        }
        if !wait {
            return EBUSY;
        }
        if s == u32::MAX {
            futex_wait(&l.state, s, None);
        }
    }
}
fn wr(l: &RwLock, wait: bool) -> c_int {
    loop {
        match l.state.compare_exchange(0, u32::MAX, Acquire, Relaxed) {
            Ok(_) => return 0,
            Err(s) => {
                if !wait {
                    return EBUSY;
                }
                futex_wait(&l.state, s, None);
            }
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_rdlock(l: *mut RwLock) -> c_int {
    rd(unsafe { &*l }, true)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_tryrdlock(l: *mut RwLock) -> c_int {
    rd(unsafe { &*l }, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_wrlock(l: *mut RwLock) -> c_int {
    wr(unsafe { &*l }, true)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_trywrlock(l: *mut RwLock) -> c_int {
    wr(unsafe { &*l }, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_unlock(l: *mut RwLock) -> c_int {
    let l = unsafe { &*l };
    let s = l.state.load(Relaxed);
    if s == 0 {
        return EPERM;
    }
    let left = if s == u32::MAX {
        l.state.store(0, Release);
        0
    } else {
        l.state.fetch_sub(1, Release) - 1
    };
    if left == 0 {
        futex_wake(&l.state, u32::MAX);
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_once(o: *mut AtomicU32, f: extern "C" fn()) -> c_int {
    let o = unsafe { &*o };
    loop {
        match o.compare_exchange(0, 1, Acquire, Acquire) {
            Ok(_) => {
                f();
                o.store(2, Release);
                futex_wake(o, u32::MAX);
                return 0;
            }
            Err(2) => return 0,
            Err(s) => {
                futex_wait(o, s, None);
            }
        }
    }
}

#[repr(C)]
pub struct Sem {
    value: AtomicU32,
    pad: u32,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_init(s: *mut Sem, _shared: c_int, v: u32) -> c_int {
    unsafe { (*s).value = AtomicU32::new(v) };
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn sem_destroy(_s: *mut Sem) -> c_int {
    0
}
fn sem_take(s: &Sem, wait: bool, timeout: Option<Duration>) -> c_int {
    let deadline = timeout.map(|t| std::time::Instant::now() + t);
    loop {
        let v = s.value.load(Relaxed);
        if v > 0 {
            if s.value.compare_exchange(v, v - 1, Acquire, Relaxed).is_ok() {
                return 0;
            }
            continue;
        }
        if !wait {
            super::errno::set_errno(EAGAIN);
            return -1;
        }
        let left = deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()));
        if left == Some(Duration::ZERO) {
            super::errno::set_errno(ETIMEDOUT);
            return -1;
        }
        futex_wait(&s.value, 0, left);
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_wait(s: *mut Sem) -> c_int {
    sem_take(unsafe { &*s }, true, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_trywait(s: *mut Sem) -> c_int {
    sem_take(unsafe { &*s }, false, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_timedwait(s: *mut Sem, abs: *const super::time::timespec) -> c_int {
    sem_take(unsafe { &*s }, true, Some(unsafe { until(abs, 1) }))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_post(s: *mut Sem) -> c_int {
    let s = unsafe { &*s };
    s.value.fetch_add(1, Release);
    futex_wake(&s.value, 1);
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_getvalue(s: *mut Sem, out: *mut c_int) -> c_int {
    unsafe { *out = (*s).value.load(Relaxed) as c_int };
    0
}

// ---- thread-specific data ---------------------------------------------------------------------------------------------------------

type Destructor = Option<extern "C" fn(*mut c_void)>;
static KEYS: Mutex<Vec<Option<Destructor>>> = Mutex::new(Vec::new());

struct KeyValues(Vec<usize>);

impl Drop for KeyValues {
    fn drop(&mut self) {
        // (the destructors of what the thread left, as POSIX has it: once through; a value a destructor sets is not visited again)
        let dtors: Vec<Destructor> = KEYS.lock().unwrap().iter().map(|k| k.flatten()).collect();
        for (i, v) in self.0.iter().enumerate() {
            if *v != 0 {
                if let Some(Some(d)) = dtors.get(i) {
                    d(*v as *mut c_void);
                }
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_key_create(key: *mut u32, d: Destructor) -> c_int {
    let mut k = KEYS.lock().unwrap();
    let i = k.iter().position(|s| s.is_none()).unwrap_or_else(|| {
        k.push(None);
        k.len() - 1
    });
    if i >= 1024 {
        return ENOMEM;
    }
    k[i] = Some(d);
    unsafe { *key = i as u32 };
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_key_delete(key: u32) -> c_int {
    match KEYS.lock().unwrap().get_mut(key as usize) {
        Some(s) if s.is_some() => {
            *s = None;
            0
        }
        _ => EINVAL,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_getspecific(key: u32) -> *mut c_void {
    KEY_VALUES.with(|v| v.borrow().0.get(key as usize).copied().unwrap_or(0)) as *mut c_void
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_setspecific(key: u32, v: *const c_void) -> c_int {
    if KEYS.lock().unwrap().get(key as usize).is_none_or(|s| s.is_none()) {
        return EINVAL;
    }
    KEY_VALUES.with(|vals| {
        let mut vals = vals.borrow_mut();
        if vals.0.len() <= key as usize {
            vals.0.resize(key as usize + 1, 0);
        }
        vals.0[key as usize] = v as usize;
    });
    0
}
