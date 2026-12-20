//! MetalliumOS: `GETRANDOM`, the kernel's generator for cryptographic use (40 bytes a call). Where it has no real entropy
//! behind it the call is refused: `fill_bytes` (std's random data, which must be unpredictable) then stops the program
//! rather than hand out something weaker; only the keys of `HashMap`s, which need no more than to differ, fall back.
use crate::sys::pal::abi;

fn getrandom(out: &mut [u8]) -> bool {
    for chunk in out.chunks_mut(40) {
        let r = abi::svc(abi::GETRANDOM, 0, 0, 0, 0, 0);
        if r[0] as i64 != 0 {
            return false;
        }
        let mut b = [0u8; 40];
        for (i, w) in r[1..6].iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        chunk.copy_from_slice(&b[..chunk.len()]);
    }
    true
}

pub fn fill_bytes(bytes: &mut [u8]) {
    if !getrandom(bytes) {
        rtabort!("no random numbers: the kernel's generator has no real entropy behind it");
    }
}

pub fn hashmap_random_keys() -> (u64, u64) {
    let mut b = [0u8; 16];
    if getrandom(&mut b) {
        return (u64::from_le_bytes(b[..8].try_into().unwrap()), u64::from_le_bytes(b[8..].try_into().unwrap()));
    }
    // (only so that two maps hash differently: the time and where this program's stack is)
    let t = abi::clock_ns(false).unwrap_or(0);
    let here = crate::ptr::addr_of!(b).addr() as u64;
    (t ^ here.rotate_left(32), t.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ here)
}
