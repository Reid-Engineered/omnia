#!/usr/bin/env bash
# One-command U5.6 reference campaign (Final UI report, UB1-UB10 + UINV1-UINV14 + B3/B4/B5/B10
# with full shell on real 1k and 10k sheets with text) for the Orion reference laptop, following
# canvas-plan.md section 2.1:
#   - Orion (Linux, Wayland), AC power, `performance` governor, Baloo idle/suspended/disabled
#   - native eDP-1 1920x1080 @ 60 Hz at 100% (1920x1080) and 125% (1536x864), fullscreen
#   - 10 interleaved, rotating repetitions over the frozen 23-case list at each scale (460 runs)
#   - OMNIA_BENCH_TRACE=1 on all five `run --shell` motion cases for T1.6 B3/B4 attribution
#   - binary built once from a clean checkout and hashed before and after
#   - planned order written before the first timed run; before/after condition snapshots per run
#
# Usage (from repository root, in a local Wayland session on Orion):
#   bash docs/measurements/U5.6/run.sh --check   # preflight only; writes nothing
#   bash docs/measurements/U5.6/run.sh           # UINV/UTC tests + full section 2.1 campaign (~50 min)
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

for tool in date cat ps uname lscpu free rustc cargo sha256sum cmp git timeout python3 tar mktemp seq kscreen-doctor sleep grep awk; do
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
    if ps -eo comm= | awk '$1 == "baloo_file_extr" { found = 1 } END { exit !found }'; then
        fail "Baloo file indexer (baloo_file_extr) is active; wait until idle or run 'balooctl6 suspend'"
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
[[ $original_scale =~ ^[0-9]+(\.[0-9]+)?$ ]] || fail "unexpected eDP-1 scale: $original_scale"

dirty=$(git status --porcelain --untracked-files=no)
[[ -z $dirty ]] || fail 'working tree has uncommitted tracked changes'
untracked=$(git ls-files --others --exclude-standard -- crates Cargo.toml Cargo.lock docs/measurements/U5.6)
[[ -z $untracked ]] || fail 'untracked files under crates/, Cargo.*, or docs/measurements/U5.6'

if (( check_only )); then
    printf 'Preflight ok: Orion i5-7300U, %s, AC, performance governor, Baloo %s, Wayland eDP-1 scale=%s, clean tree\n' \
        "$rustc_version" "$baloo_state" "$original_scale"
    exit 0
fi

phase=Campaign
attempt=$(mktemp -d docs/measurements/U5.6/attempt-XXXXXXXX)
work_tmp="$attempt/tmp"
mkdir -p "$attempt/s100" "$attempt/s125" "$work_tmp"
export TMPDIR="$work_tmp"
printf 'INCOMPLETE\n' > "$attempt/status.txt"

scale_changed=0
restore_scale_if_needed() {
    if (( scale_changed )); then
        if kscreen-doctor "output.eDP-1.scale.$original_scale" >/dev/null 2>&1; then
            sleep 1
            local restored=""
            restored=$(read_edp_scale 2>/dev/null || true)
            if [[ -n $restored ]] && scale_matches "$restored" "$original_scale"; then
                scale_changed=0
                return 0
            fi
        fi
        printf 'WARNING: failed to confirm eDP-1 scale restoration to %s\n' "$original_scale" >&2
        return 1
    fi
    return 0
}

cleanup() {
    local rc=$?
    rm -rf "$work_tmp"
    restore_scale_if_needed || rc=1
    exit "$rc"
}
trap cleanup EXIT

set_scale() {
    local target=$1
    local current=""
    kscreen-doctor "output.eDP-1.scale.$target" >/dev/null || fail "failed to set eDP-1 scale to $target"
    scale_changed=1
    sleep 3
    current=$(read_edp_scale) || fail "eDP-1 missing or disabled after scale change to $target"
    scale_matches "$current" "$target" || fail "eDP-1 scale read back as $current after setting $target"
}

conditions_snapshot() {
    local out=$1
    {
        printf 'timestamp_utc=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
        for supply in "${supplies[@]}"; do
            if [[ -r $supply/type && -r $supply/online ]]; then
                printf 'power.%s=%s:%s\n' "$(basename "$supply")" "$(cat "$supply/type")" "$(cat "$supply/online")"
            fi
        done
        for governor in "${governors[@]}"; do
            printf 'governor.%s=%s\n' "$(basename "$(dirname "$(dirname "$governor")")")" "$(cat "$governor")"
        done
        if [[ -r /sys/firmware/acpi/platform_profile ]]; then
            printf 'platform_profile=%s\n' "$(cat /sys/firmware/acpi/platform_profile)"
        fi
        if [[ -r /sys/class/drm/card1-eDP-1/dpms ]]; then
            printf 'edp_dpms=%s\n' "$(cat /sys/class/drm/card1-eDP-1/dpms)"
        fi
        printf 'edp_scale=%s\n' "$(read_edp_scale 2>/dev/null || printf unknown)"
        printf 'baloo_state=%s\n' "$baloo_state"
        printf 'loadavg=%s\n' "$(cat /proc/loadavg)"
        printf 'processes:\n'
        ps -eo pid=,pcpu=,comm= --sort=-pcpu | head -n 15
    } > "$out"
}

{
    printf 'timestamp_utc=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    printf 'git_head=%s\n' "$(git rev-parse HEAD)"
    printf 'uname=%s\n' "$(uname -a)"
    printf 'rustc=%s\n' "$rustc_version"
    printf 'cargo=%s\n' "$(cargo --version)"
    printf 'session=%s (%s)\n' "${XDG_SESSION_TYPE:-}" "${XDG_CURRENT_DESKTOP:-}"
    printf 'original_scale=%s\n' "$original_scale"
    printf '\nlscpu:\n'
    lscpu
    printf '\nfree -h:\n'
    free -h
} > "$attempt/machine.txt"

conditions_snapshot "$attempt/conditions-before.txt"

printf 'Running UINV1-UINV14, UTC, focus, scale, doc undo, and headless bench UI tests...\n'
OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --lib --locked -- uinv \
    2>&1 | tee "$attempt/uinv-app-tests.txt"
OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --lib --locked -- utc_ \
    2>&1 | tee "$attempt/utc-app-tests.txt"
OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --test focus --locked \
    2>&1 | tee "$attempt/focus-tests.txt"
OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --test scale --locked \
    2>&1 | tee "$attempt/scale-tests.txt"
OMNIA_HEADLESS_CI=1 cargo test -p omnia-doc --lib --locked -- undo:: \
    2>&1 | tee "$attempt/doc-undo-tests.txt"
OMNIA_HEADLESS_CI=1 cargo test -p omnia-bench --features headless --lib --locked -- --test-threads=1 ui:: \
    2>&1 | tee "$attempt/bench-ui-tests.txt"

printf 'Building release omnia-bench once...\n'
cargo build --release --locked -p omnia-bench
bin=target/release/omnia-bench
sha256sum "$bin" > "$attempt/binary-before.sha256"

# Frozen 23-case list covering UB1-UB10 + shell-hosted B3/B4/B5/B10 on real 1k and 10k sheets.
CASES=(
    start
    start-shell
    start-home
    menus-1k
    panels-1k
    popovers-1k
    dialogs-1k
    chrome-hover-1k
    instrument-drag-1k
    resize-1k
    tabs-1k
    tabs-10k
    idle-shell
    pan-1k-shell
    zoom-1k-shell
    hover-1k-shell
    pan-10k-shell
    zoom-10k-shell
    theme-1k
    theme-10k
    open-10k
    save-10k
    autosave-10k
)
N_CASES=${#CASES[@]}
REPS=10

: > "$attempt/planned-order.txt"
for scale in 100 125; do
    for rep in $(seq 1 "$REPS"); do
        for slot in $(seq 0 $((N_CASES - 1))); do
            idx=$(( (rep - 1 + slot) % N_CASES ))
            printf 's%s/rep%02d-%s\n' "$scale" "$rep" "${CASES[$idx]}" >> "$attempt/planned-order.txt"
        done
    done
done
: > "$attempt/order.txt"

run_case() {
    local scale=$1 size=$2 rep=$3 name=$4
    local tag
    tag=$(printf 's%s/rep%02d-%s' "$scale" "$rep" "$name")
    local json="$attempt/$tag.json"
    local stderr_log="$attempt/$tag.stderr.txt"
    check_power
    check_baloo
    conditions_snapshot "$attempt/$tag.before.txt"
    printf '%s\n' "$tag" >> "$attempt/order.txt"

    local cmd=()
    local trace=0
    case $name in
        start)
            cmd=("$bin" start --sheet empty --runs 10 --size "$size" --json "$json")
            ;;
        start-shell)
            cmd=("$bin" start --sheet empty --shell --runs 10 --size "$size" --json "$json")
            ;;
        start-home)
            cmd=("$bin" start --home --recent 20 --runs 10 --size "$size" --json "$json")
            ;;
        menus-1k)
            cmd=("$bin" ui --sheet 1k --script menus --iterations 240 --warmup 20 --size "$size" --json "$json")
            ;;
        panels-1k)
            cmd=("$bin" ui --sheet 1k --script panels --iterations 180 --warmup 20 --size "$size" --json "$json")
            ;;
        popovers-1k)
            cmd=("$bin" ui --sheet 1k --script popovers --iterations 240 --warmup 20 --size "$size" --json "$json")
            ;;
        dialogs-1k)
            cmd=("$bin" ui --sheet 1k --script dialogs --iterations 120 --warmup 20 --size "$size" --json "$json")
            ;;
        chrome-hover-1k)
            cmd=("$bin" ui --sheet 1k --script chrome-hover --iterations 300 --warmup 20 --size "$size" --json "$json")
            ;;
        instrument-drag-1k)
            cmd=("$bin" ui --sheet 1k --script instrument-drag --iterations 600 --warmup 20 --size "$size" --json "$json")
            ;;
        resize-1k)
            cmd=("$bin" ui --sheet 1k --script resize --iterations 240 --warmup 20 --size "$size" --json "$json")
            ;;
        tabs-1k)
            cmd=("$bin" ui --sheet 1k --docs 2 --script tabs --iterations 60 --warmup 10 --size "$size" --json "$json")
            ;;
        tabs-10k)
            cmd=("$bin" ui --sheet 10k --docs 2 --script tabs --iterations 60 --warmup 10 --size "$size" --json "$json")
            ;;
        idle-shell)
            cmd=("$bin" idle --shell --docs 2 --modified --seconds 10 --settle-ms 1000 --size "$size" --json "$json")
            ;;
        pan-1k-shell)
            cmd=("$bin" run --shell --sheet 1k --script pan --frames 600 --warmup 60 --size "$size" --json "$json")
            trace=1
            ;;
        zoom-1k-shell)
            cmd=("$bin" run --shell --sheet 1k --script zoom --frames 600 --warmup 60 --size "$size" --json "$json")
            trace=1
            ;;
        hover-1k-shell)
            cmd=("$bin" run --shell --sheet 1k --script hover --frames 600 --warmup 60 --size "$size" --json "$json")
            trace=1
            ;;
        pan-10k-shell)
            cmd=("$bin" run --shell --sheet 10k --script pan --frames 600 --warmup 60 --size "$size" --json "$json")
            trace=1
            ;;
        zoom-10k-shell)
            cmd=("$bin" run --shell --sheet 10k --script zoom --frames 600 --warmup 60 --size "$size" --json "$json")
            trace=1
            ;;
        theme-1k)
            cmd=("$bin" ui --sheet 1k --script theme --iterations 600 --warmup 30 --size "$size" --json "$json")
            ;;
        theme-10k)
            cmd=("$bin" ui --sheet 10k --script theme --iterations 600 --warmup 30 --size "$size" --json "$json")
            ;;
        open-10k)
            cmd=("$bin" ui --sheet 10k --script open --iterations 5 --warmup 1 --size "$size" --json "$json")
            ;;
        save-10k)
            cmd=("$bin" ui --sheet 10k --script save --iterations 20 --warmup 2 --size "$size" --json "$json")
            ;;
        autosave-10k)
            cmd=("$bin" ui --sheet 10k --script autosave --iterations 20 --warmup 2 --size "$size" --json "$json")
            ;;
        *)
            fail "unknown case: $name"
            ;;
    esac

    printf '  [%s]\n' "$tag"
    if (( trace )); then
        OMNIA_BENCH_FULLSCREEN=1 OMNIA_BENCH_TRACE=1 timeout 180 "${cmd[@]}" >/dev/null 2>"$stderr_log" \
            || fail "case $tag failed (see $stderr_log)"
    else
        OMNIA_BENCH_FULLSCREEN=1 timeout 180 "${cmd[@]}" >/dev/null 2>"$stderr_log" \
            || fail "case $tag failed (see $stderr_log)"
    fi
    [[ -s $stderr_log ]] || rm -f "$stderr_log"
    [[ -s $json ]] || fail "case $tag wrote no report: $json"

    conditions_snapshot "$attempt/$tag.after.txt"
    check_power
    check_baloo
}

for pair in '100:1:1920x1080' '125:1.25:1536x864'; do
    IFS=: read -r scale kscreen_scale size <<< "$pair"
    printf '=== Scale %s%% (%s logical, fullscreen) ===\n' "$scale" "$size"
    set_scale "$kscreen_scale"
    for rep in $(seq 1 "$REPS"); do
        for slot in $(seq 0 $((N_CASES - 1))); do
            idx=$(( (rep - 1 + slot) % N_CASES ))
            run_case "$scale" "$size" "$rep" "${CASES[$idx]}"
        done
    done
done

restore_scale_if_needed || fail "failed to restore eDP-1 scale to $original_scale"
sha256sum "$bin" > "$attempt/binary-after.sha256"
cmp -s "$attempt/binary-before.sha256" "$attempt/binary-after.sha256" \
    || fail 'omnia-bench binary hash changed during campaign'
conditions_snapshot "$attempt/conditions-after.txt"

summary_rc=0
PYTHONDONTWRITEBYTECODE=1 python3 -B docs/measurements/U5.6/summarize.py "$attempt" --markdown "$attempt/report-table.md" \
    | tee "$attempt/summary.txt" || summary_rc=$?
tar -czf "$attempt/raw-reports.tar.gz" -C "$attempt" s100 s125

if (( summary_rc == 0 )); then
    printf 'PASS\n' > "$attempt/status.txt"
elif (( summary_rc == 1 )); then
    printf 'FAIL\n' > "$attempt/status.txt"
else
    printf 'INCOMPLETE\n' > "$attempt/status.txt"
fi

printf '\nAttempt saved to %s (status: %s)\n' "$attempt" "$(cat "$attempt/status.txt")"
exit "$summary_rc"
