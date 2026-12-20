//! MetalliumOS: thread-local keys. `TPIDR_EL0` (the kernel keeps it per thread, 0 at the start) points to the thread's
//! table of values, one per key, made the first time the thread sets one. A key is never used again once destroyed.
//! `destroy_tls` (called by a thread std started, as it ends) runs the destructors and frees the table.
use crate::alloc::{GlobalAlloc, Layout, System};
use crate::ptr;
use crate::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

pub type Key = usize;
type Dtor = unsafe extern "C" fn(*mut u8);

const KEYS: usize = 128;

/// The next key (keys start at 1: 0 is `LazyKey`'s "not made yet").
static NEXT: AtomicUsize = AtomicUsize::new(1);
static DTORS: [AtomicPtr<()>; KEYS] = [const { AtomicPtr::new(ptr::null_mut()) }; KEYS];

const TABLE: Layout = Layout::new::<[*mut u8; KEYS]>();

fn table() -> *mut *mut u8 {
    let t: usize;
    // SAFETY: reading this thread's own register.
    unsafe { core::arch::asm!("mrs {}, tpidr_el0", out(reg) t, options(nomem, nostack, preserves_flags)) };
    ptr::with_exposed_provenance_mut(t)
}

fn set_table(t: *mut *mut u8) {
    // SAFETY: writing this thread's own register, which only this module uses.
    unsafe { core::arch::asm!("msr tpidr_el0, {}", in(reg) t.expose_provenance(), options(nomem, nostack, preserves_flags)) };
}

#[inline]
pub fn create(dtor: Option<Dtor>) -> Key {
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    if key >= KEYS {
        rtabort!("out of thread-local keys");
    }
    DTORS[key].store(dtor.map_or(ptr::null_mut(), |d| d as *mut ()), Ordering::Release);
    key
}

#[inline]
pub unsafe fn set(key: Key, value: *mut u8) {
    let mut t = table();
    if t.is_null() {
        if value.is_null() {
            return;
        }
        // SAFETY: the layout has a non-zero size.
        t = unsafe { System.alloc_zeroed(TABLE) } as *mut *mut u8;
        if t.is_null() {
            rtabort!("no memory for the thread-local table");
        }
        set_table(t);
    }
    // SAFETY: `key` < KEYS (made by `create`), and the table is this thread's own.
    unsafe { *t.add(key) = value };
}

#[inline]
pub fn get(key: Key) -> *mut u8 {
    let t = table();
    // SAFETY: as `set`.
    if t.is_null() { ptr::null_mut() } else { unsafe { *t.add(key) } }
}

#[inline]
pub unsafe fn destroy(key: Key) {
    DTORS[key].store(ptr::null_mut(), Ordering::Release);
}

/// Run the destructors of this thread's values (again while a destructor set new ones, up to a limit), then free the table.
pub unsafe fn destroy_tls() {
    let t = table();
    if t.is_null() {
        return;
    }
    for _ in 0..8 {
        let mut any = false;
        for key in 1..KEYS.min(NEXT.load(Ordering::Relaxed)) {
            let d = DTORS[key].load(Ordering::Acquire);
            // SAFETY: as `set`.
            let v = unsafe { *t.add(key) };
            if !d.is_null() && !v.is_null() {
                // SAFETY: as `set`; `d` is the destructor `create` was given for this key.
                unsafe {
                    *t.add(key) = ptr::null_mut();
                    crate::mem::transmute::<*mut (), Dtor>(d)(v);
                }
                any = true;
            }
        }
        if !any {
            break;
        }
    }
    set_table(ptr::null_mut());
    // SAFETY: allocated by `set` with this layout.
    unsafe { System.dealloc(t as *mut u8, TABLE) };
}
