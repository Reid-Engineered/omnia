#!/usr/bin/env bash
# One-command P3.1 reference campaign for PB1-PB5 plus B1, B9, UB10, AB2 and
# INV7 regression checks, for the Orion reference laptop (HP1).
# Follows canvas-plan.md section 2.1 (owner decisions 2026-11-17/2026-11-20):
#   - Orion (Linux), AC power, `performance` governor, other user apps closed
#   - 10 interleaved, rotating repetitions over the frozen 11-case list below
#   - binaries built once from the recorded clean checkout and hashed before
#     and after; planned order written before the first timed run
#   - GUI steps (B1 `bench start`, B9/INV7 `bench run` on embedded-10k) run in
#     the owner's Wayland session, after timing
# Usage (from the repository root, in a Wayland session on Orion):
#   bash docs/measurements/P3.1/run.sh
# The attempt directory (docs/measurements/P3.1/attempt-*) is retained either
# way; status.txt reads INCOMPLETE until every step finishes. Nothing here
# certifies a budget: the owner accepts or blocks HP1 after reviewing the
# attempt's summary.txt and condition snapshots.
set -euo pipefail
cd "$(dirname "$0")/../../.."

phase=Preflight
fail() { printf '%s refused: %s\n' "$phase" "$*" >&2; exit 1; }

for tool in date cat ps uname lscpu free rustc cargo sha256sum git timeout python3 tar mktemp awk seq cmp kscreen-doctor sleep; do
    command -v "$tool" >/dev/null || fail "missing tool: $tool"
done
[[ $(uname -s) == Linux ]] || fail 'requires Linux on Orion (use run.ps1 on Windows; it certifies nothing)'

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
[[ ${XDG_SESSION_TYPE:-} == wayland && -n ${WAYLAND_DISPLAY:-} ]] || fail 'requires the owner Wayland session'
original_scale=$(kscreen-doctor --json | python3 -c '
import json, sys
print(next(o["scale"] for o in json.load(sys.stdin)["outputs"] if o["name"] == "eDP-1"))')
[[ $original_scale =~ ^[0-9]+(\.[0-9]+)?$ ]] || fail 'invalid panel scale'

extract_exe() { # $1 = bench target name, reads cargo json on stdin
    python3 -c '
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

check_checkout_clean() {
    local dirty
    dirty=$(git status --porcelain -- . ':!docs/measurements/P3.1/attempt-*')
    [[ -z $dirty ]] || fail "working tree is not clean: ${dirty//$'\n'/; }"
}

# Preparation can be reviewed before these lanes finish; certification cannot.
python3 - <<'PY'
from pathlib import Path
import re
for file, task in (("ui-roadmap.md", "U2.8"), ("mcp-roadmap.md", "A1.10")):
    heading = next(line for line in Path(file).read_text().splitlines() if line.startswith(f"### {task} "))
    if not re.search(r"· done(?:$|[ (])", heading):
        raise SystemExit(f"Preflight refused: dependency {task} is not done: {heading}")
PY
head_before=$(git rev-parse HEAD)
check_checkout_clean
verify_frozen() {
    [[ $head_before == "$(git rev-parse HEAD)" ]] || fail "git HEAD changed during $1"
    check_checkout_clean
}

build_bench() { # $1 = target, $2... = extra cargo args; prints executable path
    local target=$1; shift
    local json
    json=$(cargo bench -p omnia-bench --bench "$target" "$@" --no-run --locked --offline --message-format=json 2>/dev/null) ||
    json=$(cargo bench -p omnia-bench --bench "$target" "$@" --no-run --locked --message-format=json) ||
        fail "failed to build bench: $target $*"
    printf '%s\n' "$json" | extract_exe "$target"
}

phase=Build
parts_bin=$(build_bench parts);            verify_frozen 'parts build'
parts_doc_bin=$(build_bench parts_doc);    verify_frozen 'parts_doc build'
agent_bin=$(build_bench agent);            verify_frozen 'agent build'
agent_mem_bin=$(build_bench agent --features agent-mem-probe); verify_frozen 'agent-mem-probe build'
bench_json=$(cargo build --release -p omnia-bench --locked --offline --message-format=json 2>/dev/null) ||
bench_json=$(cargo build --release -p omnia-bench --locked --message-format=json) ||
    fail 'failed to build omnia-bench binary'
verify_frozen 'omnia-bench build'
bench_bin=$(printf '%s\n' "$bench_json" | extract_exe omnia-bench)
for b in "$parts_bin" "$parts_doc_bin" "$agent_bin" "$agent_mem_bin" "$bench_bin"; do
    [[ -x $b ]] || fail "built binary is not executable: $b"
done

base=docs/measurements/P3.1
# Stage all per-run outputs, scratch fixtures and Criterion files under /tmp (outside $HOME)
# during timed runs so desktop file indexers (Baloo) do not contend with the CPU while
# measuring, then retain the finished attempt directory under docs/measurements/P3.1/.
tmp_root=$(mktemp -d "${TMPDIR:-/tmp}/omnia-p31-tmp.XXXXXXXX")
attempt=$tmp_root/attempt
evidence=$attempt/raw
criterion_dir=$tmp_root/criterion
mkdir -p "$evidence" "$criterion_dir"
export TMPDIR="$tmp_root"
retained_attempt=
retain_attempt() {
    if [[ -z $retained_attempt && -d $attempt ]]; then
        retained_attempt=$(mktemp -d "$base/attempt-XXXXXXXX")
        cp -a "$attempt/." "$retained_attempt/"
    fi
}
complete=0
phase=Campaign
cleanup() {
    kscreen-doctor "output.eDP-1.scale.$original_scale" >/dev/null 2>&1 || true
    if (( complete == 0 )); then
        conditions > "$attempt/conditions-exit.txt" 2>&1 || true
        printf "INCOMPLETE\n" > "$attempt/status.txt"
        retain_attempt || true
        printf "Campaign incomplete; retained in %s\n" "${retained_attempt:-$attempt}" >&2
    fi
    rm -rf "$tmp_root" >/dev/null 2>&1 || true
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
printf 'INCOMPLETE\n' > "$attempt/status.txt"

conditions() {
    date -Is
    kscreen-doctor --json
    local supply
    for supply in "${supplies[@]}"; do
        [[ ! -r $supply/uevent ]] || grep -v '^POWER_SUPPLY_SERIAL_NUMBER=' "$supply/uevent" || true
    done
    cat "${governors[@]}"
    if command -v powerprofilesctl >/dev/null; then powerprofilesctl get; else printf 'power profile: unavailable\n'; fi
    cat /proc/loadavg
    ps -eo pid,ppid,comm,pcpu,comm --sort=-pcpu
}

hash_binaries() {
    sha256sum "$parts_bin" "$parts_doc_bin" "$agent_bin" "$agent_mem_bin" "$bench_bin"
}
hash_binaries > "$attempt/binaries-before.sha256"
sha_of() { sha256sum "$1" | awk '{print $1"  "$2}'; }
{
    uname -srm; lscpu; free -h
    cat /sys/class/dmi/id/product_name 2>/dev/null || true
    cat /etc/os-release; rustc -Vv; cargo -V
    printf 'HEAD=%s\n' "$head_before"
    printf 'PARTS_BIN=%s\n' "$(sha_of "$parts_bin")"
    printf 'PARTS_DOC_BIN=%s\n' "$(sha_of "$parts_doc_bin")"
    printf 'AGENT_BIN=%s\n' "$(sha_of "$agent_bin")"
    printf 'AGENT_MEM_BIN=%s\n' "$(sha_of "$agent_mem_bin")"
    printf 'BENCH_BIN=%s\n' "$(sha_of "$bench_bin")"
    git status --short -- . ':!docs/measurements/P3.1/attempt-*'
    sha256sum crates/omnia-bench/benches/parts.rs crates/omnia-bench/benches/parts_doc.rs \
        crates/omnia-bench/benches/agent.rs crates/omnia-bench/src/generate.rs \
        crates/omnia-bench/src/ui.rs \
        docs/measurements/P3.1/run.sh docs/measurements/P3.1/summarize.py
} > "$attempt/machine.txt" 2>&1
conditions > "$attempt/conditions-before.txt"

# Frozen case list (fixed before the first timed run). Dispatch:
#   pb1_*|pb2_*|pb3_* -> parts bench, pb4_*|pb5_* -> parts_doc bench,
#   preview_move_100_10k -> agent bench (AB2).
cases=(pb1_builtin_init pb2_opart_opamp pb2_opart_1mib pb3_olib_500_index pb3_dir_500_index
       pb4_save_embedded_10k pb4_save_unmodelled_10k pb4_load_embedded_10k pb4_load_unmodelled_10k
       pb5_set_param_embedded_10k preview_move_100_10k)
planned=()
for rep in $(seq 1 10); do
    for slot in "${!cases[@]}"; do
        planned+=("$(printf 'rep%02d-%s' "$rep" "${cases[$(((rep - 1 + slot) % ${#cases[@]}))]}")")
    done
done
printf '%s\n' "${planned[@]}" > "$attempt/planned-order.txt"
: > "$attempt/order.txt"
# Freeze GUI order too, before any measurements (B1, B9/INV7, UB10 on embedded-10k).
gui_cases=(start pan zoom ui-open ui-save ui-autosave)
for scale in 100 125; do
    for rep in $(seq 1 10); do
        for slot in "${!gui_cases[@]}"; do
            printf 's%s/rep%02d-%s\n' "$scale" "$rep" "${gui_cases[$(((rep - 1 + slot) % ${#gui_cases[@]}))]}"
        done
    done
done > "$attempt/gui-planned-order.txt"
: > "$attempt/gui-order.txt"

run_timed() { # $1 = tag, $2 = case
    local tag=$1 name=$2 result=0
    check_power
    printf '%s %s\n' "$(date -Is)" "$tag" >> "$attempt/order.txt"
    case $name in
        pb1_*|pb2_*|pb3_*)
            OMNIA_PARTS_CASE="$name" OMNIA_PARTS_CSV="$evidence/$tag.csv" CRITERION_HOME="$criterion_dir" \
                timeout --signal=TERM --kill-after=5s 300s "$parts_bin" --bench --exact "$name" --noplot \
                --warm-up-time 0.5 --measurement-time 1 --sample-size 10 \
                > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$? ;;
        pb4_*|pb5_*)
            OMNIA_PARTS_DOC_CASE="$name" OMNIA_PARTS_DOC_CSV="$evidence/$tag.csv" CRITERION_HOME="$criterion_dir" \
                timeout --signal=TERM --kill-after=5s 300s "$parts_doc_bin" --bench --exact "$name" --noplot \
                --warm-up-time 0.5 --measurement-time 1 --sample-size 10 \
                > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$? ;;
        preview_move_100_10k)
            OMNIA_AGENT_CASE="$name" OMNIA_AGENT_CSV="$evidence/$tag.csv" CRITERION_HOME="$criterion_dir" \
                timeout --signal=TERM --kill-after=5s 300s "$agent_bin" --bench --exact "$name" --noplot \
                > "$evidence/$tag.stdout.txt" 2> "$evidence/$tag.stderr.txt" || result=$? ;;
        *) fail "unknown case: $name" ;;
    esac
    (( result == 0 )) || { printf 'Timed invocation failed (%s): %s; incomplete campaign\n' "$result" "$tag" >&2; exit "$result"; }
}

for tag in "${planned[@]}"; do
    run_timed "$tag" "${tag:6}"
done

# AB2 peak extra heap: separate allocator-tracked probe binary, after timing.
result=0
OMNIA_AGENT_CASE=preview_move_100_10k OMNIA_AGENT_MEM_CSV="$evidence/memory-preview_move_100_10k.csv" \
    timeout --signal=TERM --kill-after=5s 300s "$agent_mem_bin" --test \
    > "$evidence/memory-preview_move_100_10k.stdout.txt" 2> "$evidence/memory-preview_move_100_10k.stderr.txt" || result=$?
(( result == 0 )) || { printf 'Memory probe failed (%s); incomplete campaign\n' "$result" >&2; exit "$result"; }

# Fullscreen native-panel GUI regressions at both protocol scales.
export OMNIA_BENCH_FULLSCREEN=1
for scale in 100 125; do
    if [[ $scale == 100 ]]; then factor=1; size=1920x1080; else factor=1.25; size=1536x864; fi
    kscreen-doctor "output.eDP-1.scale.$factor"
    sleep 3
    mkdir "$attempt/s$scale"
    for rep in $(seq 1 10); do
        for slot in "${!gui_cases[@]}"; do
            script=${gui_cases[$(((rep - 1 + slot) % ${#gui_cases[@]}))]}
            tag=$(printf 's%s/rep%02d-%s' "$scale" "$rep" "$script")
            check_power
            conditions > "$attempt/$tag.before.txt"
            printf '%s\n' "$tag" >> "$attempt/gui-order.txt"
            case $script in
                start)
                    timeout --kill-after=5s 660s "$bench_bin" start --sheet empty --runs 10 --size "$size" \
                        --json "$attempt/$tag.json" > "$attempt/$tag.stdout.txt" 2> "$attempt/$tag.stderr.txt" ;;
                pan|zoom)
                    timeout --kill-after=5s 300s "$bench_bin" run --sheet embedded-10k --script "$script" \
                        --frames 120 --warmup 20 --size "$size" --json "$attempt/$tag.json" \
                        > "$attempt/$tag.stdout.txt" 2> "$attempt/$tag.stderr.txt" ;;
                ui-open)
                    timeout --kill-after=5s 240s "$bench_bin" ui --sheet embedded-10k --script open \
                        --iterations 5 --warmup 1 --size "$size" --json "$attempt/$tag.json" \
                        > "$attempt/$tag.stdout.txt" 2> "$attempt/$tag.stderr.txt" ;;
                ui-save)
                    timeout --kill-after=5s 240s "$bench_bin" ui --sheet embedded-10k --script save \
                        --iterations 20 --warmup 2 --size "$size" --json "$attempt/$tag.json" \
                        > "$attempt/$tag.stdout.txt" 2> "$attempt/$tag.stderr.txt" ;;
                ui-autosave)
                    timeout --kill-after=5s 240s "$bench_bin" ui --sheet embedded-10k --script autosave \
                        --iterations 20 --warmup 2 --size "$size" --json "$attempt/$tag.json" \
                        > "$attempt/$tag.stdout.txt" 2> "$attempt/$tag.stderr.txt" ;;
                *) fail "unknown GUI case: $script" ;;
            esac
            check_power
            conditions > "$attempt/$tag.after.txt"
        done
    done
done

conditions > "$attempt/conditions-after.txt"
{
    printf 'PARTS_BIN=%s\n' "$(sha_of "$parts_bin")"
    printf 'PARTS_DOC_BIN=%s\n' "$(sha_of "$parts_doc_bin")"
    printf 'AGENT_BIN=%s\n' "$(sha_of "$agent_bin")"
    printf 'AGENT_MEM_BIN=%s\n' "$(sha_of "$agent_mem_bin")"
    printf 'BENCH_BIN=%s\n' "$(sha_of "$bench_bin")"
    printf 'HEAD=%s\n' "$(git rev-parse HEAD)"
} > "$attempt/preserved.txt"
hash_binaries > "$attempt/binaries-after.sha256"
cmp "$attempt/binaries-before.sha256" "$attempt/binaries-after.sha256" || fail 'binaries changed during campaign'
check_power
verify_frozen 'campaign'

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
' "$attempt/raw.tar.gz" "$attempt" raw s100 s125
PYTHONDONTWRITEBYTECODE=1 python3 -B "$base/summarize.py" "$attempt" --reference > "$attempt/summary.txt"

printf 'complete (budgets require separate HP1 human review)\n' > "$attempt/status.txt"
retain_attempt
complete=1
cat "$retained_attempt/summary.txt"
printf 'Campaign retained in %s\n' "$retained_attempt"
