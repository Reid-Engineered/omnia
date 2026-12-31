#!/usr/bin/env bash
# One-command U9.5 reference campaign (UB1: Home start with 20 recent entries, without and with
# three saved projects at the UK19 scan limits) for the Orion reference laptop, following
# canvas-plan.md section 2.1:
#   - Orion (Linux, Wayland), AC power, `performance` governor, Baloo idle/suspended/disabled
#   - native eDP-1 1920x1080 @ 60 Hz at 100% (1920x1080) and 125% (1536x864), fullscreen
#   - 10 interleaved, rotating repetitions over the frozen 2-case list at each scale
#   - binary built once from a clean checkout and hashed before and after
#   - planned order written before the first timed run; before/after condition snapshots per run
#
# Usage (from repository root, in a local Wayland session on Orion):
#   bash docs/measurements/U9.5/run.sh --check   # preflight only; writes nothing
#   kde-inhibit --power --screenSaver --colorCorrect --notifications bash docs/measurements/U9.5/run.sh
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

for tool in awk cut date cat cmp ps uname lscpu free grep rustc cargo sha256sum git timeout python3 tar mktemp seq kscreen-doctor sleep; do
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
baloo_state="not installed"
check_baloo() {
    local active_extr baloo_cmd="" status baloo_rc=0
    active_extr=$(ps -eo comm= | awk '$1 == "baloo_file_extr" { print $1 }' || true)
    [[ -z $active_extr ]] || fail 'Baloo content extractor (baloo_file_extr) is running'
    if command -v balooctl6 >/dev/null; then
        baloo_cmd=balooctl6
    elif command -v balooctl >/dev/null; then
        baloo_cmd=balooctl
    else
        return 0
    fi
    status=$(LC_ALL=C "$baloo_cmd" status 2>&1) || baloo_rc=$?
    if grep -q -E 'is (currently )?disabled|is not running|Indexer state: Suspended' <<< "$status"; then
        baloo_state=inactive
        return 0
    fi
    if (( baloo_rc != 0 )); then
        fail "failed to query $baloo_cmd status (exit $baloo_rc): ${status//$'\n'/; }"
    fi
    if ! grep -q -x 'Baloo File Indexer is running' <<< "$status" \
        || ! grep -q -x 'Indexer state: Idle' <<< "$status" \
        || ! grep -q -x 'Files waiting for content indexing: 0' <<< "$status"; then
        fail "$baloo_cmd is active (wait for idle or run '$baloo_cmd suspend'): ${status//$'\n'/; }"
    fi
    baloo_state=idle
}

check_power
check_baloo

# Prints "SCALE WIDTH HEIGHT HZ" of eDP-1, and fails unless it is the only enabled output: with a
# second one the window could open there, at that output's scale and refresh rate.
read_edp() {
    kscreen-doctor --json | python3 -B -c '
import json, sys
enabled = [o for o in json.load(sys.stdin).get("outputs", []) if o.get("enabled")]
if [o.get("name") for o in enabled] != ["eDP-1"]:
    raise SystemExit("enabled outputs: " + str([o.get("name") for o in enabled]))
edp = enabled[0]
mode = next(m for m in edp["modes"] if m["id"] == edp["currentModeId"])
print(edp["scale"], mode["size"]["width"], mode["size"]["height"], round(mode["refreshRate"]))'
}
read_edp_scale() { read_edp | cut -d" " -f1; }
check_panel() { # $1 = expected scale, empty for any
    local panel scale mode
    panel=$(read_edp) || fail 'eDP-1 must be the only enabled output'
    read -r scale mode <<< "$panel"
    [[ $mode == '1920 1080 60' ]] || fail "eDP-1 must run 1920x1080 at 60 Hz, got: $mode"
    [[ -z $1 ]] || scale_matches "$scale" "$1" || fail "eDP-1 scale is $scale, expected $1"
}

scale_matches() {
    python3 -B -c '
import math, sys
a, b = float(sys.argv[1]), float(sys.argv[2])
raise SystemExit(0 if math.isfinite(a) and math.isfinite(b) and abs(a - b) < 1e-4 else 1)' "$1" "$2"
}

[[ ${XDG_SESSION_TYPE:-} == wayland && -n ${WAYLAND_DISPLAY:-} ]] || fail 'requires the local Wayland session'
check_panel ''
original_scale=$(read_edp_scale)
[[ $original_scale =~ ^[0-9]+(\.[0-9]+)?$ ]] || fail 'invalid eDP-1 panel scale'

check_checkout_clean() {
    local dirty
    dirty=$(git status --porcelain -- . ':!docs/measurements/U9.5/attempt-*')
    [[ -z $dirty ]] || fail "working tree is not clean: ${dirty//$'\n'/; }"
}
check_checkout_clean

if (( check_only )); then
    printf 'Preflight ok (Orion, rustc=%s, AC, performance governor, baloo=%s, Wayland eDP-1 scale=%s, clean tree)\n' \
        "${pinned_channel:-unknown}" "$baloo_state" "$original_scale"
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

base=docs/measurements/U9.5
attempt=$(mktemp -d "$base/attempt-XXXXXXXX")
tmp_root=$(mktemp -d "${TMPDIR:-/tmp}/omnia-u9-5-tmp.XXXXXXXX")
export TMPDIR="$tmp_root"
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
    elif command -v balooctl >/dev/null; then
        LC_ALL=C balooctl status 2>&1 || true
    fi
    printf 'eDP-1 (only output) scale, width, height, Hz: %s\n' "$(read_edp)"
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
    git status --short -- . ':!docs/measurements/U9.5/attempt-*'
    sha256sum \
        crates/omnia-bench/Cargo.toml \
        crates/omnia-bench/src/harness.rs \
        crates/omnia-bench/src/ui.rs \
        crates/omnia-bench/src/start.rs \
        crates/omnia-bench/src/main.rs \
        docs/measurements/U9.5/run.sh \
        docs/measurements/U9.5/summarize.py
    if command -v vulkaninfo >/dev/null; then
        vulkaninfo --summary 2>/dev/null || true
    fi
} > "$attempt/machine.txt" 2>&1
conditions > "$attempt/conditions-before.txt"

# Frozen 2-case list (fixed before the first timed run).
cases=(start-home start-home-projects)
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
    check_baloo
    check_panel "$factor"
    conditions > "$attempt/$tag.before.txt"
    printf '%s\n' "$tag" >> "$attempt/order.txt"
    case $name in
        start-home)          args=(start --home --recent 20 --runs 5 --size "$size") ;;
        start-home-projects) args=(start --home --recent 20 --projects 3 --runs 5 --size "$size") ;;
        *) fail "unknown case: $name" ;;
    esac
    timeout --kill-after=5s 240s "$bench_bin" "${args[@]}" --json "$attempt/$tag.json" \
        > "$attempt/$tag.stdout.txt" 2> "$attempt/$tag.stderr.txt" || result=$?
    conditions > "$attempt/$tag.after.txt"
    check_power
    check_baloo
    check_panel "$factor"
    (( result == 0 )) || {
        printf 'Invocation failed (%s): %s; incomplete campaign\n' "$result" "$tag" >&2
        exit "$result"
    }
}

use_scale() { # $1 = 100 or 125; sets factor and size
    if [[ $1 == 100 ]]; then
        factor=1
        size=1920x1080
    else
        factor=1.25
        size=1536x864
    fi
    kscreen-doctor "output.eDP-1.scale.$factor"
    sleep 3
    check_panel "$factor"
}

export OMNIA_BENCH_FULLSCREEN=1
# One run per scale that no result uses, only to see that the window comes up as planned. If it
# does not, stop now rather than after the whole campaign.
phase=Probe
for scale in 100 125; do
    use_scale "$scale"
    probe=$attempt/probe-s$scale
    timeout --kill-after=5s 60s "$bench_bin" start --home --recent 20 --runs 1 --size "$size" \
        --json "$probe.json" > "$probe.txt" 2>&1 || fail "the probe at $scale% failed, see $probe.txt"
    PYTHONDONTWRITEBYTECODE=1 python3 -B "$base/summarize.py" --probe "s$scale" "$probe.json" \
        >> "$probe.txt" || fail "the window at $scale% is not as planned: $(tail -n 1 "$probe.txt")"
done
phase=Campaign

for scale in 100 125; do
    use_scale "$scale"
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
elif (( summary_exit != 1 )); then
    printf 'INCOMPLETE\n' > "$attempt/status.txt"
else
    printf 'FAIL\n' > "$attempt/status.txt"
fi
complete=1

cat "$attempt/summary.txt"
printf 'Campaign retained in %s (status: %s)\n' "$attempt" "$(cat "$attempt/status.txt")"
exit "$summary_exit"
