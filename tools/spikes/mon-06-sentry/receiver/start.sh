#!/usr/bin/env bash
# usage: receiver/start.sh <name> [port]   (RATE_LIMIT_ONCE=1 optional). Prints the pid.
set -e
NAME=${1:?name}; export PORT=${2:-8765}
export LOG_DIR="logs/$NAME" RAW_DIR=".raw/$NAME"
mkdir -p "$LOG_DIR" "$RAW_DIR"
node receiver/receiver.mjs > "$LOG_DIR/stdout.txt" 2>&1 &
echo $! > ".raw/receiver.pid"; sleep 1; cat .raw/receiver.pid
