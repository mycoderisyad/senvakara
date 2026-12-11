#!/usr/bin/env bash
# Runs the threads and tokio (current-thread) variants side by side in WSL for SECS seconds
# (default 600) and prints the collector report of each. Relative comparison only: WSL is not the 1 vCPU host.
set -u
cd "$(dirname "$0")"
SECS=${1:-600}
O=/mnt/d/LAIN-LAIN/code/senvakara/tools/spikes/mon-07-collector/out
STAMP=$(date +%s)
for v in threads tokio; do
  bin=$O/collector-x86_64; [ $v = tokio ] && bin=$O/collector-x86_64-tokio
  MSYS_NO_PATHCONV=1 wsl -d Ubuntu-24.04 -- bash -c "timeout $SECS $bin run --dir /tmp/mon07-rt-$v-$STAMP --runtime $v" &
done
wait
for v in threads tokio; do
  echo "--- $v"
  MSYS_NO_PATHCONV=1 wsl -d Ubuntu-24.04 -- $O/collector-x86_64 report --dir /tmp/mon07-rt-$v-$STAMP | grep -E "series_in_last_tick|collector_rss|journal_child_rss|collector_cpu|tick_us|selfcost_samples"
done
