#!/usr/bin/env bash
# E0.3 / ES1 one-command run on Linux (for an optional Orion reference run of the spike).
# Same fixed schedule and binary as run.ps1.
#
#   bash docs/measurements/E0.3/run.sh [label]
set -euo pipefail

REPS=10
COLD_START_RUNS=10
RSS_REPEATS=3

label="${1:-linux}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
mkdir -p "$here/results/runs"
results="$here/results/runs/$label-$(date +%Y%m%dT%H%M%S)"
mkdir "$results" || { echo "$results already exists; refusing to overwrite" >&2; exit 1; }

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$here/spike/target}"
bin="$CARGO_TARGET_DIR/release/spike_bench"

start_ns="$(date +%s%N)"
(cd "$here/spike" && cargo build --locked --release --bin spike_bench)
end_ns="$(date +%s%N)"
build_s="$(awk -v a="$start_ns" -v b="$end_ns" 'BEGIN { printf "%.3f", (b-a)/1e9 }')"

sha256sum "$bin" > "$results/binary-$label.sha256"
bin_bytes="$(stat -c %s "$bin")"
printf '{"release_build_seconds":%s,"binary_bytes":%s}\n' "$build_s" "$bin_bytes" > "$results/build-$label.json"

snapshot() {
  echo "timestamp: $(date -Is)"
  echo "kernel: $(uname -srmo)"
  [ -r /etc/os-release ] && echo "os: $(. /etc/os-release && echo "$PRETTY_NAME")"
  echo "cpu: $(uname -m), $(nproc) logical threads"
  echo "governor: $(cat /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor 2>/dev/null | sort | uniq -c | tr -s ' ' | tr '\n' ';')"
  for s in /sys/class/power_supply/*; do
    [ -r "$s/type" ] || continue
    echo "power_supply $(basename "$s"): type=$(cat "$s/type") online=$(cat "$s/online" 2>/dev/null || echo -) status=$(cat "$s/status" 2>/dev/null || echo -)"
  done
  echo "power_profile: $(powerprofilesctl get 2>/dev/null || echo unknown)"
  echo "memory: $(free -m | awk '/^Mem:/ {print "total_mb="$2" free_mb="$4}')"
  echo "load: $(cat /proc/loadavg)"
  echo "top_cpu_processes (name = first 8 hex digits of SHA-256(name)):"
  ps -eo comm=,pcpu=,rss= --sort=-pcpu | head -8 | while read -r c p r; do
    echo "  proc-$(printf '%s' "$c" | sha256sum | cut -c1-8) pcpu=$p rss_kb=$r"
  done
  echo "rustc: $(rustc --version)"
}

snapshot > "$results/conditions-before-$label.txt"

work="$CARGO_TARGET_DIR/e03-work"
cwasm="$work/cwasm"
rm -rf "$work"
"$bin" prepare-cache --cwasm-dir "$cwasm" --count 5 > "$results/prepare-cache-$label.json"
"$bin" bench --out "$results" --work "$work" --reps "$REPS" | tee "$results/timings-$label.txt"

for ((i=0; i<COLD_START_RUNS; i++)); do
  "$bin" cold-start --cwasm "$cwasm/plugin-0.cwasm" >> "$results/cold-start-$label.jsonl"
done

for n in 0 1 5; do
  for ((r=0; r<RSS_REPEATS; r++)); do
    "$bin" rss-probe --cwasm-dir "$cwasm" --instances "$n" >> "$results/rss-probes-$label.jsonl"
  done
done

snapshot > "$results/conditions-after-$label.txt"
echo "E0.3 campaign complete: $results"
