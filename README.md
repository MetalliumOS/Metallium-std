# Metallium-std

> Part of [MetalliumOS](https://github.com/MetalliumOS).

Rust's standard library for MetalliumOS: a target, `aarch64-unknown-metallium`, and std's backend for it (the Metallium
Application Runtime's Phase 5, "Rust std compatibility"). With it, ordinary Rust (`std::collections`, `std::thread`,
`std::sync`, `std::time`, `std::env`, `std::io`) builds for MetalliumOS and runs as a normal program.

## Use

```sh
scripts/setup-toolchain.sh                       # once, and again after changing std/
cd my-program && ../Metallium-std/scripts/cargo-metallium.sh build --release
```

`setup-toolchain.sh` makes a rustup toolchain called `metallium`: the nightly this backend is written against (it checks
the commit), with a copy of the standard library's source that has this repository's `std/` added and `scripts/patch-std.py`
applied. Its compiler and libraries are hard links to the nightly's, so it costs almost no disk. `cargo-metallium.sh` is
cargo with the target and `-Zbuild-std`: std is compiled with the program.

The result is a position-independent ELF file the kernel's loader starts like any other program (put it in the system image
as `NAME.pie`). The kernel repository's `make programs` builds `programs/` here when the toolchain is installed, and
`make qemu-test` runs `stdcheck` (and the network tests, `make quick-net`, run `stdnet` against the host peer).

## What works

| Part of std | MetalliumOS |
|---|---|
| heap (`Box`, `Vec`, collections) | dlmalloc on the program's heap window (`HEAP_GROW`) |
| `std::env::args`, `vars`, `set_var` | the argument block the parent gives; `set_var` changes the program's own copy |
| `stdin`, `stdout`, `stderr`, `println!` | the standard I/O endpoint in slot 7, or the kernel console without one |
| `Instant`, `SystemTime`, `thread::sleep` | `CLOCK` (monotonic and wall clock), `SLEEP_US` |
| `thread::spawn`, `join`, `scope`, names | `THREAD_CREATE`/`THREAD_EXIT` (the program needs a thread allowance from its parent; past it, `spawn` returns an error) |
| `Mutex`, `Condvar`, `RwLock`, `Once`, channels, `park` | std's futex-based locks on `WAIT_WORD`/`WAKE_WORD` (timeouts in 10 ms ticks, rounded up) |
| `thread_local!` (with destructors) | keys in a per-thread table that `TPIDR_EL0` points to |
| `HashMap`'s random keys, `fill_bytes` | `GETRANDOM` (refused without real entropy: `fill_bytes` then aborts rather than hand out weak numbers) |
| `std::fs` (`File`, `read_dir`, `create_dir_all`, `rename`, `copy`, `remove_dir_all`, `OpenOptions` with append and `create_new`) | the program's VFS session (slots 8 and 9; the program needs file access). `/system` is read-only, `/data` is the store |
| `env::current_dir`, `set_current_dir`, relative paths | the program's own working directory, starting at the shell's `PWD` (or `/`) |
| `env::home_dir`, `temp_dir`, `split_paths` | `HOME`, `TMPDIR` (else `/data/tmp`), ':'-separated lists |
| `std::net` (`TcpStream`, `TcpListener`, `UdpSocket`, `ToSocketAddrs` name lookup) | the program's session with the network service `netd` (slots 10 and 11; the program needs network access). Blocking calls sleep on the session's event word; read and write timeouts, non-blocking mode, `shutdown`, `set_nodelay`, connected UDP sockets |
| `std::process::Command`, `Child`, `output`, `status`, `kill`, `try_wait` | the program's image read from a file (`PATH`, else `/system/bin` and `/data/bin`), loaded by the kernel repository's loader (copied into std: `scripts/vendor-loader.py`) and started with `SPAWN`; needs the right to start programs (slot 6) |
| `Stdio::piped`, `null`, files, one child's output into another's input, `std::io::pipe` | in-memory pipes; a child's redirected streams are an endpoint this program serves (slot 5 makes it), whenever it reads, writes or waits |
| `std::os::metallium::process::CommandExt` | what the child may hold: heap, threads, budget, class, file and network access, capabilities |
| `std::os::metallium::audio` | `AudioStream` (16-bit PCM written with `io::Write`) through the audio service (slot 14), and the system volume |
| `process::exit`, `abort` | `EXIT` |
| OS error numbers | the kernel's (`io::Error` names them) |

Files, as the VFS has them: a written file is committed when its handle closes, so `sync_all` closes and reopens it (and
asks for a checkpoint); there are no links, permissions or timestamps (`modified()` is unsupported); `set_len` can only
empty a file; a directory listing holds what fits one reply (about 3,800 bytes of names); paths are UTF-8, under 256 bytes.

Network, as `netd` has it: IPv4 only; a datagram is at most 1472 bytes (no fragmentation); `TcpStream::peek` is
done in std (and `UdpSocket::peek`/`peek_from`: they keep what they took for the next receive), a `TcpStream`'s `local_addr` comes from the
service's connection state; `try_clone`, TTL, broadcast and multicast are unsupported; `TcpListener::bind` on port 0 tries free-looking ports in 49152..65535.

Processes: a child with redirected streams is served only while its parent reads its pipes, writes them or waits for it
(there is no background thread), so one whose output nobody reads stops at its first write; each stream call carries
22 bytes, about 400 KB/s through a pipe. A child gets file access confined as its parent is, network access only when
asked (`CommandExt::network`), the kernel's default heap (1 MiB) unless given more. An argument cannot be empty, and the
command line with the environment must fit 1024 bytes.

C programs: see `libc/` (picolibc and a POSIX layer over this std; `libc/mcc prog.c -o prog.pie`).

Panics unwind: `catch_unwind`, `resume_unwind`, poisoned locks, a thread's `join` giving its payload, destructors running on the way,
and a panic in `main` ending the program with exit code 101 as on Unix. The unwinder is the pure-Rust `unwinding` crate (as on Xous: the
patch to std wires it in), reading the program's own `.eh_frame_hdr` / `.eh_frame` / `.gcc_except_table`, which the target's linker
script keeps in the image (about a third more code and read-only data; a panic costs about 0.2 ms). A program may still be built with
`panic = "abort"` (then a panic ends it with the aborted exit code and the tables are not needed). `extern "C"` functions abort on a panic
(`extern "C-unwind"` lets it through). Unwinding through the kernel's entry (`_start`) is not needed: `main` catches it.

## Layout

- `scripts/vendor-loader.py`: refreshes `std/src/sys/pal/metallium/loader.rs` from the kernel repository's loader (`setup-toolchain.sh` warns when the copy is behind)
- `targets/aarch64-unknown-metallium.json`: the target (ARM64 with FP and NEON, position-independent, the loader's linker script)
- `std/`: the new files of std's source (`src/sys/*/metallium.rs`, `src/sys/pal/metallium/`, `src/os/metallium/`)
- `scripts/patch-std.py`: the places in std's source that choose an implementation by OS (every edit must apply exactly once)
- `programs/`: programs built against std (`stdcheck`: the port's end-to-end check)
- `apps/`: applications built against std and the window toolkit (`stdapp`); the kernel repository's `make desktop-programs` puts them in the image
- `libc/`: the C library (see `libc/README.md`)
- `examples/hello-std/`: the smallest example

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option. The
files in `std/` are written for Rust's standard library, which is under the same two licences.
