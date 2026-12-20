#!/bin/bash
# Build picolibc (the C library) for MetalliumOS with the cross GCC (aarch64-linux-gnu-gcc, used freestanding) into libc/build/:
#   libc/build/install/lib/libc.a (it holds libm too) and libc/build/install/include
# picolibc is not copied into this repository: its source is fetched at the pinned tag (BSD licences; see its COPYING.picolibc).
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
TAG=1.8.12
B="$HERE/build"
mkdir -p "$B"
[ -d "$B/picolibc-src" ] || git clone -q --depth 1 --branch "$TAG" https://github.com/picolibc/picolibc "$B/picolibc-src"
cat > "$B/cross.txt" <<X
[binaries]
c = 'aarch64-linux-gnu-gcc'
ar = 'aarch64-linux-gnu-ar'
strip = 'aarch64-linux-gnu-strip'
[host_machine]
system = 'none'
cpu_family = 'aarch64'
cpu = 'cortex-a53'
endian = 'little'
[properties]
skip_sanity_check = true
[built-in options]
c_args = ['-ffreestanding', '-fPIC', '-mstrict-align', '-mno-outline-atomics', '-fno-stack-protector', '-fno-unwind-tables', '-fno-asynchronous-unwind-tables']
c_link_args = ['-nostdlib']
X
rm -rf "$B/obj"
meson setup "$B/obj" "$B/picolibc-src" --cross-file "$B/cross.txt" --prefix "$B/install" \
    -Dmultilib=false -Dspecsdir=none -Dtests=false -Dsemihost=false -Dposix-console=true -Dstdio-exit-flush=true \
    -Dthread-local-storage=false -Derrno-function=__errno_location -Denable-malloc=false -Dsingle-thread=false \
    -Dio-long-long=true -Dformat-default=double -Dpicocrt=false -Dbuildtype=release -Doptimization=s
ninja -C "$B/obj" install
