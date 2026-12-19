#!/usr/bin/env bash
# One-command fixed ten-pass rotating Orion campaign for A1.10 (Milestone A1 gate: AB1, AB2).
# Follows canvas-plan.md section 2.1 (CPU-only run rules, owner decision 2026-11-17):
#   - reference hardware (Orion, Linux), AC power, `performance` governor
#   - other user apps closed, before/after condition snapshots
#   - 10 interleaved rotating repetitions over the frozen case list using an uninstrumented
#     latency binary (standard allocator), built directly from the recorded checkout
#   - separate `agent-mem-probe` binary run after timing for allocator-tracked peak heap bytes
#   - planned order written before timing; binaries and HEAD hashed before and verified after
#   - optional post-timing 10x Milestone A1 AINV test verification (pass --with-invariants)
set -euo pipefail
cd "$(dirname "$0")/../../.."

run_invariants=0
for arg in "$@"; do
    case "$arg" in
        --with-invariants) run_invariants=1 ;;
        -h|--help)
            cat <<'EOF'
Usage: bash docs/measurements/A1.10/run.sh [--with-invariants]

Runs the frozen 10-pass rotating AB1/AB2 campaign on Orion under canvas-plan.md section 2.1.
Both the uninstrumented latency binary and the separate `agent-mem-probe` binary are built
from the current checkout. Pass --with-invariants to also execute the 10x Milestone A1 AINV
suite after timing completes.
EOF
            exit 0
            ;;
        *)
            printf 'Preflight refused: unknown argument: %s\n' "$arg" >&2
            exit 2
            ;;
    esac
done

phase=Preflight
fail() { printf '%s refused: %s\n' "$phase" "$*" >&2; exit 1; }

# All refusal checks precede creation of any evidence directory.
for tool in date cat ps uname lscpu free rustc cargo sha256sum git find sort xargs timeout python3 tar mktemp mkdir; do
    command -v "$tool" >/dev/null || fail "missing tool: $tool"
done
[[ $(uname -s) == Linux ]] || fail 'requires Linux on Orion'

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

extract_bench_exe() {
    python3 -c '
import json, sys
paths = []
for line in sys.stdin:
    line = line.strip()
    if not line.startswith("{"):
        continue
    msg = json.loads(line)
    if msg.get("reason") == "compiler-artifact" and msg.get("target", {}).get("name") == "agent":
        exe = msg.get("executable")
        if exe:
            paths.append(exe)
if len(paths) != 1:
    raise SystemExit(f"expected 1 agent executable, got {paths}")
print(paths[0])
'
}

check_checkout_clean() {
    local dirty
    dirty=$(git status --porcelain -- . ':!docs/measurements/A1.10/attempt-*')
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

# Build and freeze both binaries from this clean checkout before creating any attempt directory.
build_json=$(cargo bench -p omnia-bench --bench agent --no-run --locked --offline --message-format=json 2>/dev/null) ||
    build_json=$(cargo bench -p omnia-bench --bench agent --no-run --locked --message-format=json) ||
    fail 'failed to build uninstrumented omnia-bench agent bench'
verify_checkout_frozen 'latency binary build'
binary=$(printf '%s\n' "$build_json" | extract_bench_exe)
[[ -x $binary ]] || fail "built latency binary is not executable: $binary"

mem_build_json=$(cargo bench -p omnia-bench --bench agent --features agent-mem-probe --no-run --locked --offline --message-format=json 2>/dev/null) ||
    mem_build_json=$(cargo bench -p omnia-bench --bench agent --features agent-mem-probe --no-run --locked --message-format=json) ||
    fail 'failed to build agent-mem-probe bench'
verify_checkout_frozen 'memory-probe binary build'
mem_binary=$(printf '%s\n' "$mem_build_json" | extract_bench_exe)
[[ -x $mem_binary ]] || fail "built memory-probe binary is not executable: $mem_binary"

base=docs/measurements/A1.10
attempt=$(mktemp -d "$base/attempt-XXXXXXXX")
evidence=$attempt/raw
complete=0
phase=Campaign
trap 'if (( complete == 0 )); then printf "INCOMPLETE\n" > "$attempt/status.txt"; printf "Campaign incomplete; retained in %s\n" "$attempt" >&2; fi' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir -p "$evidence" "$attempt/criterion"
printf 'INCOMPLETE\n' > "$attempt/status.txt"

conditions() {
    date -Is
    for supply in "${supplies[@]}"; do
        [[ ! -r $supply/uevent ]] || grep -v '^POWER_SUPPLY_SERIAL_NUMBER=' "$supply/uevent" || true
    done
    cat "${governors[@]}"
    if command -v powerprofilesctl >/dev/null; then
        powerprofilesctl get
    else
        printf 'power profile: unavailable\n'
    fi
    cat /proc/loadavg
    ps -eo pid,ppid,comm,pcpu,comm --sort=-pcpu
}

bin_sha_before=$(sha256sum "$binary")
mem_bin_sha_before=$(sha256sum "$mem_binary")
{
    uname -srm
    lscpu
    free -h
    cat /sys/class/dmi/id/product_name 2>/dev/null || true
    cat /etc/os-release
    rustc -Vv
    cargo -V
    printf 'LATENCY_BIN=%s\n' "$bin_sha_before"
    printf 'MEM_PROBE_BIN=%s\n' "$mem_bin_sha_before"
    printf 'HEAD=%s\n' "$head_before"
    git status --short -- . ':!docs/measurements/A1.10/attempt-*'
    find crates/omnia-doc crates/omnia-symbols crates/omnia-agent -type f -print0 | sort -z | xargs -0 sha256sum
    sha256sum \
        crates/omnia-bench/Cargo.toml \
        crates/omnia-bench/src/generate.rs \
        crates/omnia-bench/benches/agent.rs \
        docs/measurements/A1.10/run.sh \
        docs/measurements/A1.10/run.ps1 \
        docs/measurements/A1.10/summarize.py
} > "$evidence/machine.txt" 2>&1

# Frozen case list; mirrors CASES in crates/omnia-bench/benches/agent.rs.
cases=(inspect_summary_10k preview_move_100_10k)
planned=()
for pass in {1..10}; do
    for offset in "${!cases[@]}"; do
        name=${cases[$(((pass - 1 + offset) % ${#cases[@]}))]}
        planned+=("$(printf '%02d-%s' "$pass" "$name")")
    done
done
printf '%s\n' "${planned[@]}" > "$evidence/planned-order.txt"

for tag in "${planned[@]}"; do
    name=${tag#*-}
    check_power
    conditions > "$evidence/$tag.before.txt"
    printf '%s %s\n' "$(date -Is)" "$tag" >> "$evidence/order.txt"
    result=0
    OMNIA_AGENT_CASE="$name" \
    OMNIA_AGENT_CSV="$evidence/$tag.csv" \
    CRITERION_HOME="$attempt/criterion" \
        timeout --signal=TERM --kill-after=5s 180s \
        "$binary" --bench --exact "$name" --noplot \
        > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$?
    conditions > "$evidence/$tag.after.txt"
    (( result == 0 )) || {
        printf "Latency invocation failed (%s): %s; incomplete campaign\n" "$result" "$tag" >&2
        exit "$result"
    }
    check_power
done

# Separate post-timing allocator-tracked peak heap probe on the identical frozen workload.
for name in "${cases[@]}"; do
    result=0
    OMNIA_AGENT_CASE="$name" \
    OMNIA_AGENT_MEM_CSV="$evidence/memory-$name.csv" \
        timeout --signal=TERM --kill-after=5s 180s \
        "$mem_binary" --test \
        > "$evidence/memory-$name.stdout.txt" 2> "$evidence/memory-$name.stderr.txt" || result=$?
    (( result == 0 )) || {
        printf "Memory probe failed (%s): %s; incomplete campaign\n" "$result" "$name" >&2
        exit "$result"
    }
done

bin_sha_after=$(sha256sum "$binary")
mem_bin_sha_after=$(sha256sum "$mem_binary")
head_after=$(git rev-parse HEAD)
{
    printf 'LATENCY_BIN=%s\n' "$bin_sha_after"
    printf 'MEM_PROBE_BIN=%s\n' "$mem_bin_sha_after"
    printf 'HEAD=%s\n' "$head_after"
    git status --short -- . ':!docs/measurements/A1.10/attempt-*'
} > "$evidence/preserved.txt"
[[ $bin_sha_before == "$bin_sha_after" ]] || fail 'latency binary sha256 changed during campaign'
[[ $mem_bin_sha_before == "$mem_bin_sha_after" ]] || fail 'memory-probe binary sha256 changed during campaign'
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
python3 "$base/summarize.py" "$attempt/raw.tar.gz" > "$attempt/summary.txt"

if (( run_invariants == 1 )); then
    inv_log=$attempt/invariants-10x.txt
    {
        printf '=== Milestone A1 AINV 10x verification (post-timing) ===\n'
        printf 'commit=%s\n' "$head_after"
        printf 'date=%s\n' "$(date -Is)"
        printf '\n--- A1.1 Doc::fork proptest (10x = 1280 cases via PROPTEST_CASES) ---\n'
        PROPTEST_CASES=1280 cargo test --locked -p omnia-doc --lib a1_1_fork_equals_original_and_commits_identically
        printf '\n--- AINV8 (INV12 GPUI independence) ---\n'
        cargo test --locked -p xtask inv12_document_and_symbols_are_gpui_independent
        printf '\n--- omnia-cli AINV7 / AINV11 / ATC-mcp / contract ---\n'
        cargo test --locked -p omnia-cli
        printf '\n--- omnia-agent full lib suite across 10 distinct PROPTEST_RNG_SEEDs (10x cases per proptest) ---\n'
        for seed in 1001 1002 1003 1004 1005 1006 1007 1008 1009 1010; do
            printf '\n[PROPTEST_RNG_SEED=%s]\n' "$seed"
            PROPTEST_RNG_SEED="$seed" cargo test --locked -p omnia-agent --lib
        done
    } > "$inv_log" 2>&1
    printf '10x AINV log written to %s\n' "$inv_log"
fi

printf 'complete (conditions require separate human review)\n' > "$attempt/status.txt"
complete=1
trap - EXIT INT TERM

cat "$attempt/summary.txt"
printf 'Campaign retained in %s\n' "$attempt"
