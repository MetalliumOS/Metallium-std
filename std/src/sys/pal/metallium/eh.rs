//! Unwinding: where the program's frame tables are, for the unwinder (the `unwinding` crate, as on Xous).
//!
//! The linker script (the target's `link-script`) keeps `.eh_frame` in the image and names its start `__eh_frame_hdr_start` with its binary-search table in front; a zero word ends it. The tables use
//! position-relative addresses, so they are right wherever the kernel put the image. `set` runs once, in `_start`, before `main`.

#[cfg(feature = "panic-unwind")]
mod imp {
    use unwind::{EhFrameFinder, FrameInfo, FrameInfoKind};

    unsafe extern "C" {
        static __eh_frame_hdr_start: u8;
    }

    struct Finder;

    // SAFETY: `find` only returns the address of this program's own `.eh_frame`, which stays mapped and unchanged for as long as it runs.
    unsafe impl EhFrameFinder for Finder {
        fn find(&self, _pc: usize) -> Option<FrameInfo> {
            Some(FrameInfo { text_base: None, kind: FrameInfoKind::EhFrameHdr(&raw const __eh_frame_hdr_start as usize) })
        }
    }

    static FINDER: Finder = Finder;

    pub fn set() {
        let _ = unwind::set_custom_eh_frame_finder(&FINDER);
    }
}

#[cfg(not(feature = "panic-unwind"))]
mod imp {
    pub fn set() {}
}

pub(crate) use imp::set;
