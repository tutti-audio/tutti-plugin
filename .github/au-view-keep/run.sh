#!/bin/bash
# Builds the control and runs it, and prints a table by question and way. At most six processes at
# once; under 25 minutes, as every process ends itself at its --max.
# Usage: run.sh <directory for the logs>
set -u
src=$(cd "$(dirname "$0")" && pwd)
mkdir -p "${1:?a directory for the logs}"
out=$(cd "$1" && pwd)

clang -fobjc-arc -Wall -mmacosx-version-min=13.0 -o "$out/probe" "$src/au_view_keep.m" \
    -framework Cocoa -framework AudioToolbox -framework AVFoundation -framework CoreAudioKit \
    -framework QuartzCore \
    || exit 1

"$out/probe" --name smoke --mode keep --count 1 --max 90 --directory "$out" > "$out/smoke.txt" 2>&1
status=$?
cat "$out/smoke.txt"
if [ $status -ne 0 ] || ! grep -q '^ROW q=1 keep: open ' "$out/smoke.txt"; then
    echo "the smoke run failed: status $status"
    exit 1
fi

# table <name> <logs>: each key and result with its count, and the median and largest time.
table() {
    echo "################ table: $1"
    shift
    grep -h '^ROW ' "$@" 2>/dev/null | sed 's/^ROW //' | LC_ALL=C sort -t'|' -k1,1 -k2,2n |
        awk -F'|' '
            function say() {
                if (n == 0) return
                if (t > 0) printf "%6d  %s   [ms: median %d, max %d]\n", n, key, times[int((t + 1) / 2)], times[t]
                else printf "%6d  %s\n", n, key
            }
            $1 != key { say(); key = $1; n = 0; t = 0 }
            { n++; if ($2 != "-" && $2 >= 0) times[++t] = $2 }
            END { say() }'
}

# at_once <processes> <phase> <mode> <count> <max seconds> <group>
at_once() {
    local processes=$1 phase=$2 mode=$3 count=$4 max=$5 group=$6 pids="" i pid
    echo "######## $phase (${SECONDS}s)"
    for ((i = 0; i < processes; i++)); do
        "$out/probe" --name "$phase-$i" --mode "$mode" --count "$count" --max "$max" \
            --group "$group" --variant "$i" --directory "$out" > "$out/$phase-$i.log" 2>&1 &
        pids="$pids $!"
    done
    for pid in $pids; do
        wait "$pid"
        echo "EXIT $phase $?"
    done
    grep -h -v '^ROW ' "$out/$phase"-*.log
    table "$phase" "$out/$phase"-*.log
}

# The longest each may take: 240 + 200 + 300 + 180 + 420 s, which is 22 minutes.
at_once 6 keep keep 6 240 six
at_once 6 first-six first 17 200 six
at_once 6 cure cure 5 300 six
at_once 6 reopen reopen 80 180 six
at_once 1 first-one first 100 420 one

table "all" "$out"/*.log
echo "seconds: $SECONDS"
