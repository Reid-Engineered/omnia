#!/bin/sh
# U8.3 campaign (canvas plan section 2.1, repetitions rule): ten passes over both cases, the
# case order rotating each pass, one process per run. Every run is kept.
# Usage: run.sh <bench binary> <new output directory>
set -eu
bin=$1
out=$2
mkdir "$out"

conditions() {
    date -u +%Y-%m-%dT%H:%M:%SZ
    uptime
    if [ "$(uname)" = Darwin ]; then
        sysctl -n machdep.cpu.brand_string
        sw_vers
        pmset -g batt | head -1
        pmset -g | grep -i powermode || true
        ps -Aco %cpu,comm -r | head -12
    else
        uname -sr
        grep -m1 'model name' /proc/cpuinfo
        cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor
        cat /sys/class/power_supply/A*/online
        ps -eo pcpu,comm --sort=-pcpu | head -12
    fi
}

pass=1
while [ "$pass" -le 10 ]; do
    if [ $((pass % 2)) -eq 1 ]; then cases="rename label"; else cases="label rename"; fi
    for name in $cases; do echo "$pass $name"; done
    pass=$((pass + 1))
done > "$out/order.txt"

conditions > "$out/before.txt"
while read -r pass name; do
    "$bin" "$name" "$out/$name-$pass.csv" < /dev/null >> "$out/runs.txt"
done < "$out/order.txt"
cat "$out/runs.txt"
conditions > "$out/after.txt"
