#!/bin/bash
# Builds the second control and runs it. Usage: run.sh <directory for the logs and pictures>
set -u
src=$(cd "$(dirname "$0")" && pwd)
mkdir -p "${1:?a directory for the logs}"
out=$(cd "$1" && pwd)

clang -fobjc-arc -Wall -mmacosx-version-min=13.0 -o "$out/probe" "$src/au_view_look.m" \
    -framework Cocoa -framework AudioToolbox -framework AVFoundation -framework CoreAudioKit \
    -framework QuartzCore \
    || exit 1

"$out/probe" --name smoke --opens 1 --max 60 --directory "$out" > "$out/smoke.log" 2>&1
status=$?
cat "$out/smoke.log"
if [ $status -ne 0 ] || ! grep -q '^SUMMARY name=smoke hangs=' "$out/smoke.log"; then
    echo "the smoke run failed: status $status"
    exit 1
fi

# run <name> <seconds> <arguments>
run() {
    local name=$1 seconds=$2
    shift 2
    echo "######## $name"
    "$out/probe" --name "$name" --max "$seconds" --directory "$out" "$@" > "$out/$name.log" 2>&1
    echo "EXIT $name $?"
    cat "$out/$name.log"
}

run look 420 --mode look --opens 500 --hangs 12
run look-ours 300 --mode look --opens 400 --hangs 8 --ours yes
run early 240 --mode early --opens 200

# Six at once, for the load under which an early request may find the first still on its way.
echo "######## early-six"
pids=""
for i in 1 2 3 4 5 6; do
    "$out/probe" --name "early-six-$i" --mode early --opens 80 --max 300 --directory "$out" \
        > "$out/early-six-$i.log" 2>&1 &
    pids="$pids $!"
done
for pid in $pids; do
    wait "$pid"
    echo "EXIT early-six $?"
done
cat "$out"/early-six-*.log

echo "######## summaries"
grep -h -E '^(BASE|SUMMARY)' "$out"/*.log
echo "seconds: $SECONDS"
