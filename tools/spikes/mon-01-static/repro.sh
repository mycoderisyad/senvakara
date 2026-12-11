#!/usr/bin/env bash
# Local reproducibility probe (route a, x86_64): same inputs, (1) another target dir,
# (2) the same target dir after deleting the target triple folder. Compare with out/.
set -uo pipefail
T="$PWD/.tools"
export PATH="$T/bin:$T/zig-x86_64-windows-0.17.1:$PATH" ZIG_GLOBAL_CACHE_DIR="$T/zig-cache" CARGO_ZIGBUILD_CACHE_DIR="$T/zb-cache" CARGO_INCREMENTAL=0
TARGET=x86_64-unknown-linux-musl
base=D:/LAIN-LAIN/code/senvakara/target/mon-spikes
echo "first (out/):        $(sha256sum out/mon-01-static-x86_64 | cut -c1-64)"
CARGO_TARGET_DIR=$base/repro1 cargo zigbuild --release --locked --target $TARGET >/dev/null 2>&1
echo "other target dir:    $(sha256sum $base/repro1/$TARGET/release/mon-01-static | cut -c1-64)"
rm -rf $base/repro1/$TARGET
CARGO_TARGET_DIR=$base/repro1 cargo zigbuild --release --locked --target $TARGET >/dev/null 2>&1
echo "same dir, clean:     $(sha256sum $base/repro1/$TARGET/release/mon-01-static | cut -c1-64)"
