#!/usr/bin/env bash
# One-command U4.7 reference campaign (Milestone U4 gate: UB2 popovers and dialogs, UB3
# instrument-drag and resize, with the UTC-instrument, UTC-small, UINV12 and UTC-scale tests)
# for the Orion reference laptop, following canvas-plan.md section 2.1:
#   - Orion (Linux, Wayland), AC power, `performance` governor, other user apps closed
#   - native eDP-1 1920x1080 @ 60 Hz at 100% (1920x1080) and 125% (1536x864), fullscreen
#   - 10 interleaved, rotating repetitions over the frozen 4-case list at each scale
#   - binary built once from a clean checkout and hashed before and after
#   - planned order written before the first timed run; before/after condition snapshots per run
#
# Usage (from repository root, in a local Wayland session on Orion):
#   bash docs/measurements/U4.7/run.sh --check   # preflight only; writes nothing
#   bash docs/measurements/U4.7/run.sh           # full section 2.1 campaign (~25 min)
set -euo pipefail
cd "$(dirname "$0")/../../.."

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
check_power

[[ ${XDG_SESSION_TYPE:-} == wayland && -n ${WAYLAND_DISPLAY:-} ]] || fail 'requires the local Wayland session'
original_scale=$(kscreen-doctor --json | python3 -B -c '
import json, sys
print(next(o["scale"] for o in json.load(sys.stdin)["outputs"] if o["name"] == "eDP-1"))')
[[ $original_scale =~ ^[0-9]+(\.[0-9]+)?$ ]] || fail 'invalid eDP-1 panel scale'

check_checkout_clean() {
    local dirty
    dirty=$(git status --porcelain -- . ':!docs/measurements/U4.7/attempt-*')
    [[ -z $dirty ]] || fail "working tree is not clean: ${dirty//$'\n'/; }"
}
check_checkout_clean

if (( check_only )); then
    printf 'Preflight ok (Orion, AC, performance governor, Wayland eDP-1 scale=%s, clean tree)\n' "$original_scale"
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

base=docs/measurements/U4.7
attempt=$(mktemp -d "$base/attempt-XXXXXXXX")
mkdir -p "$attempt/tmp"
export TMPDIR="$attempt/tmp"
complete=0
phase=Campaign
cleanup() {
    kscreen-doctor "output.eDP-1.scale.$original_scale" >/dev/null 2>&1 || true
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

# The headless tests the gate names, run before the timed cases so they cannot disturb them:
#   UTC-instrument and UTC-small (omnia-app lib), UINV12 and its focus tests (tests/focus.rs) and
#   UTC-scale, the scale-change test (tests/scale.rs; its window half is skipped on Linux).
# The shell goldens (UB8, small sizes, Home previews) render on Windows only and are not run here.
phase=Tests
OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --lib --locked -- utc_instrument utc_small \
    > "$attempt/utc-tests.txt" 2>&1 ||
    fail "UTC-instrument/UTC-small tests failed; see $attempt/utc-tests.txt"
OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --test focus --locked \
    > "$attempt/focus-tests.txt" 2>&1 ||
    fail "UINV12 focus tests failed; see $attempt/focus-tests.txt"
OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --test scale --locked \
    > "$attempt/scale-tests.txt" 2>&1 ||
    fail "UTC-scale tests failed; see $attempt/scale-tests.txt"
phase=Campaign

conditions() {
    date -Is
    for supply in "${supplies[@]}"; do
        [[ ! -r $supply/uevent ]] || cat "$supply/uevent"
    done
    cat "${governors[@]}"
    if command -v powerprofilesctl >/dev/null; then
        powerprofilesctl get || true
    else
        printf 'power profile: unavailable\n'
    fi
    cat /proc/loadavg
    ps -eo pid,ppid,comm,pcpu,args --sort=-pcpu
}

sha256sum "$bench_bin" > "$attempt/binary-before.sha256"
{
    uname -a
    lscpu
    free -h
    cat /sys/class/dmi/id/product_name 2>/dev/null || true
    cat /etc/os-release
    rustc -Vv
    cargo -V
    printf 'HEAD=%s\n' "$head_before"
    cat "$attempt/binary-before.sha256"
    git status --short -- . ':!docs/measurements/U4.7/attempt-*'
    sha256sum \
        crates/omnia-bench/Cargo.toml \
        crates/omnia-bench/src/ui.rs \
        crates/omnia-bench/src/start.rs \
        crates/omnia-bench/src/main.rs \
        docs/measurements/U4.7/run.sh \
        docs/measurements/U4.7/summarize.py
    if command -v vulkaninfo >/dev/null; then
        vulkaninfo --summary 2>/dev/null || true
    fi
} > "$attempt/machine.txt" 2>&1
conditions > "$attempt/conditions-before.txt"

# Frozen 4-case list (fixed before the first timed run). All four run with the `1k` sheet open,
# as UB2 ("while the 1k sheet is open") says.
cases=(popovers dialogs instrument-drag resize)
for scale in 100 125; do
    for rep in $(seq 1 10); do
        for slot in "${!cases[@]}"; do
            printf 's%s/rep%02d-%s\n' "$scale" "$rep" "${cases[$(((rep - 1 + slot) % ${#cases[@]}))]}"
        done
    done
done > "$attempt/planned-order.txt"
: > "$attempt/order.txt"

run_case() { # $1 = scale, $2 = size, $3 = tag, $4 = case
    local scale=$1 size=$2 tag=$3 name=$4 result=0
    local args
    check_power
    conditions > "$attempt/$tag.before.txt"
    printf '%s\n' "$tag" >> "$attempt/order.txt"
    case $name in
        popovers)        args=(ui --sheet 1k --script popovers --iterations 240 --warmup 12 --size "$size") ;;
        dialogs)         args=(ui --sheet 1k --script dialogs --iterations 120 --warmup 6 --size "$size") ;;
        instrument-drag) args=(ui --sheet 1k --script instrument-drag --iterations 600 --warmup 60 --size "$size") ;;
        resize)          args=(ui --sheet 1k --script resize --iterations 600 --warmup 60 --size "$size") ;;
        *) fail "unknown case: $name" ;;
    esac
    timeout --kill-after=5s 240s "$bench_bin" "${args[@]}" --json "$attempt/$tag.json" \
        > "$attempt/$tag.stdout.txt" 2> "$attempt/$tag.stderr.txt" || result=$?
    conditions > "$attempt/$tag.after.txt"
    check_power
    (( result == 0 )) || {
        printf 'Invocation failed (%s): %s; incomplete campaign\n' "$result" "$tag" >&2
        exit "$result"
    }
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
tar -czf "$attempt/raw-reports.tar.gz" -C "$attempt" s100 s125

if (( summary_exit == 0 )); then
    printf 'PASS\n' > "$attempt/status.txt"
else
    printf 'FAIL\n' > "$attempt/status.txt"
fi
complete=1

cat "$attempt/summary.txt"
printf 'Campaign retained in %s (status: %s)\n' "$attempt" "$(cat "$attempt/status.txt")"
exit "$summary_exit"
