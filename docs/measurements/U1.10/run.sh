#!/usr/bin/env bash
# One-command U1.10 reference campaign (Milestone U1 gate: UB1 start, UB2 menus/panels,
# UB3 chrome-hover/resize, UB4 idle --shell, UB5 run --shell pan/zoom)
# for the Orion reference laptop, following canvas-plan.md section 2.1:
#   - Orion (Linux, Wayland), AC power, `performance` governor, other user apps closed
#   - native eDP-1 1920x1080 @ 60 Hz at 100% (1920x1080) and 125% (1536x864), fullscreen
#   - 10 interleaved, rotating repetitions over the frozen 9-case list at each scale
#   - binary built once from a clean checkout and hashed before and after
#   - planned order written before the first timed run; before/after condition snapshots per run
#
# Usage (from repository root, in a local Wayland session on Orion):
#   bash docs/measurements/U1.10/run.sh --check   # preflight only; writes nothing
#   bash docs/measurements/U1.10/run.sh           # full section 2.1 campaign (~25 min)
set -euo pipefail
if [[ -d "${HOME:-}/.cargo/bin" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
unset RUSTUP_TOOLCHAIN RUSTC RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER \
    CARGO CARGO_BUILD_RUSTC CARGO_BUILD_RUSTC_WRAPPER CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER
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

for tool in date cat ps uname lscpu free rustc cargo sha256sum cmp git timeout python3 tar mktemp seq kscreen-doctor sleep grep; do
    command -v "$tool" >/dev/null || fail "missing tool: $tool"
done
[[ $(uname -s) == Linux ]] || fail 'requires Linux on Orion (only the reference machine certifies budgets)'
grep -q 'i5-7300U' /proc/cpuinfo || fail 'not Orion (expected reference CPU i5-7300U)'

pinned_channel=$(python3 -B -c '
import tomllib, sys
with open(sys.argv[1], "rb") as f:
    print(tomllib.load(f)["toolchain"]["channel"])
' rust-toolchain.toml 2>/dev/null) || fail 'failed to read rust-toolchain.toml'
rustc_version=$(rustc --version 2>/dev/null) || fail 'failed to run rustc --version'
[[ $rustc_version == "rustc $pinned_channel "* ]] ||
    fail "expected rustc $pinned_channel from rust-toolchain.toml, got '$rustc_version'"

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

baloo_state="not installed"
check_baloo() {
    if ps -eo comm= | grep -qE '^baloo_file_extr'; then
        fail "Baloo file indexer (baloo_file_extractor) is active; wait until idle or run 'balooctl6 suspend'"
    fi
    local baloo_cmd="" status baloo_rc=0
    if command -v balooctl6 >/dev/null; then
        baloo_cmd=balooctl6
    elif command -v balooctl >/dev/null; then
        baloo_cmd=balooctl
    else
        return 0
    fi
    status=$(LC_ALL=C "$baloo_cmd" status 2>&1) || baloo_rc=$?
    if grep -qE 'is (currently )?disabled|is not running|Indexer state: Suspended' <<< "$status"; then
        baloo_state=inactive
        return 0
    fi
    if (( baloo_rc != 0 )); then
        fail "failed to query $baloo_cmd status (exit $baloo_rc): ${status//$'\n'/; }"
    fi
    if grep -qx 'Baloo File Indexer is running' <<< "$status" &&
       grep -qx 'Indexer state: Idle' <<< "$status" &&
       grep -qx 'Files waiting for content indexing: 0' <<< "$status"; then
        baloo_state=idle
        return 0
    fi
    fail "$baloo_cmd is not idle/suspended (${status//$'\n'/; }); wait until Idle or run '$baloo_cmd suspend'"
}
check_baloo

[[ ${XDG_SESSION_TYPE:-} == wayland && -n ${WAYLAND_DISPLAY:-} ]] || fail 'requires the local Wayland session'
original_scale=$(kscreen-doctor --json | python3 -B -c '
import json, sys
outputs = json.load(sys.stdin).get("outputs", [])
edp = next((o for o in outputs if o.get("name") == "eDP-1"), None)
if edp is None or not edp.get("enabled"):
    raise SystemExit(1)
print(edp.get("scale", ""))') || fail 'eDP-1 panel missing or disabled'
[[ $original_scale =~ ^[0-9]+(\.[0-9]+)?$ ]] || fail 'invalid eDP-1 panel scale'

check_checkout_clean() {
    local dirty
    dirty=$(git status --porcelain -- . ':!docs/measurements/U1.10/attempt-*')
    [[ -z $dirty ]] || fail "working tree is not clean: ${dirty//$'\n'/; }"
}
check_checkout_clean

if (( check_only )); then
    printf 'Preflight ok (Orion, rustc=%s, AC, performance governor, baloo=%s, Wayland eDP-1 scale=%s, clean tree)\n' \
        "$pinned_channel" "$baloo_state" "$original_scale"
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

base=docs/measurements/U1.10
attempt=$(mktemp -d "$base/attempt-XXXXXXXX")
tmp_root=$(mktemp -d "${TMPDIR:-/tmp}/omnia-u1-10-tmp.XXXXXXXX")
export TMPDIR="$tmp_root"
complete=0
phase=Campaign
cleanup() {
    kscreen-doctor "output.eDP-1.scale.$original_scale" >/dev/null 2>&1 || true
    rm -rf "$tmp_root" >/dev/null 2>&1 || true
    if (( complete == 0 )); then
        printf 'INCOMPLETE\n' > "$attempt/status.txt"
        printf 'Campaign incomplete; retained in %s\n' "$attempt" >&2
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf 'INCOMPLETE\n' > "$attempt/status.txt"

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
        printf 'baloo:\n'
        LC_ALL=C balooctl6 status 2>&1 || true
    elif command -v balooctl >/dev/null; then
        printf 'baloo:\n'
        LC_ALL=C balooctl status 2>&1 || true
    fi
    cat /proc/loadavg
    ps -eo pid,ppid,comm,pcpu,comm --sort=-pcpu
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
    git status --short -- . ':!docs/measurements/U1.10/attempt-*'
    sha256sum \
        crates/omnia-bench/Cargo.toml \
        crates/omnia-bench/src/ui.rs \
        crates/omnia-bench/src/start.rs \
        crates/omnia-bench/src/main.rs \
        docs/measurements/U1.10/run.sh \
        docs/measurements/U1.10/summarize.py
    if command -v vulkaninfo >/dev/null; then
        vulkaninfo --summary 2>/dev/null || true
    fi
} > "$attempt/machine.txt" 2>&1
conditions > "$attempt/conditions-before.txt"

# Frozen 9-case list (fixed before the first timed run).
cases=(start start-shell menus panels chrome-hover resize idle-shell pan-shell zoom-shell)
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
        start)        args=(start --sheet empty --runs 5 --size "$size") ;;
        start-shell)  args=(start --shell --sheet empty --runs 5 --size "$size") ;;
        menus)        args=(ui --sheet empty --script menus --iterations 180 --warmup 18 --size "$size") ;;
        panels)       args=(ui --sheet empty --script panels --iterations 60 --warmup 6 --size "$size") ;;
        chrome-hover) args=(ui --sheet empty --script chrome-hover --iterations 600 --warmup 60 --size "$size") ;;
        resize)       args=(ui --sheet empty --script resize --iterations 600 --warmup 60 --size "$size") ;;
        idle-shell)   args=(idle --shell --sheet empty --seconds 10 --settle-ms 1000 --size "$size") ;;
        pan-shell)    args=(run --shell --sheet empty --script pan --frames 600 --warmup 60 --size "$size") ;;
        zoom-shell)   args=(run --shell --sheet empty --script zoom --frames 600 --warmup 60 --size "$size") ;;
        *) fail "unknown case: $name" ;;
    esac
    timeout --kill-after=5s 180s "$bench_bin" "${args[@]}" --json "$attempt/$tag.json" \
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
