#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0 OR MIT
#
# cargo for MetalliumOS programs that use std: `scripts/cargo-metallium.sh build --release` in a program's directory.
# Needs the toolchain scripts/setup-toolchain.sh makes.
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
cmd=$1
shift
exec cargo +metallium "$cmd" --target "$HERE/targets/aarch64-unknown-metallium.json" \
    -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem,panic-unwind -Zjson-target-spec "$@"
