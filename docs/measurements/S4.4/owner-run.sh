#!/usr/bin/env bash
# S4.4 Milestone S4 final Orion certification campaign (HS4), run under canvas plan 2.1.
# Run only after the S4.4 preparation PR merges into main (checks out and builds origin/main).
#
# Usage:
#   bash docs/measurements/S4.4/owner-run.sh --check   # preflight only; changes nothing
#   bash docs/measurements/S4.4/owner-run.sh           # full S4.4 Orion campaign (~45 min)
#
# Remote start (with owner approval, lid open, panel active/unlocked, AC power):
#   umask 077; cat > /run/user/$UID/s44-pw
#   systemd-run --user --collect --unit=omnia-s44-owner \
#       -E OWNER_RUN_PASSFILE=/run/user/$UID/s44-pw \
#       bash ~/omnia/docs/measurements/S4.4/owner-run.sh --remote

main() {
    set -euo pipefail
    trap '' HUP
    if [[ -d "${HOME:-}/.cargo/bin" ]]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
    unset RUSTUP_TOOLCHAIN RUSTC RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER \
        CARGO CARGO_BUILD_RUSTC CARGO_BUILD_RUSTC_WRAPPER CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER

    local root check=0 remote=0 arg
    root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
    for arg in "$@"; do
        case $arg in
            --check) check=1 ;;
            --remote) remote=1 ;;
            *) echo "usage: owner-run.sh [--check] [--remote]" >&2; return 2 ;;
        esac
    done
    if ((remote)) && [[ -n ${OWNER_RUN_PASSFILE:-} ]]; then
        trap 'rm -f -- "$OWNER_RUN_PASSFILE"' EXIT
    fi

    local blockers=() supply mains=0 busy tool
    if ((remote == 0)) && [[ -n ${SSH_CONNECTION:-}${SSH_TTY:-} ]]; then
        blockers+=("started over SSH: run at Orion's desk, or pass --remote")
    fi
    if ((remote && !check)) && [[ ! -r ${OWNER_RUN_PASSFILE:-} ]]; then
        blockers+=("--remote needs OWNER_RUN_PASSFILE naming a readable sudo password file (--check does not)")
    fi
    if [[ ${XDG_SESSION_TYPE:-} != wayland ]]; then
        blockers+=("not in the local Wayland session (XDG_SESSION_TYPE=${XDG_SESSION_TYPE:-unset})")
    fi
    if ! grep -q 'i5-7300U' /proc/cpuinfo; then
        blockers+=("not Orion (expected Core i5-7300U)")
    fi
    for supply in /sys/class/power_supply/*; do
        if [[ $(cat "$supply/type" 2>/dev/null) == Mains && $(cat "$supply/online" 2>/dev/null) == 1 ]]; then
            mains=1
        fi
    done
    if ((mains == 0)); then blockers+=("AC power is not connected"); fi
    busy=$(busy_processes)
    if [[ -n $busy ]]; then
        blockers+=("close these first (T3 Code, coding agents, builds):"$'\n'"$busy")
    fi
    if [[ -n $(git -C "$root" status --porcelain) ]]; then
        blockers+=("the checkout at $root is not clean (untracked files count too)")
    fi
    for tool in kscreen-doctor kde-inhibit qdbus6 balooctl6 python3 cargo rustc sudo tee ldd; do
        if ! command -v "$tool" >/dev/null; then blockers+=("missing $tool"); fi
    done

    local pinned_channel rustc_v
    pinned_channel=$(python3 -c '
import tomllib, sys
with open(sys.argv[1], "rb") as f:
    print(tomllib.load(f)["toolchain"]["channel"])
' "$root/rust-toolchain.toml" 2>/dev/null || true)
    rustc_v=$(rustc --version 2>/dev/null || true)
    if [[ -z $pinned_channel || $rustc_v != "rustc $pinned_channel "* ]]; then
        blockers+=("expected rustc $pinned_channel from rust-toolchain.toml, got '$rustc_v'")
    fi

    if ((${#blockers[@]})); then
        printf 'owner-run: not ready\n' >&2
        printf '  - %s\n' "${blockers[@]}" >&2
        return 2
    fi
    if ((check)); then
        echo "owner-run: ready (preflight only; nothing changed)"
        return 0
    fi

    local out final
    final="$HOME/omnia-s44-owner-$(date -u +%Y%m%dT%H%M%SZ)"
    out=$(mktemp -d /tmp/omnia-s44-live.XXXXXX)
    mkdir -p "$final"
    exec 3>&1 4>&2
    exec > >(exec tee -i --output-error=warn -a "$out/owner-run.log") 2>&1
    local tee_pid=$!
    echo "owner-run: live output $out; copied to $final after completion"

    git -C "$root" fetch --quiet origin main
    git -C "$root" checkout --quiet --detach origin/main
    local commit
    commit=$(git -C "$root" rev-parse HEAD)

    # Resolve or build SD12 libngspice.so before timing starts.
    local ngspice_lib="${OMNIA_NGSPICE_LIB:-}"
    if [[ -z $ngspice_lib ]]; then
        for cand in \
            "/tmp/omnia-ngspice-local/libngspice.so" \
            "/tmp/omnia-s23-ngspice/libngspice.so" \
            "/tmp/omnia-s03-ngspice/install-linux/lib/libngspice.so" \
            "/tmp/omnia-ngspice-build/out/libngspice.so"; do
            if [[ -f $cand ]]; then
                ngspice_lib=$cand
                break
            fi
        done
    fi
    if [[ -z $ngspice_lib ]]; then
        local ngspice_out="/tmp/omnia-s44-ngspice"
        mkdir -p "$ngspice_out"
        (cd "$root" && bash scripts/build-ngspice.sh --out "$ngspice_out")
        ngspice_lib="$ngspice_out/libngspice.so"
    fi
    if [[ ! -f $ngspice_lib ]]; then
        echo "owner-run: missing SD12 libngspice.so at $ngspice_lib" >&2
        return 2
    fi

    # Warm cargo cache offline if possible, fallback online once before timing.
    if ! (cd "$root" && cargo fetch --locked --offline >/dev/null 2>&1); then
        (cd "$root" && cargo fetch --locked >/dev/null)
    fi

    echo "owner-run: building origin/main $commit (omnia-bench, omnia-ngspice-worker, sim bench)"
    (cd "$root" && cargo build --locked --release -p omnia-bench -p omnia-ngspice-worker)
    local sim_bench_bin
    sim_bench_bin=$(
        cd "$root" && cargo bench --locked -p omnia-bench --bench sim --no-run --message-format=json \
        | python3 -c '
import json, sys
for line in sys.stdin:
    if not line.startswith("{"): continue
    msg = json.loads(line)
    t = msg.get("target", {})
    if msg.get("reason") == "compiler-artifact" and t.get("name") == "sim" and "bench" in t.get("kind", []):
        exe = msg.get("executable")
        if exe:
            print(exe)
            sys.exit(0)
sys.exit(1)
'
    )
    local bench_bin="$root/target/release/omnia-bench"
    local worker_bin="$root/target/release/omnia-ngspice-worker"
    (cd "$root" && bash scripts/build-ngspice.sh --audit "$ngspice_lib" "$worker_bin")

    local governors tailscale_was mode=desk
    governors=$(grep -H . /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor)
    tailscale_was=$(systemctl is-active tailscaled 2>/dev/null || true)
    if ((remote)); then
        mode="remote: tailscaled kept running ($tailscale_was)"
        tailscale_was="kept running ($tailscale_was)"
    fi
    {
        echo "mode: $mode"
        echo "commit $commit"
        echo "rustc $(rustc --version)"
        echo "ngspice_lib $ngspice_lib"
        echo "sim_bench_bin $sim_bench_bin"
        echo "governors before: $(echo "$governors" | tr '\n' ' ')"
        echo "tailscaled before: $tailscale_was"
        echo "kernel $(uname -r); started $(date -u +%FT%TZ)"
        echo "baloo before:"
        balooctl6 status 2>&1 || true
    } > "$out/conditions.txt"

    echo "owner-run: sudo needed once for CPU governor (and tailscaled in desk mode)"
    if ((remote)); then
        local sudo_ok=0
        sudo -S -p '' -v < "$OWNER_RUN_PASSFILE" && sudo_ok=1
        rm -f -- "$OWNER_RUN_PASSFILE"
        if ((sudo_ok == 0)); then echo "owner-run: sudo refused the password" >&2; return 2; fi
    else
        sudo -v
    fi

    : > "$final/helper.log"
    sudo -n env GOVERNORS="$governors" TAILSCALE_WAS="$tailscale_was" REMOTE="$remote" WRAPPER="$$" bash -c '
        trap "" HUP INT TERM
        restore() {
            while IFS=: read -r path value; do
                printf "%s\n" "$value" > "$path" || true
            done <<< "$GOVERNORS"
            if [[ $REMOTE == 0 && $TAILSCALE_WAS == active ]]; then systemctl start tailscaled || true; fi
            echo "restored governors and tailscaled ($TAILSCALE_WAS) $(date -u +%FT%TZ)"
        }
        for path in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor; do
            echo performance > "$path"
        done
        if [[ $REMOTE == 0 && $TAILSCALE_WAS == active ]]; then systemctl stop tailscaled; fi
        ok=1
        for path in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor; do
            [[ $(cat "$path" 2>/dev/null) == performance ]] || ok=0
        done
        if [[ $REMOTE == 0 && $TAILSCALE_WAS == active && $(systemctl is-active tailscaled) == active ]]; then
            ok=0
        fi
        if ((ok == 0)); then
            echo failed; restore; exit 1
        fi
        echo ready
        python3 -I -c "
import os, select, sys
try:
    select.select([os.pidfd_open(int(sys.argv[1]))], [], [])
except ProcessLookupError:
    pass
" "$WRAPPER"
        restore
    ' >> "$final/helper.log" 2>&1 &
    local helper=$! waited=0
    until grep -q -x -e ready -e failed "$final/helper.log"; do
        if ! kill -0 "$helper" 2>/dev/null || ((waited >= 30)); then break; fi
        sleep 1
        waited=$((waited + 1))
    done
    if ! grep -q -x ready "$final/helper.log"; then
        echo "owner-run: root helper did not become ready; see $final/helper.log" >&2
        return 2
    fi

    echo "owner-run: settling 60 s and waiting (up to 15 min) for Baloo idle"
    sleep 60
    waited=0
    until baloo_idle; do
        if ((waited >= 900)); then
            echo "owner-run: Baloo still indexing after 15 min" >&2
            return 2
        fi
        sleep 10
        waited=$((waited + 10))
    done
    if ! all_performance; then
        echo "owner-run: performance governor not set on all CPUs" >&2
        return 2
    fi
    busy=$(busy_processes)
    if [[ -n $busy ]]; then
        printf 'owner-run: busy processes started before run:\n%s\n' "$busy" >&2
        return 2
    fi

    cpu_times > "$out/cpu-before.json"
    local wake_out wake_rc=0
    wake_out=$(qdbus6 org.freedesktop.ScreenSaver /ScreenSaver SimulateUserActivity 2>&1) || wake_rc=$?
    echo "SimulateUserActivity before inhibit: exit $wake_rc${wake_out:+ ($wake_out)}" >> "$out/conditions.txt"
    sleep 1

    local run_rc=0
    kde-inhibit --power --screenSaver --colorCorrect --notifications bash -c '
        sleep 6
        {
            echo "PowerManagement.HasInhibit: $(qdbus6 org.freedesktop.PowerManagement /org/freedesktop/PowerManagement/Inhibit HasInhibit 2>&1 || true)"
            echo "PolicyAgent.HasInhibition(1): $(qdbus6 org.kde.Solid.PowerManagement.PolicyAgent /org/kde/Solid/PowerManagement/PolicyAgent HasInhibition 1 2>&1 || true)"
            echo "PolicyAgent.HasInhibition(4): $(qdbus6 org.kde.Solid.PowerManagement.PolicyAgent /org/kde/Solid/PowerManagement/PolicyAgent HasInhibition 4 2>&1 || true)"
            echo "Brightness/dimming:"
            kscreen-doctor -o 2>&1 | grep -iE "brightness|dim" || true
        } > "$1/inhibit.txt"
        python3 -B "$2" run "$1/gate" \
            --bench "$3" --sim-bench "$4" --worker "$5" --ngspice-lib "$6"
        echo $? > "$1/run-exit.txt"
    ' owner-run "$out" "$root/docs/measurements/S4.4/gate.py" "$bench_bin" "$sim_bench_bin" "$worker_bin" "$ngspice_lib" || true
    cpu_times > "$out/cpu-after.json"

    run_rc=$(cat "$out/run-exit.txt" 2>/dev/null || echo 2)
    local status="$run_rc"
    if [[ $run_rc == 0 ]]; then
        local inv_rc=0
        python3 -B "$root/docs/measurements/S4.4/gate.py" invariants "$out/gate" \
            --bench "$bench_bin" --sim-bench "$sim_bench_bin" --worker "$worker_bin" --ngspice-lib "$ngspice_lib" || inv_rc=$?
        if ((inv_rc == 0)); then
            local replay_rc=0
            python3 -B "$root/docs/measurements/S4.4/gate.py" replay "$out/gate" > "$out/gate/summary.txt" || replay_rc=$?
            status="$replay_rc"
            if [[ $status == 0 ]]; then
                printf 'pass\n' > "$out/gate/status.txt"
            else
                printf 'fail\n' > "$out/gate/status.txt"
            fi
        else
            status="$inv_rc"
        fi
    fi

    {
        echo "finished $(date -u +%FT%TZ), run_rc=$run_rc, gate_exit=$status"
        echo "inhibition 6 s into inhibitor:"
        cat "$out/inhibit.txt" 2>/dev/null || true
        echo "brightness/dimming after:"
        kscreen-doctor -o 2>&1 | grep -iE "brightness|dim" || true
        echo "baloo after:"
        balooctl6 status 2>&1 || true
    } >> "$out/conditions.txt"

    echo
    echo "owner-run: S4.4 gate exit $status ($(cat "$out/gate/status.txt" 2>/dev/null || echo 'no status'))"
    exec 1>&3 2>&4 3>&- 4>&-
    wait "$tee_pid" || true
    cp -a "$out/." "$final/"
    echo "owner-run: evidence copied to $final (live copy in $out)"
    return "$status"
}

all_performance() {
    local path
    for path in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor; do
        [[ $(cat "$path" 2>/dev/null) == performance ]] || return 1
    done
}

baloo_idle() {
    local status
    status=$(LC_ALL=C balooctl6 status 2>&1) || return 1
    if grep -q -E 'is (currently )?disabled|is not running' <<< "$status"; then return 0; fi
    grep -q -x 'Baloo File Indexer is running' <<< "$status" \
        && grep -q -x 'Indexer state: Idle' <<< "$status" \
        && grep -q -x 'Files waiting for content indexing: 0' <<< "$status"
}

busy_processes() {
    python3 -I -c '
import os
names = {"t3code", "t3-code", "claude", "claude-code", "codex", "cargo", "rustc"}
me = os.getpid()
for pid in sorted((p for p in os.listdir("/proc") if p.isdigit()), key=int):
    if int(pid) == me:
        continue
    try:
        with open(f"/proc/{pid}/comm") as f:
            comm = f.read().strip()
        with open(f"/proc/{pid}/cmdline", "rb") as f:
            argv = [a.decode(errors="replace") for a in f.read().split(b"\0") if a]
    except OSError:
        continue
    hit = comm in names or any(os.path.basename(a) in names for a in argv) or any(
        "/t3code/" in a or "/t3-code/" in a or "/claude-code/" in a for a in argv
    )
    if hit:
        print(f"  pid {pid}: {comm}: {\" \".join(argv[:4])}")
'
}

cpu_times() {
    python3 -I -c '
import json
out = {}
with open("/proc/stat") as f:
    for line in f:
        if line.startswith("cpu"):
            parts = line.split()
            out[parts[0]] = [int(x) for x in parts[1:]]
print(json.dumps(out))
'
}

main "$@"
