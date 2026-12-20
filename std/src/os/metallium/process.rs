//! MetalliumOS-specific extensions to [`std::process`]: what a child program may hold. A program on MetalliumOS starts
//! with the limits its parent sets (heap, threads, memory it may hand down, file and network access, capabilities).
//!
//! [`std::process`]: crate::process
#![unstable(feature = "metallium_ext", issue = "none")]

use crate::process;
use crate::sys::{AsInner, AsInnerMut};

/// Limits and capabilities of the child a [`process::Command`] starts.
pub impl(self) trait CommandExt {
    /// Heap pages the child may use (0, the default: the kernel's 256, 1 MiB). They come out of this program's budget.
    fn heap_pages(&mut self, pages: u32) -> &mut process::Command;
    /// Pages the child may hand down to programs of its own (default none).
    fn budget_pages(&mut self, pages: u32) -> &mut process::Command;
    /// Threads the child may have besides its first (default none; at most 15).
    fn threads(&mut self, n: u8) -> &mut process::Command;
    /// Scheduling class: 0 interactive (the default), 1 background, 2 heavy.
    fn class(&mut self, class: u32) -> &mut process::Command;
    /// The numeric argument the child starts with ([`start_arg`](super::start_arg) there).
    fn start_arg(&mut self, arg: u64) -> &mut process::Command;
    /// Whether the child gets file access (default yes, confined as this program is; dropped if this program may not
    /// hand it out).
    fn files(&mut self, yes: bool) -> &mut process::Command;
    /// Whether the child gets network access (default no; dropped if this program may not hand it out).
    fn network(&mut self, yes: bool) -> &mut process::Command;
    /// Give the child a copy of the capability in this program's slot `mine` as its slot `theirs`, rights ANDed with
    /// `mask` (slots 0 to 6 and 12 to 31 except 15; 7 is its standard streams).
    fn give(&mut self, mine: u8, theirs: u8, mask: u16) -> &mut process::Command;
}

impl CommandExt for process::Command {
    fn heap_pages(&mut self, pages: u32) -> &mut process::Command {
        self.as_inner_mut().limits.heap_pages = pages;
        self
    }
    fn budget_pages(&mut self, pages: u32) -> &mut process::Command {
        self.as_inner_mut().limits.budget_pages = pages;
        self
    }
    fn threads(&mut self, n: u8) -> &mut process::Command {
        self.as_inner_mut().limits.threads = n;
        self
    }
    fn class(&mut self, class: u32) -> &mut process::Command {
        self.as_inner_mut().limits.class = class;
        self
    }
    fn start_arg(&mut self, arg: u64) -> &mut process::Command {
        self.as_inner_mut().limits.start_arg = arg;
        self
    }
    fn files(&mut self, yes: bool) -> &mut process::Command {
        self.as_inner_mut().limits.files = yes;
        self
    }
    fn network(&mut self, yes: bool) -> &mut process::Command {
        self.as_inner_mut().limits.network = yes;
        self
    }
    fn give(&mut self, mine: u8, theirs: u8, mask: u16) -> &mut process::Command {
        self.as_inner_mut().limits.give.push((mine, theirs, mask));
        self
    }
}

/// The exit code exactly as the kernel reports it.
pub impl(self) trait ExitStatusExt {
    /// The 64-bit code (`u64::MAX`: the program faulted, `u64::MAX - 1`: it was killed, `u64::MAX - 2`: it aborted).
    fn raw_code(&self) -> u64;
}

impl ExitStatusExt for process::ExitStatus {
    fn raw_code(&self) -> u64 {
        self.as_inner().raw()
    }
}
