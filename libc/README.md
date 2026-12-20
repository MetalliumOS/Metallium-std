# A C library for MetalliumOS

C programs for the phone, with [picolibc](https://github.com/picolibc/picolibc) as the C library and a POSIX layer written over the std port, so that
C shares the file service, the network, the threads and the heap with Rust programs.

```
C source ──gcc (aarch64-linux-gnu-gcc, freestanding)──▶ objects ──rust-lld──▶ position-independent program
                                                         ▲
   libc.a (picolibc: stdio, string, stdlib, math, time, locale, ...)
   libmetallium_libc.a (libc/shim: a Rust staticlib on std: files, sockets, pthreads, malloc, clocks, locks, the start-up)
```

## Use

```sh
libc/build-libc.sh                     # once: picolibc (fetched at its pinned tag, built with meson and ninja) and the POSIX layer
libc/mcc prog.c more.c -o prog.pie     # compile and link (-c: compile only); flags such as -O2 -I -D are passed to gcc
```

Needs `aarch64-linux-gnu-gcc`, `meson`, `ninja`, and the `metallium` Rust toolchain (`scripts/setup-toolchain.sh`). The kernel repository's Makefile
builds the programs listed in `C_PROGRAMS` (`libc/tests/<name>.c`) into the system image.

A program starts at `main(argc, argv)`, with `environ`; returning from `main` or calling `exit` runs the `atexit` handlers and flushes stdio. Standard
input, output and error are file descriptors 0, 1 and 2 (the console, or what the parent redirected), `stdout` is buffered by the C library and written
out at newline-less flushes as usual.

## What there is

* **picolibc**: `stdio` (tiny, with `printf`/`scanf` in double format, `%lld`, `%zu`), `string`, `stdlib` (`qsort`, `strtod`, `rand`, `getenv`/`setenv`), `ctype`,
  `math` (also `long double` and `__int128`), `time` (`strftime`, `gmtime`), `setjmp`, `errno`, `locale` (C locale), `assert`, `wchar`.
* **memory**: `malloc`, `calloc`, `realloc`, `free`, `posix_memalign`, `aligned_alloc`, `malloc_usable_size`, on std's heap (so C and Rust share one).
* **files**: `open`, `read`, `write`, `lseek`, `close`, `stat`, `fstat`, `unlink`, `mkdir`, `rmdir`, `rename`, `access`, `getcwd`, `chdir`, `ftruncate`, `fsync`, `dup`,
  `opendir`/`readdir`/`rewinddir`/`closedir`; `fopen` and friends through picolibc. Paths and rights are the file service's (a program with no file access gets `EACCES`).
* **time**: `clock_gettime` (realtime and monotonic), `gettimeofday`, `nanosleep`, `usleep`, `time`.
* **threads**: `pthread_create`/`join`/`detach`/`self`, mutexes (normal, recursive, error-checking; `timedlock`), condition variables (`timedwait`),
  read-write locks, `pthread_once`, keys with destructors, `sem_*`, `sched_yield`, on the kernel's futex (`std::os::metallium::futex_wait`).
* **sockets** (IPv4, TCP and UDP): `socket`, `bind`, `listen`, `accept`, `connect`, `send`/`recv`/`sendto`/`recvfrom` (with `MSG_PEEK`, `MSG_DONTWAIT`), `shutdown`,
  `getsockname`, `getpeername`, `setsockopt`/`getsockopt` (`SO_RCVTIMEO`, `SO_SNDTIMEO`, `TCP_NODELAY`; address-reuse, buffer and keep-alive options are accepted),
  `fcntl` (`O_NONBLOCK`), `poll`, `select`, `getaddrinfo`, `getnameinfo`, `inet_pton`/`ntop`/`aton`/`addr`/`ntoa`. `read` and `write` work on sockets.
* **errno** is per thread. The numbers are picolibc's.

## What there is not

* C++ (no `libstdc++` for this target), `__thread` / `_Thread_local` (the kernel has no ELF thread-local storage; use `pthread_key_*`).
* `fork`, `exec`, `pipe`, `dup2`, signals (the functions exist and fail with `ENOSYS`; `signal` and `raise` are picolibc's and deliver nothing), terminals (`tcgetattr`).
* `pthread_exit` (a thread ends by returning from its function: C frames have no unwind tables), `pthread_cancel`.
* IPv6; `connect` on a nonblocking socket waits for the connection; `poll` and `select` look again every 5 ms (the network service has no wait on several handles).
* Dynamic loading (`dlopen`), `mmap` of files, `fcntl` locks, `sysconf`, users and groups (`getuid` is 0).

## How it fits together

* `build-picolibc.sh` configures picolibc for a bare `aarch64` target (`-ffreestanding -fPIC -mstrict-align -mno-outline-atomics`), POSIX console I/O, no malloc of its
  own, `errno` through `__errno_location`, locks through `__retarget_lock_*`.
* `shim/` is `std` code behind `extern "C"` names. Its `__wrap_main` runs in place of `main` (the program is linked with `--wrap=main`): it builds `argv` and `environ`
  from the start-up block, calls the C `main`, and ends with the C library's `exit`.
* `mcc` links with the target's own link script (`targets/aarch64-unknown-metallium.json`), so a C program is the same kind of image as a Rust one, with the frame
  tables, `PIE` relocations and the 32-byte header the kernel's loader expects.
* The C programs in `tests/` are run by the kernel repository's program tests (`ccheck`) and network tests (`cnet`, against the host peer).
