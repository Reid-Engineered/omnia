#!/usr/bin/env bash
# E0.3 / ES1 one-command run on Linux (for an optional Orion reference run of the spike).
# Same fixed schedule and binary as run.ps1.
#
#   bash docs/measurements/E0.3/run.sh [label] [out_dir]
#
# Always requires a brand-new, non-existent output directory (atomic `mkdir` without `-p`).
# Uses a private 0700 temp work directory and per-campaign 256-bit CSPRNG cache token, captures
# conditions-after and status-<label>.json even on failure/abort, and preserves failing exit codes.
set -euo pipefail

REPS=10
COLD_START_RUNS=10
RSS_REPEATS=3

label="${1:-linux}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ $# -ge 2 ] && [ -n "$2" ]; then
  results="$2"
else
  results="$here/results/runs/$label-$(date +%Y%m%dT%H%M%S)"
fi

mkdir -p "$(dirname "$results")"
mkdir "$results" || { echo "$results already exists; refusing to overwrite" >&2; exit 1; }

work="$(mktemp -d "${TMPDIR:-/tmp}/omnia-e03-work-XXXXXX")"
chmod 700 "$work"
cwasm="$work/cwasm"

OMNIA_E03_CACHE_TOKEN="$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')"
export OMNIA_E03_CACHE_TOKEN

started_measurements=0
completed=0
failure_reason=""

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
  echo "cargo-deny: $(cargo deny --version)"
}

on_exit() {
  local rc=$?
  set +e
  if [ "$started_measurements" -eq 1 ]; then
    snapshot > "$results/conditions-after-$label.txt" 2>/dev/null || true
  fi
  local st="incomplete"
  local reason="$failure_reason"
  if [ "$rc" -eq 0 ] && [ "$completed" -eq 1 ]; then
    st="complete"
    reason=""
  elif [ -z "$reason" ]; then
    reason="command exited with code $rc"
  fi
  printf '{"status":"%s","exit_code":%d,"reason":"%s","timestamp":"%s"}\n' \
    "$st" "$rc" "${reason//\"/\\\"}" "$(date -Is)" > "$results/status-$label.json"
  chmod -R u+w "$work" 2>/dev/null || true
  rm -rf "$work" 2>/dev/null || true
  exit "$rc"
}
trap on_exit EXIT

target_dir="${CARGO_TARGET_DIR:-$here/spike/target}"
export CARGO_TARGET_DIR="$target_dir"

start_ns="$(date +%s%N)"
(cd "$here/spike" && cargo build --locked --release --bin spike_bench)
end_ns="$(date +%s%N)"
build_s="$(awk -v a="$start_ns" -v b="$end_ns" 'BEGIN { printf "%.3f", (b-a)/1e9 }')"

bin="$(readlink -f "$target_dir/release/spike_bench")"
bin_hash="$(sha256sum "$bin" | awk '{print $1}')"
printf '%s  spike_bench\n' "$bin_hash" > "$results/binary-$label.sha256"
bin_bytes="$(stat -c %s "$bin")"
printf '{"release_build_seconds":%s,"binary_bytes":%s,"binary_sha256":"%s"}\n' \
  "$build_s" "$bin_bytes" "$bin_hash" > "$results/build-$label.json"

snapshot > "$results/conditions-before-$label.txt"
started_measurements=1

"$bin" prepare-cache --cwasm-dir "$cwasm" --count 5 > "$results/prepare-cache-$label.json"
"$bin" bench --out "$results" --work "$work" --reps "$REPS" | tee "$results/timings-$label.txt"

for ((i=0; i<COLD_START_RUNS; i++)); do
  "$bin" cold-start --cwasm-dir "$cwasm" --filename "plugin-0.cwasm" >> "$results/cold-start-$label.jsonl"
done

for n in 0 1 5; do
  for ((r=0; r<RSS_REPEATS; r++)); do
    "$bin" rss-probe --cwasm-dir "$cwasm" --instances "$n" >> "$results/rss-probes-$label.jsonl"
  done
done

after_hash="$(sha256sum "$bin" | awk '{print $1}')"
if [ "$after_hash" != "$bin_hash" ]; then
  failure_reason="pinned binary SHA-256 changed during campaign"
  exit 1
fi

completed=1
echo "E0.3 campaign complete: $results"
