#!/usr/bin/env bash
# C5.2 paired connectivity-refinements campaign (CQ7, CB1, context-plan.md §11.1).
# Follows canvas-plan.md section 2.1 (CPU-only reference protocol):
#   - reference hardware (Orion, Linux, i5-7300U, DMI 20HES0Y906), AC power, `performance` governor
#   - other user apps closed, before/after condition snapshots per invocation
#   - 10 interleaved rotating paired repetitions over the frozen 12-case list using two
#     uninstrumented standalone `--release --locked` binaries (standard allocator) built in `/tmp`:
#       * `baseline`: pre-C5.2 commit exported cleanly via `git archive` (default `7af19c31`)
#       * `candidate`: current checkout `HEAD`
#   - odd passes run (baseline, candidate); even passes run (candidate, baseline)
#   - planned order written before timing; binaries and HEAD hashed before and verified after
#   - post-timing release checks: `omnia-doc` (INV10, CINV12, two-delete cycle, batched search)
#     and `omnia-circuit --test alloc_circuit` (CB9 / CINV6 warm zero allocations)
set -euo pipefail
unset CDPATH
if [[ -d "${HOME:-}/.cargo/bin" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
cd "$(dirname "$0")/../../.."
REPO_ROOT=$(pwd -P)

dev_mode=0
baseline_rev="7af19c31"
while (( $# > 0 )); do
    case "$1" in
        -h|--help)
            cat <<'EOF'
Usage: bash docs/measurements/C5.2/run.sh [--dev] [--baseline <git-rev>]

Runs the frozen 10-pass paired rotating C5.2 campaign comparing baseline (default 7af19c31,
pre-C5.2 main) against current HEAD under canvas-plan.md section 2.1.

Default mode strictly refuses non-Orion hosts, missing AC power, non-`performance` governors,
or dirty git checkouts before creating any attempt directory.
Pass `--dev` only for explicitly non-reference local development runs into
`docs/measurements/C5.2/local-dev/`.
On Orion, close other user apps and use AC power and the `performance` CPU governor.
EOF
            exit 0
            ;;
        --dev)
            dev_mode=1
            shift
            ;;
        --baseline)
            shift
            (( $# > 0 )) || { printf 'Preflight refused: --baseline requires a git revision\n' >&2; exit 2; }
            baseline_rev=$1
            shift
            ;;
        *)
            printf 'Preflight refused: unknown argument: %s\n' "$1" >&2
            exit 2
            ;;
    esac
done

phase=Preflight
fail() { printf '%s refused: %s\n' "$phase" "$*" >&2; exit 1; }

command -v uname >/dev/null || fail 'missing tool: uname'
for tool in date cat grep ps rustc cargo git xargs python3 tar mktemp mkdir cmp; do
    command -v "$tool" >/dev/null || fail "missing tool: $tool"
done

hash_cmd() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$@"
    elif command -v shasum >/dev/null; then
        shasum -a 256 "$@"
    else
        fail 'missing sha256sum/shasum'
    fi
}

run_with_timeout() {
    local secs=$1
    shift
    if command -v timeout >/dev/null; then
        timeout --signal=TERM --kill-after=5s "${secs}s" "$@"
    else
        python3 -c '
import subprocess, sys
secs = int(sys.argv[1])
rc = subprocess.run(sys.argv[2:], timeout=secs).returncode
sys.exit(rc)
' "$secs" "$@"
    fi
}

if (( dev_mode == 0 )); then
    [[ $(uname -s) == Linux ]] || fail 'requires Linux on Orion'
    for tool in lscpu free sha256sum timeout; do
        command -v "$tool" >/dev/null || fail "missing tool: $tool"
    done
    grep -q 'i5-7300U' /proc/cpuinfo &&
        [[ $(cat /sys/class/dmi/id/product_name 2>/dev/null) == 20HES0Y906 ]] ||
        fail 'requires Orion reference hardware (expected i5-7300U and DMI product 20HES0Y906)'
fi

shopt -s nullglob
supplies=(/sys/class/power_supply/*)

check_power() {
    if (( dev_mode == 1 )); then
        return 0
    fi
    local supply ac=0 cpu_dir gov
    local cpu_dirs=(/sys/devices/system/cpu/cpu[0-9]*)
    for supply in "${supplies[@]}"; do
        if [[ -r $supply/type && -r $supply/online ]] &&
           [[ $(cat "$supply/type") == Mains && $(cat "$supply/online") == 1 ]]; then
            ac=1
        fi
    done
    (( ac == 1 )) || fail 'AC power could not be verified'
    (( ${#cpu_dirs[@]} > 0 )) || fail 'CPU sysfs directories unavailable'
    for cpu_dir in "${cpu_dirs[@]}"; do
        if [[ -r $cpu_dir/online && $(cat "$cpu_dir/online") == 0 ]]; then
            continue
        fi
        gov=$cpu_dir/cpufreq/scaling_governor
        [[ -r $gov ]] || fail "CPU governor file unavailable: $gov"
        [[ $(cat "$gov") == performance ]] || fail "performance governor required: $gov"
    done
}
check_power

git_status_filtered() {
    local mode_flag=$1
    if (( dev_mode == 1 )); then
        git status "$mode_flag" --untracked-files=all -- . \
            ':!docs/measurements/C5.2' ':!docs/measurements/C5.2.md' ':!docs/plans/context-roadmap.md'
    else
        git status "$mode_flag" --untracked-files=all -- . \
            ':!docs/measurements/C5.2/attempt-*'
    fi
}

check_checkout_clean() {
    local dirty
    dirty=$(git_status_filtered --porcelain)
    [[ -z $dirty ]] || fail "working tree is not clean: ${dirty//$'\n'/; }"
}

head_before=$(git rev-parse HEAD)
baseline_full=$(git rev-parse --verify "${baseline_rev}^{commit}" 2>/dev/null) ||
    fail "baseline commit not found: $baseline_rev"
check_checkout_clean

verify_checkout_frozen() {
    local stage=$1 head_now
    head_now=$(git rev-parse HEAD)
    [[ $head_before == "$head_now" ]] || fail "git HEAD changed during $stage ($head_before -> $head_now)"
    check_checkout_clean
}

unset RUSTUP_TOOLCHAIN RUSTC RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER \
    CARGO CARGO_BUILD_RUSTC CARGO_BUILD_RUSTC_WRAPPER CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER

pinned_channel=$(python3 -c '
import re, sys
with open(sys.argv[1], "rb") as f:
    raw = f.read()
try:
    import tomllib
    print(tomllib.loads(raw.decode("utf-8"))["toolchain"]["channel"])
except ModuleNotFoundError:
    m = re.search(r"(?m)^channel\s*=\s*\"([^\"]+)\"", raw.decode("utf-8"))
    if not m:
        raise SystemExit("missing channel in rust-toolchain.toml")
    print(m.group(1))
' "$REPO_ROOT/rust-toolchain.toml") || fail 'failed to parse pinned toolchain channel'
[[ -n $pinned_channel ]] || fail 'empty pinned toolchain channel'

resolve_pinned_tool() {
    local tool=$1 resolved
    if command -v rustup >/dev/null; then
        resolved=$(rustup which "$tool" 2>/dev/null) || fail "rustup which $tool failed"
    else
        resolved=$(command -v "$tool" 2>/dev/null) || fail "missing tool: $tool"
    fi
    [[ -x $resolved ]] || fail "resolved $tool is not executable: $resolved"
    printf '%s\n' "$resolved"
}

repo_rustc_path=$(resolve_pinned_tool rustc)
repo_cargo_path=$(resolve_pinned_tool cargo)
repo_rustc_vv=$("$repo_rustc_path" -Vv)
repo_cargo_v=$("$repo_cargo_path" -V)
[[ $repo_rustc_vv == "rustc $pinned_channel "* ]] || fail "expected rustc $pinned_channel, got: $repo_rustc_vv"
[[ $repo_cargo_v == "cargo $pinned_channel "* ]] || fail "expected cargo $pinned_channel, got: $repo_cargo_v"

tmp_root=""
cleanup_tmp() {
    [[ -z $tmp_root ]] || rm -rf "$tmp_root" >/dev/null 2>&1 || true
}
trap cleanup_tmp EXIT

phase=Build
tmp_root=$(mktemp -d "${TMPDIR:-/tmp}/omnia-c52-stage.XXXXXXXX")
baseline_repo=$tmp_root/baseline-repo
stage_base=$tmp_root/stage-baseline
stage_cand=$tmp_root/stage-candidate
target_base=$tmp_root/target-baseline
target_cand=$tmp_root/target-candidate
mkdir -p "$baseline_repo" "$stage_base" "$stage_cand" "$target_base" "$target_cand"

# Export baseline crates cleanly via git archive.
git archive "$baseline_full" Cargo.toml Cargo.lock rust-toolchain.toml \
    crates/omnia-doc crates/omnia-symbols crates/omnia-parts crates/omnia-circuit |
    tar -x -C "$baseline_repo"

stage_runner() {
    local dest=$1 crates_root=$2
    cp "$REPO_ROOT/docs/measurements/C5.2/runner/main.rs" "$dest/main.rs"
    cp "$REPO_ROOT/crates/omnia-bench/src/generate.rs" "$dest/generate.rs"
    cp "$REPO_ROOT/docs/measurements/C5.2/runner/Cargo.lock" "$dest/Cargo.lock"
    cp "$REPO_ROOT/rust-toolchain.toml" "$dest/rust-toolchain.toml"
    cat > "$dest/Cargo.toml" <<EOF
[package]
name = "c5-2-runner"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
omnia-circuit = { path = "$crates_root/crates/omnia-circuit" }
omnia-doc = { path = "$crates_root/crates/omnia-doc" }
omnia-parts = { path = "$crates_root/crates/omnia-parts" }
omnia-symbols = { path = "$crates_root/crates/omnia-symbols" }

[[bin]]
name = "c5-2-runner"
path = "main.rs"
EOF
}

stage_runner "$stage_base" "$baseline_repo"
stage_runner "$stage_cand" "$REPO_ROOT"

build_runner() {
    local label=$1 src_dir=$2 target_dir=$3
    if ! (cd "$src_dir" && env CARGO_TARGET_DIR="$target_dir" RUSTC="$repo_rustc_path" \
            "$repo_cargo_path" build --release --locked --offline >/dev/null 2>&1); then
        (cd "$src_dir" && env CARGO_TARGET_DIR="$target_dir" RUSTC="$repo_rustc_path" \
            "$repo_cargo_path" build --release --locked >/dev/null) || fail "failed to build $label"
    fi
}

build_runner "baseline ($baseline_full)" "$stage_base" "$target_base"
baseline_bin=$target_base/release/c5-2-runner
[[ -x $baseline_bin ]] || fail "baseline binary missing: $baseline_bin"

build_runner "candidate ($head_before)" "$stage_cand" "$target_cand"
candidate_bin=$target_cand/release/c5-2-runner
[[ -x $candidate_bin ]] || fail "candidate binary missing: $candidate_bin"

verify_checkout_frozen 'staged binary builds'

# Let post-build CPU load settle before pass 01 so the first timed invocations do not
# inherit the parallel `cargo build --release` load spike.
settle_threshold="1.0"
if (( dev_mode == 1 )); then
    settle_threshold="3.0"
fi
settle_line=$(python3 -c '
import os, sys, time
threshold = float(sys.argv[1])
deadline = time.monotonic() + 120.0
start = load1 = os.getloadavg()[0]
if load1 > threshold:
    print(f"Waiting for post-build 1-min load ({load1:.2f}) to settle <= {threshold:.1f}...", file=sys.stderr, flush=True)
    while load1 > threshold and time.monotonic() < deadline:
        time.sleep(2.0)
        load1 = os.getloadavg()[0]
state = "SETTLED" if load1 <= threshold else "NOT_SETTLED_AFTER_120S"
print(f"LOAD_SETTLE={state} start={start:.2f} end={load1:.2f} threshold={threshold:.1f}")
' "$settle_threshold")
printf '%s\n' "$settle_line"

base=docs/measurements/C5.2
if (( dev_mode == 1 )); then
    mkdir -p "$base/local-dev"
    attempt=$(mktemp -d "$base/local-dev/attempt-XXXXXXXX")
else
    attempt=$(mktemp -d "$base/attempt-XXXXXXXX")
fi
evidence=$attempt/raw
complete=0
phase=Campaign

on_exit() {
    if (( complete == 0 )); then
        printf "INCOMPLETE\n" > "$attempt/status.txt"
        printf "Campaign incomplete; retained in %s\n" "$attempt" >&2
    fi
    cleanup_tmp
}
trap on_exit EXIT

mkdir -p "$evidence"
printf 'INCOMPLETE\n' > "$attempt/status.txt"
if (( dev_mode == 1 )); then
    printf 'NON-REFERENCE DEV RUN\n' > "$evidence/DEV_MODE"
fi

conditions() {
    date -u +%Y-%m-%dT%H:%M:%SZ
    if (( dev_mode == 0 )); then
        for supply in "${supplies[@]}"; do
            [[ ! -r $supply/uevent ]] || grep -v '^POWER_SUPPLY_SERIAL_NUMBER=' "$supply/uevent" || true
        done
        local cpu_dir
        for cpu_dir in /sys/devices/system/cpu/cpu[0-9]*; do
            if [[ -r $cpu_dir/online && $(cat "$cpu_dir/online") == 0 ]]; then
                continue
            fi
            cat "$cpu_dir/cpufreq/scaling_governor"
        done
        powerprofilesctl get 2>/dev/null || printf 'power profile: unavailable\n'
        cat /proc/loadavg
        ps -eo pid,ppid,comm,pcpu,comm --sort=-pcpu
    else
        uname -srm
        uptime || true
        pmset -g batt 2>/dev/null || true
        ps -eo pid,ppid,comm,pcpu | awk 'NR <= 41'
    fi
}

base_sha_before=$(hash_cmd "$baseline_bin")
cand_sha_before=$(hash_cmd "$candidate_bin")
{
    uname -srm
    if (( dev_mode == 0 )); then
        lscpu
        free -h
        cat /sys/class/dmi/id/product_name 2>/dev/null || true
        cat /etc/os-release
    else
        sysctl -n machdep.cpu.brand_string hw.ncpu hw.memsize 2>/dev/null || true
        sw_vers 2>/dev/null || true
    fi
    printf '%s\n' "$repo_rustc_vv"
    printf '%s\n' "$repo_cargo_v"
    printf 'DEV_MODE=%s\n' "$dev_mode"
    printf '%s\n' "$settle_line"
    printf 'BASELINE_REV=%s\n' "$baseline_full"
    printf 'HEAD=%s\n' "$head_before"
    printf 'BASELINE_BIN=%s\n' "$base_sha_before"
    printf 'CANDIDATE_BIN=%s\n' "$cand_sha_before"
    printf 'GIT_STATUS_BEFORE<<EOF\n'
    git_status_filtered --short
    printf 'EOF\n'
    printf '\nSource hashes:\n'
    hash_cmd \
        Cargo.toml Cargo.lock rust-toolchain.toml \
        crates/omnia-doc/src/connectivity.rs \
        docs/measurements/C5.2/runner/Cargo.toml \
        docs/measurements/C5.2/runner/Cargo.lock \
        docs/measurements/C5.2/runner/main.rs \
        docs/measurements/C5.2/run.sh \
        docs/measurements/C5.2/summarize.py
} > "$evidence/machine.txt" 2>&1

cases=(
    cb1_doc_10k_wire_add
    cb1_doc_10k_wire_delete
    cb1_doc_chain_20k_add
    cb1_doc_chain_20k_delete
    cb1_doc_label_bridge_add
    cb1_doc_label_bridge_delete
    cq7_largest_net_10k_split
    cq7_large_hub_split_10k
    cq7_wire_only_20k_split
    c52_cycle_20k_nontree_delete
    c52_batch_delete_50_chain_20k
    c52_batch_delete_50_cycle_20k
)

planned=()
for pass in {1..10}; do
    for offset in "${!cases[@]}"; do
        name=${cases[$(((pass - 1 + offset) % ${#cases[@]}))]}
        if (( pass % 2 == 1 )); then
            planned+=("$(printf '%02d-baseline-%s' "$pass" "$name")")
            planned+=("$(printf '%02d-candidate-%s' "$pass" "$name")")
        else
            planned+=("$(printf '%02d-candidate-%s' "$pass" "$name")")
            planned+=("$(printf '%02d-baseline-%s' "$pass" "$name")")
        fi
    done
done
printf '%s\n' "${planned[@]}" > "$evidence/planned-order.txt"
: > "$evidence/order.txt"

for tag in "${planned[@]}"; do
    rest=${tag#*-}
    mode=${rest%%-*}
    name=${rest#*-}
    bin=$candidate_bin
    if [[ $mode == baseline ]]; then
        bin=$baseline_bin
    fi
    check_power
    conditions > "$evidence/$tag.before.txt"
    printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$tag" >> "$evidence/order.txt"
    result=0
    run_with_timeout 600 "$bin" --case "$name" --csv "$evidence/$tag.csv" \
        > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$?
    conditions > "$evidence/$tag.after.txt"
    (( result == 0 )) || {
        printf 'Timed invocation failed (%s): %s; incomplete campaign\n' "$result" "$tag" >&2
        exit "$result"
    }
    check_power
done

base_sha_after=$(hash_cmd "$baseline_bin")
cand_sha_after=$(hash_cmd "$candidate_bin")
head_after=$(git rev-parse HEAD)
{
    printf 'BASELINE_BIN=%s\n' "$base_sha_after"
    printf 'CANDIDATE_BIN=%s\n' "$cand_sha_after"
    printf 'BASELINE_REV=%s\n' "$baseline_full"
    printf 'HEAD=%s\n' "$head_after"
    printf 'GIT_STATUS_AFTER<<EOF\n'
    git_status_filtered --short
    printf 'EOF\n'
} > "$evidence/preserved.txt"
[[ $base_sha_before == "$base_sha_after" ]] || fail 'baseline binary sha256 changed'
[[ $cand_sha_before == "$cand_sha_after" ]] || fail 'candidate binary sha256 changed'
verify_checkout_frozen 'campaign'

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
' "$attempt/raw.tar.gz" "$attempt" raw
PYTHONDONTWRITEBYTECODE=1 python3 -B "$base/summarize.py" "$attempt/raw.tar.gz" > "$attempt/summary.txt"

printf '\nRunning post-timing INV10/CINV12/CB9 release checks. Output: %s\n' "$attempt/invariants-release.txt"
{
    printf 'C5.2 post-timing invariant checks\n'
    printf 'commit=%s\n' "$head_after"
    printf 'date=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    RUSTC="$repo_rustc_path" "$repo_cargo_path" test --release --locked -p omnia-doc --lib connectivity
    RUSTC="$repo_rustc_path" "$repo_cargo_path" test --release --locked -p omnia-doc --test net_delta
    RUSTC="$repo_rustc_path" "$repo_cargo_path" test --release --locked -p omnia-circuit --test alloc_circuit
} > "$attempt/invariants-release.txt" 2>&1
verify_checkout_frozen 'post-timing invariant checks'

if (( dev_mode == 1 )); then
    printf 'complete (NON-REFERENCE DEV RUN — certifies NO budgets)\n' > "$attempt/status.txt"
else
    printf 'complete (Orion reference paired run)\n' > "$attempt/status.txt"
fi
complete=1
trap - EXIT
cleanup_tmp

cat "$attempt/summary.txt"
printf 'Campaign retained in %s\n' "$attempt"
