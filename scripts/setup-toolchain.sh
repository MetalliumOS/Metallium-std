#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0 OR MIT
#
# Make the `metallium` rustup toolchain: the nightly this repository is written against, with a standard library source that
# knows MetalliumOS. Programs then build with
#
#   cargo +metallium build --release --target targets/aarch64-unknown-metallium.json \
#       -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec
#
# (scripts/cargo-metallium.sh says that for you). The toolchain is a directory under ~/.local/share/metallium-std: its
# programs and libraries are hard links to the nightly's (no copies; the same file system as ~/.rustup), its library source
# a copy with this repository's std/ added and scripts/patch-std.py applied. Run it again after changing std/: it starts the
# source over each time.
set -euo pipefail

HERE=$(cd "$(dirname "$0")/.." && pwd)
# The nightly the backend is written against (std's internals change between nightlies; patch-std.py checks every edit).
NIGHTLY=${METALLIUM_NIGHTLY:-nightly}
WANT_COMMIT=c36f1457196e315bc204b9564a6a5a7fe7f5a51f

BASE=$(rustup run "$NIGHTLY" rustc --print sysroot)
commit=$(rustup run "$NIGHTLY" rustc -vV | sed -n 's/^commit-hash: //p')
if [ "$commit" != "$WANT_COMMIT" ] && [ -z "${METALLIUM_ANY_NIGHTLY:-}" ]; then
    echo "setup-toolchain: $NIGHTLY is rustc $commit, the backend is written for $WANT_COMMIT (METALLIUM_ANY_NIGHTLY=1 tries anyway)" >&2
    exit 1
fi
[ -d "$BASE/lib/rustlib/src/rust/library" ] || { echo "setup-toolchain: $NIGHTLY has no rust-src (rustup component add rust-src --toolchain $NIGHTLY)" >&2; exit 1; }

T=${METALLIUM_TOOLCHAIN_DIR:-$HOME/.local/share/metallium-std/toolchain}
rm -rf "$T"
mkdir -p "$T/bin" "$T/lib/rustlib/src/rust"

# the compiler and cargo: hard links (rustc finds its sysroot from where it is run: a symbolic link would lead back to the nightly)
for f in "$BASE"/bin/*; do ln "$f" "$T/bin/"; done
for f in "$BASE"/lib/*.so*; do ln "$f" "$T/lib/"; done
# the prebuilt libraries of the host and the other targets, the manifests: links to the nightly's
for e in "$BASE"/lib/rustlib/*; do
    n=$(basename "$e")
    [ "$n" = src ] && continue
    ln -s "$e" "$T/lib/rustlib/$n"
done

# std's copy of the kernel's program loader (std::process uses it): say so if the kernel's has changed since
if [ -d "$HERE/../Metallium-kernel/libs/metallium-loader" ]; then
    python3 "$HERE/scripts/vendor-loader.py" "$HERE/../Metallium-kernel" --check >&2 || echo "setup-toolchain: (continuing with the copy here)" >&2
fi

# the library source: the nightly's, with the MetalliumOS backend
cp -a "$BASE/lib/rustlib/src/rust/library" "$T/lib/rustlib/src/rust/library"
cp -a "$HERE/std/." "$T/lib/rustlib/src/rust/library/std/"
python3 "$HERE/scripts/patch-std.py" "$T/lib/rustlib/src/rust/library"

rustup toolchain link metallium "$T"
echo "setup-toolchain: the metallium toolchain is $T"
