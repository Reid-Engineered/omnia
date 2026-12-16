#!/usr/bin/env bash
# C4.1 CB8 development-machine run (non-reference; certifies nothing).
#
# Runs only the CB8 group of crates/omnia-bench/benches/circuit.rs from committed code
# (`OMNIA_CIRCUIT_CASES=cb8`) and writes docs/measurements/C4.1/cb8-raw.txt with a provenance
# header (UTC date, HEAD, command, machine, toolchain). The raw file is replaced only when the
# whole run succeeds; any failure exits non-zero and leaves the committed file untouched.
#
#   docs/measurements/C4.1/run_cb8.sh [--runtime-shaders]
#
# --runtime-shaders: for a macOS machine without the Metal toolchain, where GPUI's shader build
# fails. Appends a temporary `gpui_apple/runtime_shaders` dependency to
# crates/omnia-bench/Cargo.toml for this run, and restores the script's own saved copies of that
# file and Cargo.lock afterwards (on success, failure or interrupt). It refuses to start if either
# file has uncommitted changes or the manifest already names `gpui_apple`.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"
manifest="crates/omnia-bench/Cargo.toml"
lock="Cargo.lock"
out="docs/measurements/C4.1/cb8-raw.txt"
target_dir="${CARGO_TARGET_DIR:-$root/target}"

shaders=0
case "${1:-}" in
    "") ;;
    --runtime-shaders) shaders=1 ;;
    *) echo "usage: $0 [--runtime-shaders]" >&2; exit 2 ;;
esac

# Committed code only: no uncommitted changes under crates/ or in the lock file.
if [ -n "$(git status --porcelain -- crates "$lock")" ]; then
    echo "refusing: uncommitted changes under crates/ or in $lock; commit or stash them first" >&2
    git status --short -- crates "$lock" >&2
    exit 2
fi

work="$(mktemp -d)"
restore() {
    status=$?
    if [ "$shaders" -eq 1 ]; then
        cp "$work/Cargo.toml" "$manifest"
        cp "$work/Cargo.lock" "$lock"
    fi
    rm -rf "$work"
    exit "$status"
}
trap restore EXIT INT TERM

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

head_sha="$(git rev-parse HEAD)"
command=(cargo bench -p omnia-bench --bench circuit)

if [ "$shaders" -eq 1 ]; then
    if grep -q 'gpui_apple' "$manifest"; then
        echo "refusing: $manifest already names gpui_apple" >&2
        exit 2
    fi
    cp "$manifest" "$work/Cargo.toml"
    cp "$lock" "$work/Cargo.lock"
    cat >>"$manifest" <<'TOML'

[target.'cfg(target_os = "macos")'.dependencies.gpui_apple]
git = "https://github.com/zed-industries/zed"
rev = "15d136bf8e72ae43b284183ec46940c009460f5c"
features = ["runtime_shaders"]
TOML
fi

# No comparison against an earlier local run: clear Criterion's saved CB8 baselines.
rm -rf "$target_dir"/criterion/cb8_*

raw="$work/cb8-raw.txt"
{
    echo "# C4.1 CB8 raw output"
    echo "# date_utc: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "# head: $head_sha"
    echo "# command: OMNIA_CIRCUIT_CASES=cb8 ${command[*]}"
    echo "# runtime_shaders_override: $shaders"
    echo "# machine: $(uname -sm) $(sysctl -n machdep.cpu.brand_string 2>/dev/null || true)"
    if command -v sw_vers >/dev/null 2>&1; then
        echo "# os: $(sw_vers -productName) $(sw_vers -productVersion) ($(sw_vers -buildVersion))"
    fi
    if command -v pmset >/dev/null 2>&1; then
        echo "# power: $(pmset -g batt | head -1)"
    fi
    echo "# rustc: $(rustc --version)"
    echo "# criterion baseline: cleared before the run (no change lines expected)"
} >"$raw"

OMNIA_CIRCUIT_CASES=cb8 "${command[@]}" 2>&1 | tee -a "$raw"

cp "$raw" "$out"
echo "wrote $out"
