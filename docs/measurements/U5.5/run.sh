#!/usr/bin/env bash
# One-command U5.5 reference campaign (T7.3 animated InstrumentStub hosted inside U4.1's
# FloatingFrame / InstrumentLayer inside the full Shell + Workspace at 60 Hz: stationary 1k
# isolation plus 10k sheet pan with live animated instrument)
# for the Orion reference laptop, following canvas-plan.md section 2.1:
#   - Orion (Linux, Wayland), AC power, `performance` governor, Baloo idle/suspended/disabled
#   - native eDP-1 1920x1080 @ 60 Hz at 100% (1920x1080) and 125% (1536x864), fullscreen
#   - 10 interleaved repetitions over the frozen case list at each scale
#   - binary built once from a clean checkout and hashed before and after
#   - planned order written before the first timed run; before/after condition snapshots per run
#
# Usage (from repository root, in a local Wayland session on Orion):
#   bash docs/measurements/U5.5/run.sh --check   # preflight only; writes nothing
#   bash docs/measurements/U5.5/run.sh           # full section 2.1 campaign (~6 min)
set -euo pipefail
cd "$(dirname "$0")/../../.."

if [[ -d "${HOME:-}/.cargo/bin" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

check_only=0
for arg in "$@"; do
    case $arg in
        --check) check_only=1 ;;
        *) printf 'usage: %s [--check]\n' "$0" >&2; exit 2 ;;
    esac
done

phase=Preflight
fail() { printf '%s refused: %s\n' "$phase" "$*" >&2; exit 1; }

for tool in date cat ps uname lscpu free rustc cargo sha256sum git timeout python3 tar mktemp seq kscreen-doctor sleep; do
    command -v "$tool" >/dev/null || fail "missing tool: $tool"
done
[[ $(uname -s) == Linux ]] || fail 'requires Linux on Orion (only the reference machine certifies budgets)'
grep -q 'i5-7300U' /proc/cpuinfo || fail 'not Orion (expected reference CPU i5-7300U)'

pinned_channel=$(python3 -B -c '
import tomllib, sys
with open(sys.argv[1], "rb") as f:
    print(tomllib.load(f)["toolchain"]["channel"])
' rust-toolchain.toml 2>/dev/null || true)
rustc_v=$(rustc --version 2>/dev/null || true)
if [[ -n ${RUSTC-} || -n ${CARGO_BUILD_RUSTC-} ]]; then
    fail 'unset RUSTC and CARGO_BUILD_RUSTC so Cargo uses the pinned rustc'
fi
if [[ -n $pinned_channel && $rustc_v != "rustc $pinned_channel "* ]]; then
    fail "expected rustc $pinned_channel from rust-toolchain.toml, got '$rustc_v'"
fi

shopt -s nullglob
supplies=(/sys/class/power_supply/*)
governors=(/sys/devices/system/cpu/cpu*/cpufreq/scaling_governor)

check_power() {
    local supply ac=0 governor
    for supply in "${supplies[@]}"; do
        if [[ -r $supply/type && -r $supply/online ]] &&
           [[ $(cat "$supply/type") == Mains && $(cat "$supply/online") == 1 ]]; then
            ac=1
        fi
    done
    (( ac == 1 )) || fail 'AC power could not be verified'
    (( ${#governors[@]} > 0 )) || fail 'CPU governor files unavailable'
    for governor in "${governors[@]}"; do
        [[ $(cat "$governor") == performance ]] || fail "performance governor required: $governor"
    done
}

check_baloo() {
    local active_extr
    active_extr=$(ps -eo comm= | awk '$1 == "baloo_file_extr" { print $1 }' || true)
    [[ -z $active_extr ]] || fail 'Baloo content extractor (baloo_file_extr) is running'
    if command -v balooctl6 >/dev/null; then
        local status baloo_rc=0
        status=$(LC_ALL=C balooctl6 status 2>&1) || baloo_rc=$?
        if grep -q -E 'is (currently )?disabled|is not running' <<< "$status"; then
            return 0
        fi
        if grep -q -x 'Indexer state: Suspended' <<< "$status"; then
            return 0
        fi
        if (( baloo_rc != 0 )); then
            fail "balooctl6 status failed (exit $baloo_rc): ${status//$'\n'/; }"
        fi
        if ! grep -q -x 'Baloo File Indexer is running' <<< "$status" \
            || ! grep -q -x 'Indexer state: Idle' <<< "$status" \
            || ! grep -q -x 'Files waiting for content indexing: 0' <<< "$status"; then
            fail "Baloo indexer is active (wait for idle or run balooctl6 suspend): ${status//$'\n'/; }"
        fi
    fi
}

check_power
check_baloo

read_edp_scale() {
    kscreen-doctor --json | python3 -B -c '
import json, sys
outputs = json.load(sys.stdin).get("outputs", [])
edp = next((o for o in outputs if o.get("name") == "eDP-1"), None)
if edp is None or not edp.get("enabled"):
    raise SystemExit(1)
print(edp.get("scale", ""))'
}

scale_matches() {
    python3 -B -c '
import math, sys
a, b = float(sys.argv[1]), float(sys.argv[2])
raise SystemExit(0 if math.isfinite(a) and math.isfinite(b) and abs(a - b) < 1e-4 else 1)' "$1" "$2"
}

[[ ${XDG_SESSION_TYPE:-} == wayland && -n ${WAYLAND_DISPLAY:-} ]] || fail 'requires the local Wayland session'
original_scale=$(read_edp_scale) || fail 'eDP-1 panel missing or disabled'
[[ $original_scale =~ ^[0-9]+(\.[0-9]+)?$ ]] || fail 'invalid eDP-1 panel scale'

check_checkout_clean() {
    local dirty
    dirty=$(git status --porcelain -- . ':!docs/measurements/U5.5/attempt-*')
    [[ -z $dirty ]] || fail "working tree is not clean: ${dirty//$'\n'/; }"
}
check_checkout_clean

if (( check_only )); then
    printf 'Preflight ok (Orion, AC, performance governor, Baloo clean, Wayland eDP-1 scale=%s, clean tree)\n' "$original_scale"
    exit 0
fi

head_before=$(git rev-parse HEAD)
verify_frozen() {
    [[ $head_before == "$(git rev-parse HEAD)" ]] || fail "git HEAD changed during $1"
    check_checkout_clean
}

extract_exe() { # $1 = target name, reads cargo json on stdin
    python3 -B -c '
import json, sys
want = sys.argv[1]
paths = []
for line in sys.stdin:
    line = line.strip()
    if not line.startswith("{"):
        continue
    msg = json.loads(line)
    if msg.get("reason") == "compiler-artifact" and msg.get("target", {}).get("name") == want:
        if msg.get("executable"):
            paths.append(msg["executable"])
if len(paths) != 1:
    raise SystemExit(f"expected 1 {want} executable, got {paths}")
print(paths[0])
' "$1"
}

phase=Build
bench_json=$(cargo build --release -p omnia-bench --locked --offline --message-format=json 2>/dev/null) ||
bench_json=$(cargo build --release -p omnia-bench --locked --message-format=json) ||
    fail 'failed to build omnia-bench binary'
verify_frozen 'omnia-bench build'
bench_bin=$(printf '%s\n' "$bench_json" | extract_exe omnia-bench)
[[ -x $bench_bin ]] || fail "built binary is not executable: $bench_bin"

base=docs/measurements/U5.5
attempt=$(mktemp -d "$base/attempt-XXXXXXXX")
mkdir -p "$attempt/tmp"
export TMPDIR="$attempt/tmp"
complete=0
phase=Campaign
cleanup() {
    local restore_rc=0 restored_scale=""
    kscreen-doctor "output.eDP-1.scale.$original_scale" >/dev/null 2>&1 || restore_rc=$?
    sleep 1
    restored_scale=$(read_edp_scale 2>/dev/null || true)
    if (( restore_rc != 0 )) || [[ -z $restored_scale ]] || ! scale_matches "$restored_scale" "$original_scale"; then
        printf 'WARNING: failed to restore eDP-1 scale to %s (exit=%s, observed=%s); reset Display Scale manually\n' \
            "$original_scale" "$restore_rc" "${restored_scale:-unknown}" >&2
    fi
    rm -rf "$attempt/tmp" >/dev/null 2>&1 || true
    if (( complete == 0 )); then
        printf 'INCOMPLETE\n' > "$attempt/status.txt"
        printf 'Campaign incomplete; retained in %s\n' "$attempt" >&2
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf 'INCOMPLETE\n' > "$attempt/status.txt"

# Headless U5.5 checks in omnia-app and omnia-bench, run before timed cases so they cannot
# disturb the timed measurement window.
phase=Tests
OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --lib --locked -- u5_5_ \
    > "$attempt/u55-app-tests.txt" 2>&1 ||
    fail "U5.5 app headless tests failed; see $attempt/u55-app-tests.txt"
OMNIA_HEADLESS_CI=1 cargo test -p omnia-bench --features headless --lib --locked -- instrument_anim \
    > "$attempt/u55-bench-tests.txt" 2>&1 ||
    fail "U5.5 bench headless tests failed; see $attempt/u55-bench-tests.txt"
phase=Campaign

conditions() {
    date -Is
    for supply in "${supplies[@]}"; do
        [[ ! -r $supply/uevent ]] || grep -v '^POWER_SUPPLY_SERIAL_NUMBER=' "$supply/uevent" || true
    done
    cat "${governors[@]}"
    if command -v powerprofilesctl >/dev/null; then
        powerprofilesctl get || true
    else
        printf 'power profile: unavailable\n'
    fi
    if command -v balooctl6 >/dev/null; then
        LC_ALL=C balooctl6 status 2>&1 || true
    fi
    cat /proc/loadavg
    ps -eo pid,ppid,comm,pcpu --sort=-pcpu
}

sha256sum "$bench_bin" > "$attempt/binary-before.sha256"
{
    uname -srm
    lscpu
    free -h
    cat /sys/class/dmi/id/product_name 2>/dev/null || true
    cat /etc/os-release
    rustc -Vv
    cargo -V
    printf 'HEAD=%s\n' "$head_before"
    cat "$attempt/binary-before.sha256"
    git status --short -- . ':!docs/measurements/U5.5/attempt-*'
    sha256sum \
        crates/omnia-bench/Cargo.toml \
        crates/omnia-bench/src/instrument_anim.rs \
        crates/omnia-bench/src/ui.rs \
        crates/omnia-bench/src/main.rs \
        docs/measurements/U5.5/run.sh \
        docs/measurements/U5.5/summarize.py
    if command -v vulkaninfo >/dev/null; then
        vulkaninfo --summary 2>/dev/null || true
    fi
} > "$attempt/machine.txt" 2>&1
conditions > "$attempt/conditions-before.txt"

# Frozen case list (fixed before the first timed run):
#   - instrument-anim: stationary 1k sheet isolation with 60 Hz InstrumentStub inside FloatingFrame
#   - pan-10k-inst60: full-shell 10k sheet pan with live 60 Hz InstrumentStub inside FloatingFrame
cases=(instrument-anim pan-10k-inst60)
for scale in 100 125; do
    for rep in $(seq 1 10); do
        for slot in "${!cases[@]}"; do
            printf 's%s/rep%02d-%s\n' "$scale" "$rep" "${cases[$(((rep - 1 + slot) % ${#cases[@]}))]}"
        done
    done
done > "$attempt/planned-order.txt"
: > "$attempt/order.txt"

verify_trace_present() { # $1 = json report path, $2 = case tag
    python3 -B -c '
import json, sys
path, tag = sys.argv[1], sys.argv[2]
with open(path, encoding="utf-8") as f:
    report = json.load(f)
cfg = report.get("config") or {}
trace = report.get("diagnostic_trace")
if cfg.get("diagnostic_trace") is not True or not isinstance(trace, dict):
    raise SystemExit(f"{tag}: missing diagnostic_trace in {path}")
events = trace.get("events")
fg = trace.get("foreground")
if not isinstance(events, list) or len(events) == 0:
    raise SystemExit(f"{tag}: empty or missing diagnostic_trace.events in {path}")
if not isinstance(fg, list):
    raise SystemExit(f"{tag}: missing diagnostic_trace.foreground in {path}")
journal_lost = trace.get("journal_lost")
if journal_lost != 0:
    raise SystemExit(f"{tag}: diagnostic_trace.journal_lost={journal_lost!r} in {path}")
' "$1" "$2" || fail "diagnostic trace missing or incomplete for $2"
}

run_case() { # $1 = scale, $2 = size, $3 = tag, $4 = case
    local scale=$1 size=$2 tag=$3 name=$4 result=0
    local args
    check_power
    check_baloo
    conditions > "$attempt/$tag.before.txt"
    printf '%s\n' "$tag" >> "$attempt/order.txt"
    case $name in
        instrument-anim)
            args=(ui --sheet 1k --script instrument-anim --iterations 600 --warmup 60 --size "$size") ;;
        pan-10k-inst60)
            args=(run --shell --sheet 10k --script pan --instrument --instrument-hz 60 --frames 600 --warmup 60 --size "$size") ;;
        *) fail "unknown case: $name" ;;
    esac
    OMNIA_BENCH_TRACE=1 timeout --kill-after=5s 240s "$bench_bin" "${args[@]}" --json "$attempt/$tag.json" \
        > "$attempt/$tag.stdout.txt" 2> "$attempt/$tag.stderr.txt" || result=$?
    conditions > "$attempt/$tag.after.txt"
    check_power
    check_baloo
    (( result == 0 )) || {
        printf 'Invocation failed (%s): %s; incomplete campaign\n' "$result" "$tag" >&2
        exit "$result"
    }
    verify_trace_present "$attempt/$tag.json" "$tag"
}

export OMNIA_BENCH_FULLSCREEN=1
for scale in 100 125; do
    if [[ $scale == 100 ]]; then
        factor=1
        size=1920x1080
    else
        factor=1.25
        size=1536x864
    fi
    kscreen-doctor "output.eDP-1.scale.$factor"
    sleep 3
    actual_scale=$(read_edp_scale) || fail "failed to read back eDP-1 scale after setting $factor"
    scale_matches "$actual_scale" "$factor" || fail "eDP-1 scale did not apply (expected $factor, got $actual_scale)"
    mkdir -p "$attempt/s$scale"
    for rep in $(seq 1 10); do
        for slot in "${!cases[@]}"; do
            name=${cases[$(((rep - 1 + slot) % ${#cases[@]}))]}
            tag=$(printf 's%s/rep%02d-%s' "$scale" "$rep" "$name")
            run_case "$scale" "$size" "$tag" "$name"
        done
    done
done

conditions > "$attempt/conditions-after.txt"
sha256sum "$bench_bin" > "$attempt/binary-after.sha256"
cmp -s "$attempt/binary-before.sha256" "$attempt/binary-after.sha256" || fail 'binary sha256 changed during campaign'
verify_frozen 'campaign'

summary_exit=0
PYTHONDONTWRITEBYTECODE=1 python3 -B "$base/summarize.py" "$attempt" > "$attempt/summary.txt" || summary_exit=$?
python3 -c '
import gzip, os, sys, tarfile
out, base, items = sys.argv[1], sys.argv[2], sys.argv[3:]
def _zero(ti):
    ti.uid = ti.gid = 0
    ti.uname = ti.gname = ""
    ti.mtime = 0
    return ti
with open(out, "wb") as raw_out, gzip.GzipFile(filename="", mode="wb", fileobj=raw_out, mtime=0) as gz_out:
    with tarfile.open(fileobj=gz_out, mode="w") as tf:
        for item in items:
            full = os.path.join(base, item)
            for root, dirs, files in sorted(os.walk(full)):
                dirs.sort()
                files.sort()
                rel = os.path.relpath(root, base)
                tf.add(root, arcname=rel, recursive=False, filter=_zero)
                for name in files:
                    p = os.path.join(root, name)
                    tf.add(p, arcname=os.path.relpath(p, base), recursive=False, filter=_zero)
' "$attempt/raw-reports.tar.gz" "$attempt" s100 s125

if (( summary_exit == 0 )); then
    printf 'PASS\n' > "$attempt/status.txt"
else
    printf 'FAIL\n' > "$attempt/status.txt"
fi
complete=1

cat "$attempt/summary.txt"
printf 'Campaign retained in %s (status: %s)\n' "$attempt" "$(cat "$attempt/status.txt")"
exit "$summary_exit"
