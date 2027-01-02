#!/bin/bash
# Builds the third control and runs it. Usage: run.sh <directory for the logs and pictures>
set -u
src=$(cd "$(dirname "$0")" && pwd)
mkdir -p "${1:?a directory for the logs}"
out=$(cd "$1" && pwd)

clang -fobjc-arc -Wall -mmacosx-version-min=13.0 -o "$out/probe" "$src/au_view_shell.m" \
    -framework Cocoa -framework AudioToolbox -framework AVFoundation -framework CoreAudioKit \
    -framework QuartzCore \
    || exit 1

"$out/probe" --name smoke --opens 2 --max 60 --directory "$out" > "$out/smoke.log" 2>&1
status=$?
cat "$out/smoke.log"
if [ $status -ne 0 ] || ! grep -q '^SUMMARY name=smoke mode=' "$out/smoke.log"; then
    echo "the smoke run failed: status $status"
    exit 1
fi

# six <mode>: six processes at once, 60 opens each.
six() {
    local mode=$1 pids="" i pid
    echo "######## $mode"
    for i in 0 1 2 3 4 5; do
        "$out/probe" --name "$mode-$i" --mode "$mode" --opens 60 --variant "$i" --max 360 \
            --directory "$out" > "$out/$mode-$i.log" 2>&1 &
        pids="$pids $!"
    done
    for pid in $pids; do
        wait "$pid"
        echo "EXIT $mode $?"
    done
    cat "$out/$mode"-*.log
}

six fresh
six single

echo "######## summaries"
grep -h '^SUMMARY' "$out"/*.log
echo "seconds: $SECONDS"
