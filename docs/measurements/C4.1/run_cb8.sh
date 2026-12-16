#!/bin/sh
# C4.1 CB8 development-machine run (non-reference; certifies nothing). Runs only the CB8 group
# of benches/circuit.rs from the committed code. On a macOS machine without the Metal
# toolchain, GPUI's shader build fails; pass --runtime-shaders to append a temporary
# `gpui_apple/runtime_shaders` dependency to crates/omnia-bench/Cargo.toml for this run and
# restore Cargo.toml and Cargo.lock afterwards. The bench code is not edited.
set -eu
cd "$(git rev-parse --show-toplevel)"
out="docs/measurements/C4.1/cb8-raw.txt"
restore() { git checkout -- crates/omnia-bench/Cargo.toml Cargo.lock; }
if [ "${1:-}" = "--runtime-shaders" ]; then
    trap restore EXIT
    printf '\n[target.%s.dependencies.gpui_apple]\ngit = "https://github.com/zed-industries/zed"\nrev = "15d136bf8e72ae43b284183ec46940c009460f5c"\nfeatures = ["runtime_shaders"]\n' \
        "'cfg(target_os = \"macos\")'" >> crates/omnia-bench/Cargo.toml
fi
OMNIA_CIRCUIT_CASES=cb8 cargo bench -p omnia-bench --bench circuit 2>&1 | tee "$out"
