#!/usr/bin/env bash
set -euo pipefail
trap '' HUP

PASSFILE="${OWNER_RUN_PASSFILE:?missing OWNER_RUN_PASSFILE}"
trap 'rm -f -- "$PASSFILE"' EXIT

ROOT="$HOME/omnia"
OUT=$(mktemp -d /tmp/omnia-s04-remote.XXXXXX)
RUN_OUT="$OUT/orion-run"
exec > >(tee -a "$OUT/wrapper.log") 2>&1
echo "wrapper: start $(date -u +%FT%TZ) out=$OUT run_out=$RUN_OUT"

export XDG_RUNTIME_DIR="/run/user/$(id -u)"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
export WAYLAND_DISPLAY="wayland-0"
export XDG_SESSION_TYPE="wayland"
export PATH="$HOME/.cargo/bin:$PATH"

baloo_idle() {
    local status
    status=$(LC_ALL=C balooctl6 status 2>&1) || return 1
    if grep -q -E 'is (currently )?disabled|is not running' <<< "$status"; then return 0; fi
    grep -q -x 'Baloo File Indexer is running' <<< "$status" \
        && grep -q -x 'Indexer state: Idle' <<< "$status" \
        && grep -q -x 'Files waiting for content indexing: 0' <<< "$status"
}

cpu_times() {
    python3 -I -c '
import json, os
out = {}
for pid in sorted((p for p in os.listdir("/proc") if p.isdigit()), key=int):
    try:
        with open(f"/proc/{pid}/stat") as f:
            s = f.read()
        lp, rp = s.index("("), s.rindex(")")
        comm = s[lp+1:rp]
        fields = s[rp+2:].split()
        utime, stime = int(fields[11]), int(fields[12])
        out[pid] = {"comm": comm, "ticks": utime + stime}
    except (OSError, ValueError, IndexError):
        pass
print(json.dumps({"hz": os.sysconf("SC_CLK_TCK"), "procs": out}, sort_keys=True))
'
}

governors=$(grep -H . /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor)
{
    echo "mode: remote (tailscaled and starting SSH link kept running; disclosed via --allow-remote)"
    echo "commit: $(git -C "$ROOT" rev-parse HEAD)"
    echo "governors before: $(echo "$governors" | tr '\n' ' ')"
    echo "tailscaled before: $(systemctl is-active tailscaled 2>/dev/null || true)"
    echo "kernel: $(uname -r); started $(date -u +%FT%TZ)"
    echo "dpms before: $(cat /sys/class/drm/card1-eDP-1/dpms 2>/dev/null || echo unknown)"
    echo "baloo before:"
    balooctl6 status 2>&1 || true
} > "$OUT/wrapper-conditions.txt"

sudo_ok=0
sudo -S -p '' -v < "$PASSFILE" && sudo_ok=1
rm -f -- "$PASSFILE"
if (( sudo_ok == 0 )); then
    echo "wrapper: sudo refused password" >&2
    exit 2
fi

: > "$OUT/helper.log"
sudo -n env GOVERNORS="$governors" WRAPPER="$$" bash -c '
    trap "" HUP INT TERM
    restore() {
        while IFS=: read -r path value; do
            printf "%s\n" "$value" > "$path" || true
        done <<< "$GOVERNORS"
        echo "restored governors $(date -u +%FT%TZ)"
    }
    for path in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor; do
        echo performance > "$path"
    done
    ok=1
    for path in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_governor; do
        [[ $(cat "$path" 2>/dev/null) == performance ]] || ok=0
    done
    if (( ok == 0 )); then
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
' >> "$OUT/helper.log" 2>&1 &
helper=$!
waited=0
until grep -q -x -e ready -e failed "$OUT/helper.log"; do
    if ! kill -0 "$helper" 2>/dev/null || (( waited >= 30 )); then break; fi
    sleep 1
    waited=$((waited + 1))
done
if ! grep -q -x ready "$OUT/helper.log"; then
    echo "wrapper: root helper failed; see $OUT/helper.log" >&2
    exit 2
fi

echo "wrapper: governor set to performance; waking DPMS, settling 30s and waiting for Baloo idle"
kscreen-doctor --dpms on
sleep 30
waited=0
until baloo_idle; do
    if (( waited >= 300 )); then
        echo "wrapper: Baloo still indexing after 5m" >&2
        exit 2
    fi
    sleep 5
    waited=$((waited + 5))
done

kscreen-doctor --dpms on
sleep 1
dpms_state=$(cat /sys/class/drm/card1-eDP-1/dpms 2>/dev/null || echo unknown)
if [[ $dpms_state != On ]]; then
    echo "wrapper: eDP-1 DPMS is not On ($dpms_state)" >&2
    exit 2
fi

cpu_times > "$OUT/cpu-before.json"
wake_rc=0
wake_out=$(qdbus6 org.freedesktop.ScreenSaver /ScreenSaver SimulateUserActivity 2>&1) || wake_rc=$?
echo "SimulateUserActivity before inhibit: exit $wake_rc${wake_out:+ ($wake_out)}" >> "$OUT/wrapper-conditions.txt"
sleep 1

kde-inhibit --power --screenSaver --colorCorrect --notifications bash -c '
    kscreen-doctor --dpms on
    sleep 6
    {
        echo "DPMS: $(cat /sys/class/drm/card1-eDP-1/dpms 2>/dev/null || echo unknown)"
        echo "PowerManagement.HasInhibit: $(qdbus6 org.freedesktop.PowerManagement /org/freedesktop/PowerManagement/Inhibit HasInhibit 2>&1 || true)"
        echo "PolicyAgent.HasInhibition(1): $(qdbus6 org.kde.Solid.PowerManagement.PolicyAgent /org/kde/Solid/PowerManagement/PolicyAgent HasInhibition 1 2>&1 || true)"
        echo "PolicyAgent.HasInhibition(4): $(qdbus6 org.kde.Solid.PowerManagement.PolicyAgent /org/kde/Solid/PowerManagement/PolicyAgent HasInhibition 4 2>&1 || true)"
        echo "Brightness/dimming:"
        kscreen-doctor -o 2>&1 | grep -iE "brightness|dim" || true
    } > "$1/inhibit.txt"
    cd "$2"
    python3 -B docs/measurements/S0.4/run.py orion "$3" --allow-remote
    echo $? > "$1/run-exit.txt"
' s04-run "$OUT" "$ROOT" "$RUN_OUT" || true

cpu_times > "$OUT/cpu-after.json"
run_rc=$(cat "$OUT/run-exit.txt" 2>/dev/null || echo 2)
{
    echo "finished $(date -u +%FT%TZ), run.py exit $run_rc"
    echo "dpms after: $(cat /sys/class/drm/card1-eDP-1/dpms 2>/dev/null || echo unknown)"
    echo "inhibition 6s into inhibitor:"
    cat "$OUT/inhibit.txt" 2>/dev/null || true
    echo "brightness/dimming after:"
    kscreen-doctor -o 2>&1 | grep -iE "brightness|dim" || true
    echo "baloo after:"
    balooctl6 status 2>&1 || true
} >> "$OUT/wrapper-conditions.txt"

echo "wrapper: DONE out=$OUT run_rc=$run_rc"
ls -ld "$RUN_OUT" 2>/dev/null || true
exit "$run_rc"
