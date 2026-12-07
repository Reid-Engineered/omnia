#!/usr/bin/env bash
# A3.4: exercise AINV1–AINV12 and Milestone A3 job, MCP subscription/AQ15, and atomic batch/cancellation checks.
set -euo pipefail
unset CDPATH
cd "$(dirname "$0")/../../.."

# Keep the crate defaults for each seed, including properties without an explicit count.
# Explicit with_cases configurations ignore PROPTEST_CASES.
unset PROPTEST_CASES PROPTEST_RNG_ALGORITHM PROPTEST_MAX_LOCAL_REJECTS \
    PROPTEST_MAX_GLOBAL_REJECTS PROPTEST_MAX_FLAT_MAP_REGENS PROPTEST_MAX_SHRINK_ITERS \
    PROPTEST_MAX_DEFAULT_SIZE_RANGE PROPTEST_MAX_SHRINK_TIME PROPTEST_FORK \
    PROPTEST_TIMEOUT PROPTEST_VERBOSE PROPTEST_DISABLE_FAILURE_PERSISTENCE OMNIA_BLESS_SCHEMAS OMNIA_BLESS_GOLDEN \
    OMNIA_BLESS_TRANSCRIPTS

printf 'A3.4 invariant checks\n'
printf 'commit=%s\n' "$(git rev-parse HEAD)"
printf 'date=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
rustc -Vv

printf '\n--- A1.1 Doc::fork property: 10 x 128 cases ---\n'
PROPTEST_CASES=1280 PROPTEST_RNG_SEED=1001 \
    cargo test --locked -p omnia-doc --lib a1_1_fork_equals_original_and_commits_identically

printf '\n--- AINV8 dependency check ---\n'
cargo test --locked -p xtask inv12_document_and_symbols_are_gpui_independent

printf '\n--- CLI and protocol contract checks ---\n'
cargo test --locked -p omnia-cli

printf '\n--- Agent: ten fixed seeds at each property’s default case count ---\n'
for seed in {1001..1010}; do
    printf '\n[PROPTEST_RNG_SEED=%s]\n' "$seed"
    PROPTEST_RNG_SEED="$seed" cargo test --locked -p omnia-agent
done
