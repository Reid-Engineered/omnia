#!/usr/bin/env bash
# W4.5 WB5 wiring budget gate and verification on Orion.
# Run from a clean checkout in the local Wayland session.
# --check only runs preflight. OWNER_RUN_REF defaults to origin/main.
# --remote uses the desktop session and a readable sudo password file in OWNER_RUN_PASSFILE.
# The remote file is consumed only on a campaign start, and tailscaled stays active in that mode.

main() {
    set -euo pipefail
    trap '' HUP
    export PATH="$HOME/.cargo/bin:$PATH"
    export PYTHONDONTWRITEBYTECODE=1
    local root check=0 remote=0 arg ref="${OWNER_RUN_REF:-origin/main}"
    root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
    for arg in "$@"; do
        case $arg in
            --check) check=1 ;;
            --remote) remote=1 ;;
            *) echo "usage: owner-run.sh [--check] [--remote]" >&2; return 2 ;;
        esac
    done

    local blockers=() supply mains=0 busy tool
    if ((remote == 0)) && [[ -n ${SSH_CONNECTION:-}${SSH_TTY:-} ]]; then
        blockers+=("started over SSH: run it at Orion's desk, or see --remote")
    fi
    if ((remote && !check)) && [[ ! -r ${OWNER_RUN_PASSFILE:-} ]]; then
        blockers+=("--remote needs OWNER_RUN_PASSFILE naming a readable sudo password file (--remote --check does not)")
    fi
    if [[ ${XDG_SESSION_TYPE:-} != wayland ]]; then
        blockers+=("not in the local Wayland session")
    fi
    if [[ ! -r /proc/cpuinfo ]] || ! grep -q 'i5-7300U' /proc/cpuinfo; then
        blockers+=("not Orion (expected the Core i5-7300U)")
    fi
    for supply in /sys/class/power_supply/*; do
        if [[ $(cat "$supply/type" 2>/dev/null) == Mains && $(cat "$supply/online" 2>/dev/null) == 1 ]]; then
            mains=1
        fi
    done
    if ((mains == 0)); then blockers+=("AC power is not connected"); fi
    if command -v python3 >/dev/null; then
        busy=$(busy_processes)
    else
        busy=""
    fi
    if [[ -n $busy ]]; then
        blockers+=("close these first (coding agents, builds):"$'\n'"$busy")
    fi
    if [[ -n $(git -C "$root" status --porcelain) ]]; then
        blockers+=("the checkout at $root is not clean (untracked files count too)")
    fi
    for tool in kscreen-doctor kde-inhibit qdbus6 balooctl6 python3 cargo rustc sudo tee; do
        if ! command -v "$tool" >/dev/null; then blockers+=("missing $tool"); fi
    done

    if ((${#blockers[@]})); then
        printf 'owner-run: not ready\n' >&2
        printf '  - %s\n' "${blockers[@]}" >&2
        return 2
    fi
    if ((check)); then
        echo "owner-run: ready (preflight only; nothing changed)"
        return 0
    fi
    if ((remote)) && [[ -n ${OWNER_RUN_PASSFILE:-} ]]; then
        trap 'rm -f -- "$OWNER_RUN_PASSFILE"' EXIT
    fi

    local out final
    final="$HOME/omnia-w45-owner-$(date -u +%Y%m%dT%H%M%SZ)"
    out=$(mktemp -d /tmp/omnia-w45-live.XXXXXX)
    mkdir "$final"
    exec 3>&1 4>&2
    exec > >(exec tee -i --output-error=warn -a "$out/owner-run.log") 2>&1
    local tee_pid=$!
    echo "owner-run: live output $out; copied to $final after timing and verification"

    local branch="${ref#origin/}"
    git -C "$root" fetch --quiet origin "$branch"
    git -C "$root" checkout --quiet --detach "$ref"
    local commit
    commit=$(git -C "$root" rev-parse HEAD)

    local governors tailscale_was mode=desk
    governors=$(grep -H . /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor)
    tailscale_was=$(systemctl is-active tailscaled 2>/dev/null || true)
    if ((remote)); then
        mode="remote: tailscaled and the starting SSH link kept running"
        tailscale_was="kept running ($tailscale_was)"
    fi
    {
        echo "mode: $mode"
        echo "ref: $ref"
        echo "commit $commit"
        echo "governors before: $(echo "$governors" | tr '\n' ' ')"
        echo "tailscaled before: $tailscale_was"
        echo "kernel $(uname -r); started $(date -u +%FT%TZ)"
        echo "baloo before:"
        balooctl6 status 2>&1 || true
    } > "$out/conditions.txt"

    echo "owner-run: sudo is needed once, now, for the governor and tailscaled"
    if ((remote)); then
        local sudo_ok=0
        sudo -S -p '' -v < "$OWNER_RUN_PASSFILE" && sudo_ok=1
        rm -f "$OWNER_RUN_PASSFILE"
        if ((sudo_ok == 0)); then echo "owner-run: sudo refused the password" >&2; return 2; fi
    else
        sudo -v
    fi
    : > "$final/helper.log"
    sudo -n env GOVERNORS="$governors" TAILSCALE_WAS="$tailscale_was" WRAPPER="$$" bash -c '
        trap "" HUP INT TERM
        restore() {
            while IFS=: read -r path value; do
                printf "%s\n" "$value" > "$path" || true
            done <<< "$GOVERNORS"
            if [[ $TAILSCALE_WAS == active ]]; then systemctl start tailscaled || true; fi
            echo "restored governors and tailscaled ($TAILSCALE_WAS) $(date -u +%FT%TZ)"
        }
        for path in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor; do
            echo performance > "$path"
        done
        if [[ $TAILSCALE_WAS == active ]]; then systemctl stop tailscaled; fi
        ok=1
        for path in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor; do
            [[ $(cat "$path" 2>/dev/null) == performance ]] || ok=0
        done
        if [[ $TAILSCALE_WAS == active && $(systemctl is-active tailscaled) == active ]]; then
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
        echo "owner-run: the root helper did not get ready; see $final/helper.log" >&2
        return 2
    fi

    echo "owner-run: building $ref $commit"
    local bench_bin
    bench_bin=$(
        cd "$root" && cargo build --locked --release -p omnia-bench --message-format=json \
        | python3 -c '
import json, sys
exe = None
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except json.JSONDecodeError:
        continue
    if (
        msg.get("reason") == "compiler-artifact"
        and msg.get("target", {}).get("name") == "omnia-bench"
        and "bin" in msg.get("target", {}).get("kind", [])
        and msg.get("executable")
    ):
        exe = msg["executable"]
if not exe:
    sys.exit("failed to resolve omnia-bench executable from cargo build output")
print(exe)
'
    )
    if [[ ! -x $bench_bin ]]; then
        echo "owner-run: resolved omnia-bench is not executable: $bench_bin" >&2
        return 2
    fi
    echo "owner-run: resolved omnia-bench at $bench_bin"

    echo "owner-run: settling for 60 s, then waiting (up to 15 minutes) for Baloo to be idle"
    sleep 60
    waited=0
    until baloo_idle; do
        if ((waited >= 900)); then
            echo "owner-run: Baloo is still indexing after 15 minutes; run again later" >&2
            return 2
        fi
        sleep 10
        waited=$((waited + 10))
    done
    if ! all_performance; then
        echo "owner-run: the performance governor is not set on every CPU" >&2
        return 2
    fi
    if command -v python3 >/dev/null; then
        busy=$(busy_processes)
    else
        busy=""
    fi
    if [[ -n $busy ]]; then
        printf 'owner-run: started during the build; close them and run again:\n%s\n' "$busy" >&2
        return 2
    fi

    cpu_times > "$out/cpu-before.json"
    local wake_out wake_rc=0
    wake_out=$(qdbus6 org.freedesktop.ScreenSaver /ScreenSaver SimulateUserActivity 2>&1) || wake_rc=$?
    {
        echo "SimulateUserActivity before inhibit: exit $wake_rc${wake_out:+ ($wake_out)}"
    } >> "$out/conditions.txt"
    sleep 1
    local dpms
    if ! kscreen-doctor --dpms on >> "$out/conditions.txt" 2>&1 \
        || ! dpms=$(LC_ALL=C kscreen-doctor --dpms show 2>&1) \
        || ! grep -iEq '^[[:space:]]*dpms mode for screen eDP-1: on[[:space:]]*$' <<< "$dpms"; then
        printf 'owner-run: could not wake eDP-1 before inhibition: %s\n' "${dpms:-see conditions.txt}" >&2
        return 2
    fi
    printf '%s\n' "$dpms" >> "$out/conditions.txt"
    kde-inhibit --power --screenSaver --colorCorrect --notifications bash -c '
        sleep 6
        {
            echo "PowerManagement.HasInhibit: $(qdbus6 org.freedesktop.PowerManagement /org/freedesktop/PowerManagement/Inhibit HasInhibit 2>&1 || true)"
            echo "PolicyAgent.HasInhibition(1): $(qdbus6 org.kde.Solid.PowerManagement.PolicyAgent /org/kde/Solid/PowerManagement/PolicyAgent HasInhibition 1 2>&1 || true)"
            echo "PolicyAgent.HasInhibition(4): $(qdbus6 org.kde.Solid.PowerManagement.PolicyAgent /org/kde/Solid/PowerManagement/PolicyAgent HasInhibition 4 2>&1 || true)"
            echo "Brightness/dimming:"
            kscreen-doctor -o 2>&1 | grep -iE "brightness|dim" || true
        } > "$1/inhibit.txt"
        LC_ALL=C python3 -B -u "$2/docs/measurements/W4.5/gate.py" run "$1/gate" --bench "$3"
        echo $? > "$1/gate-exit.txt"
    ' owner-run "$out" "$root" "$bench_bin" || true
    cpu_times > "$out/cpu-after.json"
    local status
    status=$(cat "$out/gate-exit.txt" 2>/dev/null || echo 2)
    {
        echo "finished $(date -u +%FT%TZ), gate exit $status"
        echo "inhibition 6 s into the inhibitor:"
        cat "$out/inhibit.txt" 2>/dev/null || true
        echo "brightness/dimming after:"
        kscreen-doctor -o 2>&1 | grep -iE "brightness|dim" || true
        echo "baloo after:"
        balooctl6 status 2>&1 || true
    } >> "$out/conditions.txt"

    local tc_status=0 doc_status=0 canvas_status=0
    echo "owner-run: running TC fixtures and WINV on $commit after timing"
    verification tc-fixtures tc -p omnia-wiring-tests -- --nocapture || tc_status=$?
    verification winv-doc winv-doc -p omnia-doc --lib || doc_status=$?
    verification winv-canvas winv-canvas -p omnia-canvas --lib || canvas_status=$?

    echo
    echo "owner-run: TC exit $tc_status, doc WINV exit $doc_status, canvas WINV exit $canvas_status"
    echo "owner-run: gate exit $status ($(cat "$out/gate/status.txt" 2>/dev/null || echo 'no status'))"
    exec 1>&3 2>&4 3>&- 4>&-
    wait "$tee_pid" || true
    cp -a "$out/." "$final/"
    echo "owner-run: evidence in $final (live copy in $out)"
    echo "owner-run: the helper restores the governor and tailscaled on exit"
    if ((status != 0)); then return "$status"; fi
    if ((tc_status != 0)); then return "$tc_status"; fi
    if ((doc_status != 0)); then return "$doc_status"; fi
    return "$canvas_status"
}

verification() {
    local log_name=$1 exit_name=$2 result=0
    shift 2
    (
        cd "$root" || exit 2
        if [[ $(git rev-parse HEAD) != "$commit" ]]; then
            echo "owner-run: expected measured commit $commit" >&2
            exit 2
        fi
        unset PROPTEST_CASES
        cargo test --locked "$@"
    ) > "$out/$log_name.log" 2>&1 || result=$?
    printf '%s\n' "$result" > "$out/$exit_name-exit.txt"
    return "$result"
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
import os, sys
if not os.path.isdir("/proc"):
    sys.exit(0)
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
    try:
        exe = os.path.basename(os.readlink(f"/proc/{pid}/exe"))
    except OSError:
        exe = ""
    seen = {comm.lower(), exe.lower()}
    for arg in argv:
        if any(c.isspace() for c in arg):
            continue
        for part in arg.lower().split("/"):
            seen.add(part)
            for ext in (".js", ".cjs", ".mjs", ".asar", ".exe"):
                if part.endswith(ext):
                    seen.add(part[: -len(ext)])
    if seen & names:
        print(pid, comm, " ".join(argv)[:160])
'
}

cpu_times() {
    python3 -I -c '
import json, os, time
procs = []
for pid in sorted((p for p in os.listdir("/proc") if p.isdigit()), key=int):
    try:
        with open(f"/proc/{pid}/stat") as f:
            rest = f.read().rsplit(")", 1)[1].split()
        utime, stime = int(rest[11]), int(rest[12])
        with open(f"/proc/{pid}/comm") as f:
            comm = f.read().strip()
        procs.append({"pid": int(pid), "comm": comm, "ticks": utime + stime})
    except (OSError, IndexError, ValueError):
        continue
print(json.dumps({"utc": time.strftime("%FT%TZ", time.gmtime()), "procs": procs}))
'
}

# Kept on one line: bash reads a whole line before running it, so the checkout inside `main`
# cannot change what runs next if it replaces this file on disk.
main "$@"; exit $?
