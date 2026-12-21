#!/bin/bash
# run.sh <name> <program> [args...]: 5 timed starts to the first window, then one idle run measured.
B="$(cd "$(dirname "$0")" && pwd)"
name=$1; shift
tree() { local all=$1 n; for n in $(pgrep -P "$1"); do all="$all $(tree "$n")"; done; echo "$all"; }
stop() { local f; f=$(tree "$1"); kill $f 2>/dev/null; sleep 2; kill -9 $f 2>/dev/null; }
for i in 1 2 3 4 5; do
  out=$("$B/winwait" 30 "$@"); pid=$(echo "$out" | awk '/^pid/{print $2}'); echo "$name start $i: $(echo "$out" | tail -1)"; stop "$pid"; sleep 8
done
out=$("$B/winwait" 30 "$@"); pid=$(echo "$out" | awk '/^pid/{print $2}'); sleep 15
f=$(tree "$pid"); t0=$(ps -o time= -p $(echo $f | tr ' ' ',') | awk -F'[:.]' '{s+=$1*60+$2+$3/100} END{print s}')
sleep 20
f=$(tree "$pid"); t1=$(ps -o time= -p $(echo $f | tr ' ' ',') | awk -F'[:.]' '{s+=$1*60+$2+$3/100} END{print s}')
rss=$(ps -o rss= -p $(echo $f | tr ' ' ',') | awk '{s+=$1} END{printf "%.0f", s/1024}')
echo "$name idle: processes $(echo $f | wc -w | tr -d ' '), memory ${rss} MB, CPU $(echo "$t0 $t1" | awk '{printf "%.2f", ($2-$1)/20*100}') % of one core, CPU time after 35 s ${t1} s"
stop "$pid"
