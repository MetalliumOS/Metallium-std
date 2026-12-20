#!/bin/bash
# Build the C library for MetalliumOS: picolibc (libc/build/install) and the POSIX layer over std (libc/shim), then the link script the C programs use.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
[ -f "$HERE/build/install/lib/libc.a" ] || bash "$HERE/build-picolibc.sh" > "$HERE/build/picolibc.log" 2>&1 || { tail -20 "$HERE/build/picolibc.log"; exit 1; }
( cd "$HERE/shim" && bash "$HERE/../scripts/cargo-metallium.sh" build --release )
# the program link script is the target's own (targets/aarch64-unknown-metallium.json)
python3 -c "import json,sys; print(json.load(open(sys.argv[1]))['link-script'])" "$HERE/../targets/aarch64-unknown-metallium.json" > "$HERE/build/program.ld"
# picolibc's own `__retarget_lock_*` (empty ones) are left out of the copy the programs link: the real ones are in the POSIX layer
cp "$HERE/build/install/lib/libc.a" "$HERE/build/libc.a"
aarch64-linux-gnu-ar d "$HERE/build/libc.a" libc_misc_lock.c.o
