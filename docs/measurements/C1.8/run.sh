#!/usr/bin/env bash
# C1.8 Orion reference campaign (CB1-CB6, CB9, CB10, XD9, CQ7, CQ1), modeled on A2.5/run.sh.
# Follows canvas-plan.md section 2.1 (CPU-only reference protocol):
#   - reference hardware (Orion, Linux, i5-7300U, DMI 20HES0Y906), AC power, `performance` governor
#   - other user apps closed, before/after condition snapshots per invocation
#   - 10 interleaved rotating repetitions over the frozen 40-case timed list using an
#     uninstrumented standalone `--release` binary (standard allocator), built in `/tmp`
#     staging from the recorded clean checkout
#   - separate `--features mem-probe` binary run after timing for CB10 resident memory
#   - planned order written before timing; binaries and HEAD hashed before and verified after
#   - mandatory post-timing `omnia-circuit` release test + `alloc_circuit` (`CB9`/`CINV*`) checks
set -euo pipefail
unset CDPATH
if [[ -d "${HOME:-}/.cargo/bin" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
cd "$(dirname "$0")/../../.."
REPO_ROOT=$(pwd -P)

dev_mode=0
while (( $# > 0 )); do
    case "$1" in
        -h|--help)
            cat <<'EOF'
Usage: bash docs/measurements/C1.8/run.sh [--dev]

Runs the frozen 10-pass rotating C1.8 (HC2) campaign on Orion under canvas-plan.md section 2.1.
Two separate `--release` binaries (uninstrumented timing + `--features mem-probe`) are built in a
temporary staging directory outside the git checkout without modifying any workspace crates.
The `omnia-circuit` release invariant + `alloc_circuit` suite runs after timing and memory collection.

Default mode strictly refuses non-Orion hosts, missing AC power, non-`performance` governors,
or dirty git checkouts before creating any attempt directory.
Pass `--dev` only for explicitly non-reference local development runs into `docs/measurements/C1.8/local-dev/`.
On Orion, close other user apps and use AC power and the `performance` CPU governor.
EOF
            exit 0
            ;;
        --dev)
            dev_mode=1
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

# All refusal checks precede creation of any evidence or attempt directory.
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
            ':!docs/measurements/C1.8' ':!docs/measurements/C1.8.md' ':!context-roadmap.md'
    else
        git status "$mode_flag" --untracked-files=all -- . \
            ':!docs/measurements/C1.8/attempt-*'
    fi
}

check_checkout_clean() {
    local dirty
    dirty=$(git_status_filtered --porcelain)
    [[ -z $dirty ]] || fail "working tree is not clean: ${dirty//$'\n'/; }"
}

head_before=$(git rev-parse HEAD)
check_checkout_clean

verify_checkout_frozen() {
    local stage=$1 head_now
    head_now=$(git rev-parse HEAD)
    [[ $head_before == "$head_now" ]] || fail "git HEAD changed during $stage ($head_before -> $head_now)"
    check_checkout_clean
}

# Prevent inherited toolchain/compiler overrides from bypassing the pinned toolchain.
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
' "$REPO_ROOT/rust-toolchain.toml") || fail 'failed to parse pinned toolchain channel from rust-toolchain.toml'
[[ -n $pinned_channel ]] || fail 'empty pinned toolchain channel in rust-toolchain.toml'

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
active_pid=""
cancelled=0
shutting_down=0

cleanup_tmp() {
    [[ -z $tmp_root ]] || rm -rf "$tmp_root" >/dev/null 2>&1 || true
}

on_signal() {
    (( shutting_down == 0 )) || return 0
    shutting_down=1
    trap '' INT TERM
    local code=$1 pgid=$active_pid i leader_reaped=0 st
    cancelled=1
    active_pid=""
    if [[ -n $pgid ]]; then
        kill -TERM -- -"$pgid" 2>/dev/null || kill -TERM "$pgid" 2>/dev/null || true
        for (( i = 0; i < 20; i++ )); do
            if (( leader_reaped == 0 )); then
                st=$(ps -o stat= -p "$pgid" 2>/dev/null || true)
                st=${st//[[:space:]]/}
                if [[ -z $st || $st == Z* ]]; then
                    wait "$pgid" 2>/dev/null || true
                    leader_reaped=1
                fi
            fi
            if (( leader_reaped == 1 )) && ! kill -0 -- -"$pgid" 2>/dev/null; then
                break
            fi
            sleep 0.05
        done
        if (( leader_reaped == 0 )) || kill -0 -- -"$pgid" 2>/dev/null; then
            kill -KILL -- -"$pgid" 2>/dev/null || kill -KILL "$pgid" 2>/dev/null || true
            if (( leader_reaped == 0 )); then
                wait "$pgid" 2>/dev/null || true
            fi
            for (( i = 0; i < 20; i++ )); do
                kill -0 -- -"$pgid" 2>/dev/null || break
                sleep 0.05
            done
        fi
    fi
    exit "$code"
}

run_in_dir() {
    local dir=$1 rc=0
    shift
    python3 -c '
import os, signal, sys
os.chdir(sys.argv[1])
if os.getpgid(0) != os.getpid():
    os.setsid()
signal.signal(signal.SIGINT, signal.SIG_DFL)
signal.signal(signal.SIGQUIT, signal.SIG_DFL)
os.execvp(sys.argv[2], sys.argv[2:])
' "$dir" "$@" &
    active_pid=$!
    wait "$active_pid" || rc=$?
    active_pid=""
    (( cancelled == 0 )) || return 143
    return "$rc"
}

trap cleanup_tmp EXIT
trap 'on_signal 130' INT
trap 'on_signal 143' TERM

# Populate cargo cache for offline staging builds and post-timing checks.
fetch_rc=0
run_in_dir "$REPO_ROOT" env RUSTC="$repo_rustc_path" "$repo_cargo_path" fetch --locked --offline >/dev/null 2>&1 || fetch_rc=$?
if (( fetch_rc != 0 )); then
    (( cancelled == 0 )) || exit "$fetch_rc"
    (( fetch_rc < 128 )) || exit "$fetch_rc"
    run_in_dir "$REPO_ROOT" env RUSTC="$repo_rustc_path" "$repo_cargo_path" fetch --locked >/dev/null || fail 'cargo fetch --locked failed'
fi

# Stage standalone runner in /tmp outside the git checkout so builds never contend with
# desktop indexers or dirty the workspace.
phase=Build
tmp_root=$(mktemp -d "${TMPDIR:-/tmp}/omnia-c18-stage.XXXXXXXX")

stage_src=$tmp_root/src
target_timing=$tmp_root/target-timing
target_mem=$tmp_root/target-mem
mkdir -p "$stage_src" "$target_timing" "$target_mem"

cp "$REPO_ROOT/docs/measurements/C1.8/runner/main.rs" "$stage_src/main.rs"
cp "$REPO_ROOT/crates/omnia-bench/src/generate.rs" "$stage_src/generate.rs"
cp "$REPO_ROOT/docs/measurements/C1.8/runner/Cargo.lock" "$stage_src/Cargo.lock"
cp "$REPO_ROOT/rust-toolchain.toml" "$stage_src/rust-toolchain.toml"
cat > "$stage_src/Cargo.toml" <<EOF
[package]
name = "c1-8-runner"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[features]
mem-probe = []

[dependencies]
omnia-circuit = { path = "$REPO_ROOT/crates/omnia-circuit" }
omnia-doc = { path = "$REPO_ROOT/crates/omnia-doc" }
omnia-parts = { path = "$REPO_ROOT/crates/omnia-parts" }
omnia-symbols = { path = "$REPO_ROOT/crates/omnia-symbols" }

[[bin]]
name = "c1-8-runner"
path = "main.rs"
EOF

sha_digest() {
    hash_cmd "$1" | awk '{print $1}'
}

repo_toolchain_sha=$(sha_digest "$REPO_ROOT/rust-toolchain.toml")
repo_lock_sha=$(sha_digest "$REPO_ROOT/docs/measurements/C1.8/runner/Cargo.lock")
stage_toolchain_sha_before=$(cd "$stage_src" && sha_digest "rust-toolchain.toml")
stage_lock_sha_before=$(cd "$stage_src" && sha_digest "Cargo.lock")
[[ $repo_toolchain_sha == "$stage_toolchain_sha_before" ]] || fail 'staged rust-toolchain.toml sha256 mismatch before build'
[[ $repo_lock_sha == "$stage_lock_sha_before" ]] || fail 'staged Cargo.lock sha256 mismatch before build'

stage_rustc_path=$(cd "$stage_src" && resolve_pinned_tool rustc)
stage_cargo_path=$(cd "$stage_src" && resolve_pinned_tool cargo)
stage_rustc_vv=$("$stage_rustc_path" -Vv)
stage_cargo_v=$("$stage_cargo_path" -V)
[[ $stage_rustc_vv == "rustc $pinned_channel "* ]] || fail "staged rustc mismatch: $stage_rustc_vv"
[[ $stage_cargo_v == "cargo $pinned_channel "* ]] || fail "staged cargo mismatch: $stage_cargo_v"
[[ $stage_rustc_path == "$repo_rustc_path" ]] || fail "staged rustc ($stage_rustc_path) != repo rustc ($repo_rustc_path)"
[[ $stage_cargo_path == "$repo_cargo_path" ]] || fail "staged cargo ($stage_cargo_path) != repo cargo ($repo_cargo_path)"

build_staged_runner() {
    local label=$1 target_dir=$2
    shift 2
    local rc=0
    run_in_dir "$stage_src" env CARGO_TARGET_DIR="$target_dir" RUSTC="$stage_rustc_path" \
        "$stage_cargo_path" build --release --locked --offline "$@" >/dev/null 2>&1 || rc=$?
    if (( rc != 0 )); then
        (( cancelled == 0 )) || exit "$rc"
        (( rc < 128 )) || exit "$rc"
        rc=0
        run_in_dir "$stage_src" env CARGO_TARGET_DIR="$target_dir" RUSTC="$stage_rustc_path" \
            "$stage_cargo_path" build --release --locked "$@" >/dev/null || rc=$?
        if (( rc != 0 )); then
            (( cancelled == 0 )) || exit "$rc"
            (( rc < 128 )) || exit "$rc"
            fail "failed to build $label"
        fi
    fi
}

build_staged_runner 'uninstrumented timing runner' "$target_timing"
verify_checkout_frozen 'timing binary build'
timing_bin=$target_timing/release/c1-8-runner
[[ -x $timing_bin ]] || fail "built timing binary is not executable: $timing_bin"

build_staged_runner 'mem-probe runner' "$target_mem" --features mem-probe
verify_checkout_frozen 'mem-probe binary build'
mem_bin=$target_mem/release/c1-8-runner
[[ -x $mem_bin ]] || fail "built mem-probe binary is not executable: $mem_bin"

stage_toolchain_sha_after=$(cd "$stage_src" && sha_digest "rust-toolchain.toml")
stage_lock_sha_after=$(cd "$stage_src" && sha_digest "Cargo.lock")
[[ $stage_toolchain_sha_before == "$stage_toolchain_sha_after" ]] || fail 'staged rust-toolchain.toml sha256 changed during build'
[[ $stage_lock_sha_before == "$stage_lock_sha_after" ]] || fail 'staged Cargo.lock sha256 changed during build'
stage_toolchain_hash_line=$(cd "$stage_src" && hash_cmd "rust-toolchain.toml")
stage_lock_hash_line=$(cd "$stage_src" && hash_cmd "Cargo.lock")

base=docs/measurements/C1.8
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
trap 'on_signal 130' INT
trap 'on_signal 143' TERM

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
        ps -eo pid,ppid,comm,pcpu | awk 'NR <= 41'
    fi
}

bin_sha_before=$(hash_cmd "$timing_bin")
mem_bin_sha_before=$(hash_cmd "$mem_bin")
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
    printf '%s\n' "$stage_rustc_vv"
    printf '%s\n' "$stage_cargo_v"
    printf 'STAGE_RUSTC_PATH=%s\n' "$stage_rustc_path"
    printf 'STAGE_CARGO_PATH=%s\n' "$stage_cargo_path"
    printf 'STAGE_RUST_TOOLCHAIN=%s\n' "$stage_toolchain_hash_line"
    printf 'STAGE_RUNNER_CARGO_LOCK=%s\n' "$stage_lock_hash_line"
    printf 'DEV_MODE=%s\n' "$dev_mode"
    printf 'TIMING_BIN=%s\n' "$bin_sha_before"
    printf 'MEM_PROBE_BIN=%s\n' "$mem_bin_sha_before"
    printf 'HEAD=%s\n' "$head_before"
    printf 'GIT_STATUS_BEFORE<<EOF\n'
    git_status_filtered --short
    printf 'EOF\n'
    printf '\nBuild and test environment overrides:\n'
    while IFS= read -r name; do
        case "$name" in
            RUSTFLAGS|RUSTDOCFLAGS|RUSTC|RUSTC_WRAPPER|RUSTC_WORKSPACE_WRAPPER|\
            CARGO_ENCODED_RUSTFLAGS|CARGO_BUILD_RUSTFLAGS|CARGO_BUILD_TARGET|\
            CARGO_TARGET_DIR|CARGO_TARGET_*_RUSTFLAGS|CARGO_TARGET_*_RUNNER|\
            CARGO_TARGET_*_LINKER|CARGO_INCREMENTAL|CARGO_PROFILE_*|PROPTEST_*)
                printf '%s=%q\n' "$name" "${!name}"
                ;;
        esac
    done < <(compgen -e)
    printf '\nSource hashes:\n'
    git ls-files -z -- crates/omnia-{doc,symbols,parts,circuit} | xargs -0 $(command -v sha256sum >/dev/null && echo sha256sum || echo 'shasum -a 256')
    hash_cmd \
        Cargo.toml Cargo.lock rust-toolchain.toml \
        crates/omnia-bench/src/generate.rs \
        docs/measurements/C1.8/runner/Cargo.toml \
        docs/measurements/C1.8/runner/Cargo.lock \
        docs/measurements/C1.8/runner/main.rs \
        docs/measurements/C1.8/run.sh \
        docs/measurements/C1.8/summarize.py
} > "$evidence/machine.txt" 2>&1

# Frozen 40-case timed list (matches summarize.py EXPECTED_CASE_NAMES 1-for-1).
cases=(
    cb1_doc_10k_wire_add
    cb1_doc_10k_wire_delete
    cb1_doc_10k_move_100
    cb1_doc_10k_move_100_connected
    cb1_doc_chain_20k_add
    cb1_doc_chain_20k_delete
    cb1_doc_label_bridge_add
    cb1_doc_label_bridge_delete
    cb1_move_100_parts_10k_apply
    cb1_move_100_parts_10k_undo
    cb1_move_100_wires_10k_apply
    cb1_move_100_wires_10k_undo
    cb1_move_100_mixed_10k_apply
    cb1_move_100_mixed_10k_undo
    cb2_circuit_build_10k
    cb2_circuit_journal_outline_open_10k
    cb3_net_of_pin_10k
    cb3_net_by_key_10k
    cb3_nets_by_name_10k
    cb3_resolve_handle_10k
    cb3_is_pin_on_net_10k
    cb4_outline_page_lines_10k
    cb4_outline_page_json_10k
    cb4_focus_depth2_lines_10k
    cb4_focus_depth2_json_10k
    cb4_net_page_lines_10k
    cb4_net_page_json_10k
    cb4_since_lines_10k
    cb4_since_json_10k
    cb4_findings_page_lines_10k
    cb4_findings_page_json_10k
    cb5_context_4views_lines_10k
    cb5_context_4views_json_10k
    cb6_outline_unlimited_lines_10k
    cb6_outline_unlimited_json_10k
    xd9_bindings_cold_10k
    xd9_bindings_incremental_10k
    cq7_largest_net_10k_split
    cq7_large_hub_split_10k
    cq7_wire_only_20k_split
)

planned=()
for pass in {1..10}; do
    for offset in "${!cases[@]}"; do
        name=${cases[$(((pass - 1 + offset) % ${#cases[@]}))]}
        planned+=("$(printf '%02d-%s' "$pass" "$name")")
    done
done
printf '%s\n' "${planned[@]}" > "$evidence/planned-order.txt"
: > "$evidence/order.txt"

for tag in "${planned[@]}"; do
    name=${tag#*-}
    check_power
    conditions > "$evidence/$tag.before.txt"
    printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$tag" >> "$evidence/order.txt"
    result=0
    run_with_timeout 1200 "$timing_bin" --case "$name" --csv "$evidence/$tag.csv" \
        > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$?
    conditions > "$evidence/$tag.after.txt"
    (( result == 0 )) || {
        printf 'Timed invocation failed (%s): %s; incomplete campaign\n' "$result" "$tag" >&2
        exit "$result"
    }
    check_power
done

# Post-timing CQ1 key-churn workload (uninstrumented binary).
result=0
run_with_timeout 300 "$timing_bin" --case cq1_key_churn_10k --csv "$evidence/cq1_key_churn_10k.csv" \
    > "$evidence/cq1_key_churn_10k.stdout.txt" 2> "$evidence/cq1_key_churn_10k.stderr.txt" || result=$?
(( result == 0 )) || {
    printf 'CQ1 churn probe failed (%s); incomplete campaign\n' "$result" >&2
    exit "$result"
}

# Post-timing CB10 resident memory probe (separate mem-probe binary).
result=0
run_with_timeout 300 "$mem_bin" --case cb10_circuit_10k --csv "$evidence/memory-cb10_circuit_10k.csv" \
    > "$evidence/memory-cb10_circuit_10k.stdout.txt" 2> "$evidence/memory-cb10_circuit_10k.stderr.txt" || result=$?
(( result == 0 )) || {
    printf 'Memory probe failed (%s); incomplete campaign\n' "$result" >&2
    exit "$result"
}

bin_sha_after=$(hash_cmd "$timing_bin")
mem_bin_sha_after=$(hash_cmd "$mem_bin")
head_after=$(git rev-parse HEAD)
{
    printf 'TIMING_BIN=%s\n' "$bin_sha_after"
    printf 'MEM_PROBE_BIN=%s\n' "$mem_bin_sha_after"
    printf 'HEAD=%s\n' "$head_after"
    printf 'GIT_STATUS_AFTER<<EOF\n'
    git_status_filtered --short
    printf 'EOF\n'
} > "$evidence/preserved.txt"
[[ $bin_sha_before == "$bin_sha_after" ]] || fail 'timing binary sha256 changed during campaign'
[[ $mem_bin_sha_before == "$mem_bin_sha_after" ]] || fail 'mem-probe binary sha256 changed during campaign'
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

printf '\nRunning post-timing CB9/CINV* release checks. Output: %s\n' "$attempt/invariants-release.txt"
{
    printf 'C1.8 post-timing invariant checks\n'
    printf 'commit=%s\n' "$head_after"
    printf 'date=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    RUSTC="$repo_rustc_path" "$repo_cargo_path" test --release --locked -p omnia-circuit --test alloc_circuit
    RUSTC="$repo_rustc_path" "$repo_cargo_path" test --release --locked -p omnia-circuit
} > "$attempt/invariants-release.txt" 2>&1
verify_checkout_frozen 'post-timing invariant checks'

if (( dev_mode == 1 )); then
    printf 'complete (NON-REFERENCE DEV RUN — certifies NO budgets)\n' > "$attempt/status.txt"
else
    printf 'complete (conditions and budgets require separate human review at HC2)\n' > "$attempt/status.txt"
fi
complete=1
trap - EXIT INT TERM
cleanup_tmp

cat "$attempt/summary.txt"
printf 'Campaign retained in %s\n' "$attempt"
