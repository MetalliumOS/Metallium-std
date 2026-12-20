#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0 OR MIT
"""Teach a copy of the Rust standard library's source about MetalliumOS (`target_os = "metallium"`).

    patch-std.py LIBRARY_DIR

LIBRARY_DIR is a copy of `lib/rustlib/src/rust/library` (scripts/setup-toolchain.sh makes it). The new files (the
MetalliumOS backend) are copied in from this repository's std/ first; this script then adds MetalliumOS to the places where
std chooses an implementation by operating system. Every edit must apply exactly once: a newer Rust whose std has moved
things fails here, loudly, instead of building a std that is quietly wrong.
"""
import sys
from pathlib import Path

lib = Path(sys.argv[1])
done = []


def edit(rel, old, new, count=1):
    p = lib / rel
    s = p.read_text()
    n = s.count(old)
    if n != count:
        sys.exit(f"patch-std: {rel}: expected {count} of:\n{old}\nfound {n}")
    p.write_text(s.replace(old, new))
    done.append(rel)


def arm_before(rel, anchor, arm):
    """Put a `cfg_select!` arm in front of `anchor` (an arm that is there, written out to its first line)."""
    edit(rel, anchor, arm + anchor)


# --- the crate: a supported OS (no `restricted_std`), and the heap allocator it uses ---
edit("std/build.rs", '        || target_os == "motor"\n', '        || target_os == "motor"\n        || target_os == "metallium"\n')
edit("std/Cargo.toml", 'target_os = "xous", target_os = "vexos", all(target_vendor = "fortanix"',
     'target_os = "xous", target_os = "vexos", target_os = "metallium", all(target_vendor = "fortanix"')

# --- the platform layer ---
arm_before("std/src/sys/pal/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        pub use self::metallium::*;\n    }\n')
edit("std/src/os/mod.rs", '#[cfg(target_os = "motor")]\npub mod motor;\n',
     '#[cfg(target_os = "metallium")]\npub mod metallium;\n#[cfg(target_os = "motor")]\npub mod motor;\n')

# --- the heap ---
arm_before("std/src/sys/alloc/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        use metallium as imp;\n    }\n')

# --- the command line and the environment (the shared `common` types) ---
for m in ("args", "env"):
    edit(f"std/src/sys/{m}/mod.rs", '    target_os = "motor",\n', '    target_os = "motor",\n    target_os = "metallium",\n')
    arm_before(f"std/src/sys/{m}/mod.rs", '    target_os = "motor" => {\n',
               '    target_os = "metallium" => {\n        mod metallium;\n        pub use metallium::*;\n    }\n')

# --- what an OS error number means ---
arm_before("std/src/sys/io/error/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        pub use metallium::*;\n    }\n')

# --- exit ---
edit("std/src/sys/exit.rs", '        target_os = "motor" => moto_rt::process::exit(code),\n',
     '        target_os = "motor" => moto_rt::process::exit(code),\n'
     '        target_os = "metallium" => crate::sys::pal::abi::exit(code as u32 as u64),\n')

# --- standard input and output, time ---
arm_before("std/src/sys/stdio/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        pub use metallium::*;\n    }\n')
arm_before("std/src/sys/time/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        use metallium as imp;\n    }\n')

# --- random numbers (its own `hashmap_random_keys`, so not the generic one) ---
arm_before("std/src/sys/random/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        pub use metallium::{fill_bytes, hashmap_random_keys};\n    }\n')
edit("std/src/sys/random/mod.rs", '#[cfg(not(any(\n    target_os = "linux",\n    target_os = "android",\n',
     '#[cfg(not(any(\n    target_os = "linux",\n    target_os = "android",\n    target_os = "metallium",\n')

# --- locks: the futex-based ones, on WAIT_WORD/WAKE_WORD ---
arm_before("std/src/sys/sync/futex/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        pub use metallium::*;\n    }\n')
for m in ("mutex", "condvar", "rwlock", "once", "thread_parking"):
    edit(f"std/src/sys/sync/{m}/mod.rs", '        target_os = "motor",\n',
         '        target_os = "motor",\n        target_os = "metallium",\n')

# --- threads ---
arm_before("std/src/sys/thread/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n'
           '        mod metallium;\n'
           '        pub use metallium::{DEFAULT_MIN_STACK_SIZE, Thread, available_parallelism, sleep, yield_now};\n'
           '\n'
           '        #[expect(dead_code)]\n'
           '        mod unsupported;\n'
           '        pub use unsupported::{current_os_id, set_name};\n'
           '    }\n')

# --- thread-local keys (TPIDR_EL0) ---
arm_before("std/src/sys/thread_local/mod.rs", '        target_os = "motor" => {\n            mod racy;\n',
           '        target_os = "metallium" => {\n'
           '            mod racy;\n'
           '            mod metallium;\n'
           '            pub(super) use racy::LazyKey;\n'
           '            pub(crate) use metallium::destroy_tls;\n'
           '            pub(super) use metallium::{Key, get, set};\n'
           '            use metallium::{create, destroy};\n'
           '        }\n')

# --- files, through the program's VFS session ---
arm_before("std/src/sys/fs/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        use metallium as imp;\n    }\n')

# --- the working directory, PATH lists, HOME, TMPDIR ---
arm_before("std/src/sys/paths/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n'
           '        mod metallium;\n'
           '        #[expect(dead_code)]\n'
           '        mod unsupported;\n'
           '        mod imp {\n'
           '            pub use super::metallium::{\n'
           '                JoinPathsError, SplitPaths, SplitPathsRef, chdir, current_exe, getcwd, home_dir,\n'
           '                join_paths, split_paths, split_paths_ref, temp_dir,\n'
           '            };\n'
           '        }\n'
           '    }\n')

# --- a path that starts with '/' is absolute (as on Unix: there are no prefixes) ---
edit("std/src/sys/path/unix.rs", 'target_os = "hermit", target_os = "wasi", target_os = "motor"',
     'target_os = "hermit", target_os = "wasi", target_os = "motor", target_os = "metallium"')

# --- TCP, UDP and names, through the program's network session ---
arm_before("std/src/sys/net/connection/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        pub use metallium::*;\n    }\n')

# --- starting programs, and pipes (in-memory; a child's redirected streams are served through them) ---
arm_before("std/src/sys/process/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        use metallium as imp;\n    }\n')
arm_before("std/src/sys/pipe/mod.rs", '    target_os = "motor" => {\n',
           '    target_os = "metallium" => {\n        mod metallium;\n        pub use metallium::{Pipe, pipe};\n    }\n')



# --- panics that unwind (`panic = "unwind"`): the pure-Rust `unwinding` crate is the unwinder, as on Xous; the program's own `.eh_frame` is handed to it at start-up (pal/metallium/eh.rs) ---
edit("unwind/Cargo.toml", "[target.'cfg(target_os = \"xous\")'.dependencies]", "[target.'cfg(any(target_os = \"xous\", target_os = \"metallium\"))'.dependencies]")
edit("unwind/src/lib.rs", '        target_os = "xous",\n    ) => {', '        target_os = "xous",\n        target_os = "metallium",\n    ) => {')
edit("unwind/src/libunwind.rs", '#[cfg(target_os = "xous")]\npub use unwinding::', '#[cfg(any(target_os = "xous", target_os = "metallium"))]\npub use unwinding::')
edit("unwind/src/types.rs", '#[cfg(target_os = "xous")]\nconst _: () = {', '#[cfg(any(target_os = "xous", target_os = "metallium"))]\nconst _: () = {')
edit("panic_unwind/src/lib.rs", '        target_os = "xous",\n        target_os = "solid_asp3",', '        target_os = "xous",\n        target_os = "metallium",\n        target_os = "solid_asp3",')
edit("std/src/sys/personality/mod.rs", '        target_os = "xous",\n        target_os = "solid_asp3",', '        target_os = "xous",\n        target_os = "metallium",\n        target_os = "solid_asp3",')

print(f"patch-std: {len(done)} edits in {len(set(done))} files")
