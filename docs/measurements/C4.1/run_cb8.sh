#!/usr/bin/env bash
# C4.1 CB8 development-machine run (non-reference; certifies nothing).
#
# Runs only the CB8 group of crates/omnia-bench/benches/circuit.rs (`OMNIA_CIRCUIT_CASES=cb8`)
# from committed build inputs, and writes docs/measurements/C4.1/cb8-raw.txt with a provenance
# header (UTC date, HEAD, command, machine, memory, OS, power, governor, toolchain). The raw file
# is replaced only when the whole run succeeds; any failure or interrupt exits non-zero and leaves
# the committed file untouched.
#
#   docs/measurements/C4.1/run_cb8.sh [--runtime-shaders]
#
# Refuses to start (exit 2) when any build input has uncommitted changes: crates/, the
# workspace Cargo.toml and Cargo.lock, rust-toolchain.toml and .cargo/. Also refuses when rustc
# is not the rust-toolchain.toml pin.
#
# --runtime-shaders: for a macOS machine without the Metal toolchain, where GPUI's shader build
# fails. Appends a temporary `gpui_apple/runtime_shaders` dependency to
# crates/omnia-bench/Cargo.toml for this run and afterwards restores the script's own saved
# copies of that file and Cargo.lock (on success, failure or interrupt). Refuses (exit 2) if the
# manifest already names `gpui_apple`.
#
# Exit status: 0 on success; 2 on a refusal; cargo's status on a failed run; 130 on SIGINT and
# 143 on SIGTERM. The temporary directory is always removed.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"
manifest="crates/omnia-bench/Cargo.toml"
lock="Cargo.lock"
out="docs/measurements/C4.1/cb8-raw.txt"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
build_inputs=(crates Cargo.toml "$lock" rust-toolchain.toml .cargo)

shaders=0
case "${1:-}" in
    "") ;;
    --runtime-shaders) shaders=1 ;;
    *) echo "usage: $0 [--runtime-shaders]" >&2; exit 2 ;;
esac

# Cleanup runs exactly once, from the EXIT trap. It restores the manifest and lock file only
# if this script saved them, removes the temporary directory, and keeps the exit status.
work=""
saved=0
cleanup() {
    local status=$?
    trap - EXIT INT TERM
    set +e
    if [ "$saved" -eq 1 ]; then
        if ! { cp "$work/Cargo.toml" "$manifest" && cp "$work/Cargo.lock" "$lock"; }; then
            echo "error: could not restore $manifest and $lock; saved copies kept in $work" >&2
            exit 1
        fi
    fi
    if [ -n "$work" ]; then
        rm -rf "$work"
    fi
    exit "$status"
}
trap cleanup EXIT
# A signal exits with 128 + its number; the EXIT trap then cleans up once.
trap 'exit 130' INT
trap 'exit 143' TERM

# Committed build inputs only.
if [ -n "$(git status --porcelain -- "${build_inputs[@]}")" ]; then
    echo "refusing: uncommitted changes in build inputs (${build_inputs[*]}); commit them first" >&2
    git status --short -- "${build_inputs[@]}" >&2
    exit 2
fi

# The pinned toolchain (rust-toolchain.toml) through rustup's proxies, never another cargo on
# PATH: refuse to run on any other rustc.
if [ -d "$HOME/.cargo/bin" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
pinned="$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)"
if ! rustc --version | grep -q "^rustc $pinned "; then
    echo "refusing: rustc is '$(rustc --version)', rust-toolchain.toml pins $pinned" >&2
    exit 2
fi

if [ "$shaders" -eq 1 ] && grep -q 'gpui_apple' "$manifest"; then
    echo "refusing: $manifest already names gpui_apple" >&2
    exit 2
fi

head_sha="$(git rev-parse HEAD)"
command=(cargo bench -p omnia-bench --bench circuit)
work="$(mktemp -d "${TMPDIR:-/tmp}/c41-cb8.XXXXXX")"

if [ "$shaders" -eq 1 ]; then
    cp "$manifest" "$work/Cargo.toml"
    cp "$lock" "$work/Cargo.lock"
    saved=1
    cat >>"$manifest" <<'TOML'

[target.'cfg(target_os = "macos")'.dependencies.gpui_apple]
git = "https://github.com/zed-industries/zed"
rev = "15d136bf8e72ae43b284183ec46940c009460f5c"
features = ["runtime_shaders"]
TOML
fi

# No comparison against an earlier local run: clear Criterion's saved CB8 baselines.
rm -rf "$target_dir"/criterion/cb8_*

governor="none (macOS has no CPU governor)"
if [ -r /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor ]; then
    governor="$(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor)"
fi

raw="$work/cb8-raw.txt"
{
    echo "# C4.1 CB8 raw output"
    echo "# date_utc: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "# head: $head_sha"
    echo "# build inputs: committed (${build_inputs[*]})"
    echo "# command: OMNIA_CIRCUIT_CASES=cb8 ${command[*]}"
    echo "# runtime_shaders_override: $shaders"
    echo "# machine: $(uname -sm) $(sysctl -n machdep.cpu.brand_string 2>/dev/null || true)"
    if mem="$(sysctl -n hw.memsize 2>/dev/null)"; then
        echo "# memory_bytes: $mem"
    elif [ -r /proc/meminfo ]; then
        echo "# memory: $(head -1 /proc/meminfo)"
    fi
    if command -v sw_vers >/dev/null 2>&1; then
        echo "# os: $(sw_vers -productName) $(sw_vers -productVersion) ($(sw_vers -buildVersion))"
    else
        echo "# os: $(uname -sr)"
    fi
    if command -v pmset >/dev/null 2>&1; then
        echo "# power: $(pmset -g batt | head -1)"
        echo "# power_mode: $(pmset -g | grep -E 'lowpowermode|powermode' | tr -s ' ' | paste -sd ';' - || true)"
    fi
    echo "# governor: $governor"
    echo "# rustc: $(rustc --version)"
    echo "# criterion baseline: cleared before the run (no change lines expected)"
} >"$raw"

OMNIA_CIRCUIT_CASES=cb8 "${command[@]}" 2>&1 | tee -a "$raw"

cp "$raw" "$out"
echo "wrote $out"
