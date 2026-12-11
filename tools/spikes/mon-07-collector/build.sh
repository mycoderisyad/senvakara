#!/usr/bin/env bash
# Builds the static x86_64 musl collector with the toolchain unpacked by MON-SPIKE-01.
# Usage: build.sh [extra cargo args, e.g. --features tokio-rt]   Output: out/collector-x86_64[-tokio]
set -euo pipefail
cd "$(dirname "$0")"
T="$(cd ../mon-01-static/.tools && pwd)"
export CARGO_TARGET_DIR=D:/LAIN-LAIN/code/senvakara/target/mon-spikes CARGO_INCREMENTAL=0
export PATH="$T/bin:$T/zig-x86_64-windows-0.17.1:$PATH" ZIG_GLOBAL_CACHE_DIR="$T/zig-cache" CARGO_ZIGBUILD_CACHE_DIR="$T/zb-cache"
cargo zigbuild --release --target x86_64-unknown-linux-musl "$@"
mkdir -p out
suffix=""; case "$*" in *tokio-rt*) suffix="-tokio";; esac
cp "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/release/mon-07-collector" "out/collector-x86_64$suffix"
ls -l "out/collector-x86_64$suffix"; sha256sum "out/collector-x86_64$suffix"
