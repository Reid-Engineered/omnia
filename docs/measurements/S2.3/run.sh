#!/usr/bin/env bash
# S2.3 Orion reference campaign (SB1-SB4, XD9, S2.1/S2.2 parity, STC-erc-01/03).
# Follows canvas-plan.md section 2.1 (CPU-only reference protocol):
#   - reference hardware (Orion, Linux, i5-7300U, DMI 20HES0Y906), AC power, `performance` governor
#   - other user apps closed, before/after condition snapshots per invocation
#   - 10 interleaved rotating repetitions over the frozen 20-case timed list (SB1, SB2, XD9, SB3, SB4)
#   - planned order written before timing; binaries, libngspice, and HEAD hashed before and verified after
#   - mandatory post-timing S2.1, S2.2, STC-erc-01/03, and PD11 release test checks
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
Usage: bash docs/measurements/S2.3/run.sh [--dev]

Runs the frozen 10-pass rotating S2.3 campaign on Orion under canvas-plan.md section 2.1.
Covers SB1 (ERC cold/inc/cached on Modelled1k/10k), SB2 (lowering + SPICE emission
cold/inc/cached on Modelled1k/10k), XD9 (bindings cold/inc), SB3 (cold Wien to first sample
on ngspice and RIS-C), and SB4 (heavy transient cancel on ngspice and RIS-C), followed by
post-timing S2.1, S2.2, STC-erc-01/03, and PD11 release checks.

Default mode strictly refuses non-Orion hosts, missing AC power, non-`performance` governors,
or dirty git checkouts before creating any attempt directory.
Pass `--dev` only for explicitly non-reference local development runs into `docs/measurements/S2.3/local-dev/`.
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

command -v uname >/dev/null || fail 'missing tool: uname'
for tool in date cat grep ps rustc cargo git xargs python3 tar mktemp mkdir cmp awk; do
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

sha_digest() {
    hash_cmd "$1" | awk '{print $1}'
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
    for tool in lscpu free sha256sum timeout ldd; do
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
            ':!docs/measurements/S2.3' ':!docs/measurements/S2.3.md' ':!sim-roadmap.md'
    else
        git status "$mode_flag" --untracked-files=all -- . \
            ':!docs/measurements/S2.3/attempt-*'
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

# Resolve or build SD12 libngspice before creating any attempt directory.
ngspice_lib="${OMNIA_NGSPICE_LIB:-}"
if [[ -z $ngspice_lib ]]; then
    if [[ $(uname -s) == Linux ]]; then
        for cand in \
            "/tmp/omnia-ngspice-local/libngspice.so" \
            "/tmp/omnia-s03-ngspice/install-linux/lib/libngspice.so" \
            "/tmp/omnia-ngspice-build/out/libngspice.so"; do
            if [[ -f $cand ]]; then
                ngspice_lib=$cand
                break
            fi
        done
        if [[ -z $ngspice_lib ]]; then
            ngspice_out="/tmp/omnia-s23-ngspice"
            mkdir -p "$ngspice_out"
            run_in_dir "$REPO_ROOT" bash scripts/build-ngspice.sh --out "$ngspice_out" || fail 'failed to build SD12 libngspice.so'
            ngspice_lib="$ngspice_out/libngspice.so"
        fi
    elif [[ $(uname -s) == Darwin && -f /private/tmp/omnia-ngspice-local/libngspice.dylib ]]; then
        ngspice_lib="/private/tmp/omnia-ngspice-local/libngspice.dylib"
    fi
fi
[[ -n $ngspice_lib && -f $ngspice_lib ]] || fail 'missing SD12 libngspice (set OMNIA_NGSPICE_LIB)'

if [[ $(uname -s) == Linux ]]; then
    if ldd "$ngspice_lib" | grep -iE 'lib(readline|fftw3|gomp|klu|cholmod|amd|btf|colamd|suitesparse|history|ncurses|edit|X11|tcl|sndfile|samplerate|mpg123|mp3lame|ogg|vorbis|FLAC|opus)' >/dev/null; then
        fail "forbidden optional library linked into $ngspice_lib (SINV11/SD12)"
    fi
elif [[ $(uname -s) == Darwin ]] && command -v otool >/dev/null; then
    if otool -L "$ngspice_lib" | grep -iE 'lib(readline|fftw3|gomp|klu|cholmod|amd|btf|colamd|suitesparse|history|ncurses|edit|X11|tcl|sndfile|samplerate|mpg123|mp3lame|ogg|vorbis|FLAC|opus)' >/dev/null; then
        fail "forbidden optional library linked into $ngspice_lib (SINV11/SD12)"
    fi
fi

# Populate cargo cache for offline builds and post-timing checks.
fetch_rc=0
run_in_dir "$REPO_ROOT" env RUSTC="$repo_rustc_path" "$repo_cargo_path" fetch --locked --offline >/dev/null 2>&1 || fetch_rc=$?
if (( fetch_rc != 0 )); then
    (( cancelled == 0 )) || exit "$fetch_rc"
    (( fetch_rc < 128 )) || exit "$fetch_rc"
    run_in_dir "$REPO_ROOT" env RUSTC="$repo_rustc_path" "$repo_cargo_path" fetch --locked >/dev/null || fail 'cargo fetch --locked failed'
fi

phase=Build
tmp_root=$(mktemp -d "${TMPDIR:-/tmp}/omnia-s23-build.XXXXXXXX")

extract_artifact_exe() {
    local target_name=$1
    python3 -c '
import json, sys
wanted = sys.argv[1]
paths = []
for line in sys.stdin:
    line = line.strip()
    if not line.startswith("{"):
        continue
    msg = json.loads(line)
    if msg.get("reason") == "compiler-artifact" and msg.get("target", {}).get("name") == wanted:
        exe = msg.get("executable")
        if exe:
            paths.append(exe)
if len(paths) != 1:
    raise SystemExit(f"expected 1 executable for {wanted}, got {paths}")
print(paths[0])
' "$target_name"
}

cargo_build_json() {
    local target_name=$1
    shift
    local json_out rc=0
    json_out=$(RUSTC="$repo_rustc_path" "$repo_cargo_path" "$@" --locked --offline --message-format=json 2>/dev/null) || rc=$?
    if (( rc != 0 )); then
        json_out=$(RUSTC="$repo_rustc_path" "$repo_cargo_path" "$@" --locked --message-format=json) || fail "cargo $* failed"
    fi
    printf '%s\n' "$json_out" | extract_artifact_exe "$target_name"
}

sim_bench_bin=$(cargo_build_json sim bench -p omnia-bench --bench sim --no-run)
[[ -x $sim_bench_bin ]] || fail "built sim bench binary is not executable: $sim_bench_bin"
verify_checkout_frozen 'sim bench build'

bench_bin=$(cargo_build_json omnia-bench build --release -p omnia-bench --bin omnia-bench)
[[ -x $bench_bin ]] || fail "built omnia-bench binary is not executable: $bench_bin"
verify_checkout_frozen 'omnia-bench release build'

worker_bin=$(cargo_build_json omnia-ngspice-worker build --release -p omnia-ngspice-worker --bin omnia-ngspice-worker)
[[ -x $worker_bin ]] || fail "built omnia-ngspice-worker binary is not executable: $worker_bin"
verify_checkout_frozen 'omnia-ngspice-worker release build'

base=docs/measurements/S2.3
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

mkdir -p "$evidence" "$attempt/criterion"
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

sim_bench_sha_before=$(hash_cmd "$sim_bench_bin")
bench_sha_before=$(hash_cmd "$bench_bin")
worker_sha_before=$(hash_cmd "$worker_bin")
lib_sha_before=$(hash_cmd "$ngspice_lib")
toolchain_hash_line=$(hash_cmd "$REPO_ROOT/rust-toolchain.toml")

{
    uname -srm
    if (( dev_mode == 0 )); then
        lscpu
        free -h
        cat /sys/class/dmi/id/product_name 2>/dev/null || true
        cat /etc/os-release
        echo "=== ngspice ldd ==="
        ldd "$ngspice_lib"
        if command -v readelf >/dev/null 2>&1; then
            echo "=== ngspice readelf -d ==="
            readelf -d "$ngspice_lib" | grep -E 'NEEDED|SONAME|RPATH|RUNPATH' || true
        fi
    else
        sysctl -n machdep.cpu.brand_string hw.ncpu hw.memsize 2>/dev/null || true
        sw_vers 2>/dev/null || true
        if command -v otool >/dev/null; then
            echo "=== ngspice otool -L ==="
            otool -L "$ngspice_lib"
        fi
    fi
    printf '%s\n' "$repo_rustc_vv"
    printf '%s\n' "$repo_cargo_v"
    printf 'RUST_TOOLCHAIN=%s\n' "$toolchain_hash_line"
    printf 'DEV_MODE=%s\n' "$dev_mode"
    printf 'SIM_BENCH_BIN=%s\n' "$sim_bench_sha_before"
    printf 'BENCH_BIN=%s\n' "$bench_sha_before"
    printf 'WORKER_BIN=%s\n' "$worker_sha_before"
    printf 'NGSPICE_LIB=%s\n' "$lib_sha_before"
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
            CARGO_TARGET_*_LINKER|CARGO_INCREMENTAL|CARGO_PROFILE_*|PROPTEST_*|\
            OMNIA_NGSPICE_LIB|OMNIA_NGSPICE_WORKER|OMNIA_NGSPICE_REQUIRED)
                printf '%s=%q\n' "$name" "${!name}"
                ;;
        esac
    done < <(compgen -e)
    printf '\nSource hashes:\n'
    git ls-files -z -- crates/omnia-{doc,symbols,parts,circuit,sim,sim-ngspice,sim-risc,ngspice-worker} tests/sim \
        | xargs -0 $(command -v sha256sum >/dev/null && echo sha256sum || echo 'shasum -a 256')
    hash_cmd \
        Cargo.toml Cargo.lock rust-toolchain.toml \
        crates/omnia-bench/Cargo.toml \
        crates/omnia-bench/src/generate.rs \
        crates/omnia-bench/src/scene.rs \
        crates/omnia-bench/src/sim.rs \
        crates/omnia-bench/src/main.rs \
        crates/omnia-bench/benches/sim.rs \
        docs/measurements/S2.3/run.sh \
        docs/measurements/S2.3/summarize.py
} > "$evidence/machine.txt" 2>&1

# Frozen 20-case timed list (matches summarize.py CASES 1-for-1).
cases=(
    sb1_erc_cold_1k
    sb1_erc_inc_1k
    sb1_erc_cached_1k
    sb1_erc_cold_10k
    sb1_erc_inc_10k
    sb1_erc_cached_10k
    sb2_lower_cold_1k
    sb2_lower_inc_1k
    sb2_lower_cached_1k
    sb2_lower_cold_10k
    sb2_lower_inc_10k
    sb2_lower_cached_10k
    xd9_bindings_cold_1k
    xd9_bindings_inc_1k
    xd9_bindings_cold_10k
    xd9_bindings_inc_10k
    sb3_wien_ngspice
    sb3_wien_risc
    sb4_cancel_ngspice
    sb4_cancel_risc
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
    case "$name" in
        sb3_wien_ngspice)
            run_with_timeout 600 "$bench_bin" sim --circuit wien --engine ngspice \
                --iterations 20 --warmup 2 \
                --worker "$worker_bin" --lib "$ngspice_lib" \
                --csv "$evidence/$tag.csv" --json "$evidence/$tag.json" \
                > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$?
            ;;
        sb3_wien_risc)
            run_with_timeout 600 "$bench_bin" sim --circuit wien --engine risc \
                --iterations 20 --warmup 2 \
                --csv "$evidence/$tag.csv" --json "$evidence/$tag.json" \
                > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$?
            ;;
        sb4_cancel_ngspice)
            run_with_timeout 600 "$bench_bin" sim --script cancel --engine ngspice \
                --iterations 10 --warmup 1 \
                --worker "$worker_bin" --lib "$ngspice_lib" \
                --csv "$evidence/$tag.csv" --json "$evidence/$tag.json" \
                > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$?
            ;;
        sb4_cancel_risc)
            run_with_timeout 600 "$bench_bin" sim --script cancel --engine risc \
                --iterations 10 --warmup 1 \
                --csv "$evidence/$tag.csv" --json "$evidence/$tag.json" \
                > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$?
            ;;
        *)
            OMNIA_SIM_CASE="$name" \
            OMNIA_SIM_CSV="$evidence/$tag.csv" \
            CRITERION_HOME="$attempt/criterion" \
                run_with_timeout 600 "$sim_bench_bin" --bench --exact "$name" --noplot \
                > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$?
            ;;
    esac
    conditions > "$evidence/$tag.after.txt"
    (( result == 0 )) || {
        printf 'Timed invocation failed (%s): %s; incomplete campaign\n' "$result" "$tag" >&2
        exit "$result"
    }
    check_power
done

sim_bench_sha_after=$(hash_cmd "$sim_bench_bin")
bench_sha_after=$(hash_cmd "$bench_bin")
worker_sha_after=$(hash_cmd "$worker_bin")
lib_sha_after=$(hash_cmd "$ngspice_lib")
head_after=$(git rev-parse HEAD)
{
    printf 'SIM_BENCH_BIN=%s\n' "$sim_bench_sha_after"
    printf 'BENCH_BIN=%s\n' "$bench_sha_after"
    printf 'WORKER_BIN=%s\n' "$worker_sha_after"
    printf 'NGSPICE_LIB=%s\n' "$lib_sha_after"
    printf 'HEAD=%s\n' "$head_after"
    printf 'GIT_STATUS_AFTER<<EOF\n'
    git_status_filtered --short
    printf 'EOF\n'
} > "$evidence/preserved.txt"
[[ $sim_bench_sha_before == "$sim_bench_sha_after" ]] || fail 'sim bench binary sha256 changed during campaign'
[[ $bench_sha_before == "$bench_sha_after" ]] || fail 'omnia-bench binary sha256 changed during campaign'
[[ $worker_sha_before == "$worker_sha_after" ]] || fail 'worker binary sha256 changed during campaign'
[[ $lib_sha_before == "$lib_sha_after" ]] || fail 'libngspice sha256 changed during campaign'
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
if (( dev_mode == 1 )); then
    PYTHONDONTWRITEBYTECODE=1 python3 -B "$base/summarize.py" --allow-dev-obs "$attempt/raw.tar.gz" > "$attempt/summary.txt"
else
    PYTHONDONTWRITEBYTECODE=1 python3 -B "$base/summarize.py" "$attempt/raw.tar.gz" > "$attempt/summary.txt"
fi

printf '\nRunning post-timing S2.1/S2.2/STC-erc/PD11 release checks. Output: %s\n' "$attempt/invariants-release.txt"
{
    printf 'S2.3 post-timing release checks\n'
    printf 'commit=%s\n' "$head_after"
    printf 'date=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    OMNIA_NGSPICE_LIB="$ngspice_lib" \
    OMNIA_NGSPICE_WORKER="$worker_bin" \
    OMNIA_NGSPICE_REQUIRED=1 \
    RUSTC="$repo_rustc_path" "$repo_cargo_path" test --release --locked -p omnia-sim-tests
    RUSTC="$repo_rustc_path" "$repo_cargo_path" test --release --locked -p omnia-sim
    RUSTC="$repo_rustc_path" "$repo_cargo_path" test --release --locked -p omnia-bench --lib generate::tests
    RUSTC="$repo_rustc_path" "$repo_cargo_path" test --release --locked -p omnia-bench --lib sim::tests
} > "$attempt/invariants-release.txt" 2>&1
verify_checkout_frozen 'post-timing checks'

if (( dev_mode == 1 )); then
    printf 'complete (NON-REFERENCE DEV RUN — certifies NO budgets)\n' > "$attempt/status.txt"
else
    printf 'complete (conditions and budgets require separate human review)\n' > "$attempt/status.txt"
fi
complete=1
trap - EXIT INT TERM
cleanup_tmp

cat "$attempt/summary.txt"
printf 'Campaign retained in %s\n' "$attempt"
