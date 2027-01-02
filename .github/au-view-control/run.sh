#!/bin/bash
# Builds the control and runs its variants. Usage: run.sh <directory for the logs>
set -u
src=$(cd "$(dirname "$0")" && pwd)
mkdir -p "${1:?a directory for the logs}"
out=$(cd "$1" && pwd)

clang -fobjc-arc -Wall -mmacosx-version-min=13.0 -o "$out/probe" "$src/au_view_control.m" \
    -framework Cocoa -framework AudioToolbox -framework AVFoundation -framework CoreAudioKit \
    || exit 1

# a: as the documentation has it. b: one unit. c: as tutti-au and the server in the app do it.
a="--unit each --loop app --policy accessory --window shown --from main --observe no --read no --pause 0"
b="--unit one --loop app --policy accessory --window shown --from main --observe no --read no --pause 0"
c="--unit each --loop turned --policy none --window hidden --from callout --observe yes --read yes --pause 0"

"$out/probe" --name smoke --opens 1 --max 60 $a > "$out/smoke.log" 2>&1
status=$?
cat "$out/smoke.log"
if [ $status -ne 0 ] || ! grep -q '^instantiated: in_process=0' "$out/smoke.log"; then
    echo "the smoke run failed: status $status"
    exit 1
fi

is_log_taken=no

# The system log of the probe and of the processes hosting Audio Units around the first hang.
take_log() {
    local line pid t0 hosts predicate host start end
    [ "$is_log_taken" = no ] || return 0
    line=$(grep -h -m1 '^HANG ' "$@" | head -n 1)
    [ -n "$line" ] || return 0
    is_log_taken=yes
    pid=${line#* pid=}
    pid=${pid%% *}
    t0=${line#* t0=}
    t0=${t0%% *}
    t0=${t0%.*}
    hosts=${line##*hosts=}
    predicate="processID == $pid"
    for host in ${hosts//,/ }; do
        predicate="$predicate || processID == $host"
    done
    start=$(date -r $((t0 - 1)) '+%Y-%m-%d %H:%M:%S')
    end=$(date -r $((t0 + 4)) '+%Y-%m-%d %H:%M:%S')
    echo "######## system log for: $line"
    ps -o pid=,lstart=,command= -p "$pid,${hosts%,}" 2>/dev/null
    log show --info --debug --style compact --start "$start" --end "$end" \
        --predicate "$predicate" > "$out/system-log-full.txt" 2>&1
    echo "lines: $(wc -l < "$out/system-log-full.txt") (the whole of it is in system-log-full.txt)"
    head -n 200 "$out/system-log-full.txt" | cut -c1-400
    echo "######## end of the system log"
}

show() {
    grep -h -E '^(RUN|instantiated|HANG|RESULT|VERYLATE|NOUNIT|INVALIDATED|SUMMARY)' "$@"
}

# one <name> <arguments of the variant>: 200 opens in one process.
one() {
    local name=$1
    shift
    if [ "$SECONDS" -gt 1900 ]; then
        echo "SKIPPED $name-one: out of time"
        return
    fi
    echo "######## $name-one"
    "$out/probe" --name "$name-one" --opens 200 --max 240 "$@" > "$out/$name-one.log" 2>&1
    echo "EXIT $name-one $?"
    show "$out/$name-one.log"
    take_log "$out/$name-one.log"
}

# six <name> <arguments of the variant>: 6 processes at once, 60 opens each.
six() {
    local name=$1 i pids=""
    shift
    if [ "$SECONDS" -gt 1900 ]; then
        echo "SKIPPED $name-six: out of time"
        return
    fi
    echo "######## $name-six"
    for i in 1 2 3 4 5 6; do
        "$out/probe" --name "$name-six" --opens 60 --max 240 "$@" > "$out/$name-six-$i.log" 2>&1 &
        pids="$pids $!"
    done
    for i in $pids; do
        wait "$i"
        echo "EXIT $name-six $?"
    done
    show "$out/$name-six"-*.log
}

one a $a
six a $a
one c $c
six c $c
one b $b
six b $b
six a-pause $a --pause 200
six c-pause $c --pause 200
# c with one step taken back towards a, each: what matters if c alone fails. A later argument
# replaces an earlier one.
six c-accessory $c --policy accessory
six c-app-loop $c --loop app
six c-main-queue $c --from main
six c-no-observe $c --observe no
six c-no-read $c --read no
six c-shown $c --window shown

# If no single process hung, the first hang of any.
take_log "$out"/*-six-*.log

echo "######## totals"
cat "$out"/*-one.log "$out"/*-six-*.log 2>/dev/null | awk '
    $1 == "SUMMARY" {
        split($2, n, "="); name = n[2]
        if (!(name in seen)) { seen[name] = 1; order[++count] = name }
        for (i = 3; i <= NF; i++) {
            split($i, kv, "=")
            if (kv[1] == "end") { if (kv[2] != "done") cut_short[name]++ }
            else if (kv[1] != "pid") total[name, kv[1]] += kv[2]
        }
    }
    END {
        keys = "opens no_answer_in_2s first_never_in_5s first_late second_asked second_answered fresh_asked fresh_answered late_first_after_second late_first_before_second no_unit no_controller"
        split(keys, k, " ")
        for (j = 1; j <= count; j++) {
            name = order[j]; line = "TOTAL " name
            for (i = 1; i in k; i++) line = line " " k[i] "=" total[name, k[i]] + 0
            print line " processes_cut_short=" cut_short[name] + 0
        }
    }'
echo "seconds: $SECONDS"
