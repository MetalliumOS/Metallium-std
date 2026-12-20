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
`make qemu-test` runs `stdcheck`.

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
| `process::exit`, `abort` | `EXIT` |
| OS error numbers | the kernel's (`io::Error` names them) |

Not yet (they answer "unsupported"): `std::fs`, `std::net`, `std::process::Command`, pipes. Panics abort (no unwinding).

## Layout

- `targets/aarch64-unknown-metallium.json`: the target (ARM64 with FP and NEON, position-independent, the loader's linker script)
- `std/`: the new files of std's source (`src/sys/*/metallium.rs`, `src/sys/pal/metallium/`, `src/os/metallium/`)
- `scripts/patch-std.py`: the places in std's source that choose an implementation by OS (every edit must apply exactly once)
- `programs/`: programs built against std (`stdcheck`: the port's end-to-end check)
- `examples/hello-std/`: the smallest example

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option. The
files in `std/` are written for Rust's standard library, which is under the same two licences.
