#!/bin/bash
# cli.sh <name> <program> [args...]: 10 runs, ms each.
name=$1; shift; r=""
for i in $(seq 10); do a=$(perl -MTime::HiRes=time -e 'print time'); "$@" >/dev/null 2>&1; b=$(perl -MTime::HiRes=time -e 'print time'); r="$r $(echo "$a $b" | awk '{printf "%.0f", ($2-$1)*1000}')"; done
echo "$name:$r ms"
