#!/usr/bin/env bash
# Size matrix for the x86_64 musl build (route a: cargo-zigbuild). Prints
# "label<TAB>bytes". Run from this folder; needs the .tools/ layout of the record.
set -uo pipefail
T="$PWD/.tools"
export PATH="$T/bin:$T/zig-x86_64-windows-0.17.1:$PATH" ZIG_GLOBAL_CACHE_DIR="$T/zig-cache" CARGO_ZIGBUILD_CACHE_DIR="$T/zb-cache"
export CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=D:/LAIN-LAIN/code/senvakara/target/mon-spikes/size
TARGET=x86_64-unknown-linux-musl
BIN="$CARGO_TARGET_DIR/$TARGET/release/mon-01-static"
# label | opt | lto | cgu | panic | strip | features
run() {
  local label=$1 opt=$2 lto=$3 cgu=$4 panic=$5 strip=$6 feat=$7
  env CARGO_PROFILE_RELEASE_OPT_LEVEL=$opt CARGO_PROFILE_RELEASE_LTO=$lto \
      CARGO_PROFILE_RELEASE_CODEGEN_UNITS=$cgu CARGO_PROFILE_RELEASE_PANIC=$panic \
      CARGO_PROFILE_RELEASE_STRIP=$strip \
    cargo zigbuild --release --locked --target $TARGET $feat >"$CARGO_TARGET_DIR/last.log" 2>&1 \
    || { echo "$label	BUILD FAILED"; tail -5 "$CARGO_TARGET_DIR/last.log"; return; }
  printf '%s\t%s\n' "$label" "$(stat -c %s "$BIN")"
}
mkdir -p "$CARGO_TARGET_DIR"
S=""; N="--no-default-features"
run "unstripped, opt3 lto-off cgu16 unwind"        3 false 16 unwind false "$S"
run "A opt3 lto-off cgu16 unwind (stripped)"        3 false 16 unwind true  "$S"
run "B opt3 + lto=fat only"                         3 true  16 unwind true  "$S"
run "C opt3 + cgu1 only"                            3 false 1  unwind true  "$S"
run "D opt3 + panic=abort only"                     3 false 16 abort  true  "$S"
run "E opt-s"                                       s false 16 unwind true  "$S"
run "F opt-z"                                       z false 16 unwind true  "$S"
run "G opt3 lto cgu1 abort"                         3 true  1  abort  true  "$S"
run "H opt-s lto cgu1 abort"                        s true  1  abort  true  "$S"
run "I opt-z lto cgu1 abort"                        z true  1  abort  true  "$S"
run "no-sqlite A"                                   3 false 16 unwind true  "$N"
run "no-sqlite G"                                   3 true  1  abort  true  "$N"
run "no-sqlite H"                                   s true  1  abort  true  "$N"
run "no-sqlite I"                                   z true  1  abort  true  "$N"
