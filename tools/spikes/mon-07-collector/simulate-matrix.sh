#!/usr/bin/env bash
# Runs the schema comparison under WSL Ubuntu-24.04 (not on the measured host).
# Usage: simulate-matrix.sh SERIES SPARSE DAYS LABEL "schema:page[:rollcols] ..."
# Appends RESULT lines to out/sim-LABEL.log. Databases live in WSL /tmp and are removed after each case.
set -u
cd "$(dirname "$0")"
B=${BIN:-/mnt/d/LAIN-LAIN/code/senvakara/tools/spikes/mon-07-collector/out/collector-v2}
SERIES=$1; SPARSE=$2; DAYS=$3; LABEL=$4; CASES=$5
for c in $CASES; do
  IFS=: read -r s p cols <<<"$c"; cols=${cols:-3}
  echo "start $c $(date -u +%T)" >> out/sim-$LABEL.log
  MSYS_NO_PATHCONV=1 wsl -d Ubuntu-24.04 -- $B simulate --db /tmp/mon07-sim-$LABEL-$s-$p-$cols.db --schema $s --page-size $p --roll-cols $cols --series $SERIES --sparse $SPARSE --days $DAYS >> out/sim-$LABEL.log 2>&1
  MSYS_NO_PATHCONV=1 wsl -d Ubuntu-24.04 -- bash -c "rm -f /tmp/mon07-sim-$LABEL-$s-$p-$cols.db*"
done
echo done >> out/sim-$LABEL.log
