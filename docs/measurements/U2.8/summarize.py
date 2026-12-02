#!/usr/bin/env python3
"""Validate and summarize a U2.8 Orion reference campaign attempt directory.

Usage:
    python3 -B docs/measurements/U2.8/summarize.py <attempt-dir>

Checks:
  - Frozen schedule: 9 cases x 10 rotating repetitions at s100 (1920x1080) and s125 (1536x864)
  - Preserved binary SHA-256 before and after
  - Per-run before/after condition snapshots present
  - Reference Orion viewport/scale/refresh/GPU on every report
  - Budget thresholds (canvas-plan.md section 2.1: median of run p99s + range):
      * UB10 open-1k / open-10k: worst UI-thread frame `max_frame_ms <= 50.0 ms` (B5)
      * UB10 save-1k / save-10k: median run p99 `ui_stall_ms < 33.3 ms`
      * UB10 autosave-1k / autosave-10k: median run p99 `ui_stall_ms < 33.3 ms`,
        `gesture_guard_blocked == true`, `autosave_timer_armed_while_dirty == true`,
        `autosave_timer_cleared_after_clean == true`
      * UB2 tabs-1k: median run p99 `dirty_to_present_ms <= 1000 / refresh_hz` ms,
        median run p99 `frame_ms < 16.7 ms` (B3), `uinv8_preserved == true`
      * UB4 idle-shell: max `frames == 0`, max `renders == 0`, `modified_docs == 1`,
        `toasts == 0`, `toast_timer_armed == false`
      * UB6 / UB9 tabs-10k: `uinv8_preserved == true` (required); `input_to_present_ms`
        (< 50.0 ms target in U5.6) and `memory_mb` (< 450.0 MB target) recorded only.

Exits 0 iff every gated check passes; exits 1 on any budget miss or validation failure.
"""

import json
import math
import statistics
import sys
from pathlib import Path

CASES = (
    "open-1k",
    "save-1k",
    "autosave-1k",
    "open-10k",
    "save-10k",
    "autosave-10k",
    "tabs-1k",
    "tabs-10k",
    "idle-shell",
)
SCALES = ((100, [1920.0, 1080.0]), (125, [1536.0, 864.0]))
REPS = 10


def check(cond: bool, msg: str) -> None:
    if not cond:
        raise SystemExit(f"VALIDATION ERROR: {msg}")


def num(value, label: str) -> float:
    check(
        type(value) in (int, float) and math.isfinite(value) and value >= 0.0,
        f"{label}: expected finite nonnegative number, got {value!r}",
    )
    return float(value)


def expected_schedule() -> list[str]:
    out = []
    for scale, _ in SCALES:
        for rep in range(1, REPS + 1):
            for slot in range(len(CASES)):
                name = CASES[(rep - 1 + slot) % len(CASES)]
                out.append(f"s{scale}/rep{rep:02d}-{name}")
    return out


def verify_env(report: dict, scale: int, logical: list[float], tag: str) -> float:
    env = report.get("environment")
    check(isinstance(env, dict), f"{tag}: missing environment")
    check(env.get("os") == "linux", f"{tag}: expected linux os, got {env.get('os')!r}")
    check(env.get("fullscreen") is True, f"{tag}: expected fullscreen=true")
    check(
        abs(num(env.get("scale_factor"), f"{tag}.scale_factor") - (scale / 100.0)) < 1e-4,
        f"{tag}: wrong scale_factor {env.get('scale_factor')}",
    )
    check(
        env.get("viewport_device") == [1920.0, 1080.0],
        f"{tag}: expected viewport_device [1920, 1080], got {env.get('viewport_device')}",
    )
    check(
        env.get("viewport_logical") == logical,
        f"{tag}: expected viewport_logical {logical}, got {env.get('viewport_logical')}",
    )
    refresh = num(env.get("refresh_hz"), f"{tag}.refresh_hz")
    check(59.0 <= refresh <= 61.0, f"{tag}: unexpected refresh_hz {refresh}")
    gpu = env.get("gpu")
    check(isinstance(gpu, dict), f"{tag}: missing gpu specs")
    check(gpu.get("is_software_emulated") is False, f"{tag}: software emulated GPU")
    check(
        "HD Graphics 620" in str(gpu.get("device_name", ""))
        and "Mesa" in str(gpu.get("driver_name", "")),
        f"{tag}: non-Orion GPU {gpu}",
    )
    return refresh


def verify_workload(report: dict, case: str, logical: list[float], tag: str) -> None:
    check(report.get("schema") == 1, f"{tag}: wrong schema")
    cfg = report.get("config")
    check(isinstance(cfg, dict), f"{tag}: missing config")
    check(cfg.get("window_logical") == logical, f"{tag}: wrong config.window_logical")
    if case == "idle-shell":
        check(report.get("kind") == "idle", f"{tag}: expected kind=idle")
        check(cfg.get("shell") is True, f"{tag}: expected config.shell=true")
        check(cfg.get("docs") == 2, f"{tag}: expected config.docs=2")
        check(cfg.get("modified") is True, f"{tag}: expected config.modified=true")
        check(num(cfg.get("seconds"), f"{tag}.seconds") >= 10.0, f"{tag}: seconds < 10")
        return

    check(report.get("kind") == "ui", f"{tag}: expected kind=ui")
    script, sheet = case.split("-", 1)
    check(cfg.get("script") == script, f"{tag}: expected script={script}")
    check(cfg.get("sheet") == sheet, f"{tag}: expected sheet={sheet}")
    if script == "tabs":
        check(cfg.get("docs") == 2, f"{tag}: expected docs=2")
        check(cfg.get("iterations") == 60 and cfg.get("warmup") == 10, f"{tag}: wrong tabs counts")
    elif script == "open":
        check(cfg.get("iterations") == 5 and cfg.get("warmup") == 1, f"{tag}: wrong open counts")
    else:
        check(cfg.get("iterations") == 20 and cfg.get("warmup") == 2, f"{tag}: wrong save/autosave counts")


def fmt_med_range(vals: list[float]) -> str:
    return f"{statistics.median(vals):.3f} [{min(vals):.3f}, {max(vals):.3f}]"


def summarize(attempt: Path) -> tuple[list[str], bool]:
    expected = expected_schedule()
    for name in ("planned-order.txt", "order.txt"):
        path = attempt / name
        check(path.is_file(), f"missing {name}")
        actual = path.read_text(encoding="utf-8").splitlines()
        check(actual == expected, f"{name}: schedule does not match frozen 9x10x2 rotation")

    before_sha = (attempt / "binary-before.sha256").read_text(encoding="utf-8").splitlines()
    after_sha = (attempt / "binary-after.sha256").read_text(encoding="utf-8").splitlines()
    check(len(before_sha) == 1 and before_sha == after_sha, "binary SHA-256 mismatch")

    lines = [
        f"U2.8 Orion Reference Summary ({attempt.name})",
        f"Binary SHA-256: {before_sha[0]}",
    ]
    all_passed = True

    def record(label: str, ok: bool, detail: str, gated: bool = True) -> None:
        nonlocal all_passed
        if gated:
            verdict = "PASS" if ok else "FAIL"
            if not ok:
                all_passed = False
        else:
            verdict = "RECORD"
        lines.append(f"{verdict:6s} {label}: {detail}")

    for scale, logical in SCALES:
        lines.append("")
        lines.append(f"s{scale} ({int(logical[0])}x{int(logical[1])} logical, {scale}% scale):")
        bucket: dict[str, list[dict]] = {case: [] for case in CASES}
        refreshes: list[float] = []

        for rep in range(1, REPS + 1):
            for case in CASES:
                tag = f"s{scale}/rep{rep:02d}-{case}"
                for suffix in (".json", ".before.txt", ".after.txt"):
                    check((attempt / f"{tag}{suffix}").is_file(), f"missing {tag}{suffix}")
                report = json.loads((attempt / f"{tag}.json").read_text(encoding="utf-8"))
                refresh = verify_env(report, scale, logical, tag)
                verify_workload(report, case, logical, tag)
                refreshes.append(refresh)
                bucket[case].append(report)

        refresh_interval_ms = 1000.0 / min(refreshes)

        # UB10: open-1k and open-10k (max_frame_ms <= 50.0 ms, B5)
        for sheet in ("1k", "10k"):
            reps = bucket[f"open-{sheet}"]
            max_frames = [num(r["metrics"]["max_frame_ms"], f"open-{sheet}.max_frame_ms") for r in reps]
            load_p99 = [num(r["metrics"]["load_wall_ms"]["p99"], f"open-{sheet}.load_wall_ms") for r in reps]
            worst = max(max_frames)
            record(
                f"UB10 open-{sheet} max_frame_ms <= 50.0 ms",
                worst <= 50.0,
                f"worst={worst:.3f} ms, median={fmt_med_range(max_frames)} ms (load_wall p99 {fmt_med_range(load_p99)} ms)",
            )

        # UB10: save-1k and save-10k (ui_stall_ms p99 < 33.3 ms)
        for sheet in ("1k", "10k"):
            reps = bucket[f"save-{sheet}"]
            stalls = [num(r["metrics"]["ui_stall_ms"]["p99"], f"save-{sheet}.ui_stall_ms.p99") for r in reps]
            med = statistics.median(stalls)
            record(
                f"UB10 save-{sheet} ui_stall_ms p99 < 33.3 ms",
                med < 33.3,
                f"median_p99={fmt_med_range(stalls)} ms",
            )

        # UB10: autosave-1k and autosave-10k (ui_stall_ms p99 < 33.3 ms + gesture guard + UINV9)
        for sheet in ("1k", "10k"):
            reps = bucket[f"autosave-{sheet}"]
            stalls = [num(r["metrics"]["ui_stall_ms"]["p99"], f"autosave-{sheet}.ui_stall_ms.p99") for r in reps]
            guards_ok = all(
                r["details"].get("gesture_guard_blocked") is True
                and r["details"].get("autosave_timer_armed_while_dirty") is True
                and r["details"].get("autosave_timer_cleared_after_clean") is True
                for r in reps
            )
            med = statistics.median(stalls)
            record(
                f"UB10 autosave-{sheet} ui_stall_ms p99 < 33.3 ms & guards",
                med < 33.3 and guards_ok,
                f"median_p99={fmt_med_range(stalls)} ms, gesture_guard_and_uinv9={'ok' if guards_ok else 'FAIL'}",
            )

        # UB2: tabs-1k (dirty_to_present_ms p99 <= 1 refresh, frame_ms p99 < 16.7 ms, UINV8)
        reps = bucket["tabs-1k"]
        dtp_1k = [num(r["metrics"]["dirty_to_present_ms"]["p99"], "tabs-1k.dtp.p99") for r in reps]
        frame_1k = [num(r["metrics"]["frame_ms"]["p99"], "tabs-1k.frame_ms.p99") for r in reps]
        uinv8_1k = all(r["details"].get("uinv8_preserved") is True for r in reps)
        record(
            f"UB2 tabs-1k dirty_to_present p99 <= {refresh_interval_ms:.3f} ms",
            statistics.median(dtp_1k) <= refresh_interval_ms and uinv8_1k,
            f"median_p99={fmt_med_range(dtp_1k)} ms, uinv8={'ok' if uinv8_1k else 'FAIL'}",
        )
        record(
            "UB2/B3 tabs-1k frame_ms p99 < 16.7 ms",
            statistics.median(frame_1k) < 16.7,
            f"median_p99={fmt_med_range(frame_1k)} ms",
        )

        # UB6 / UB9: tabs-10k (recorded here, gated in U5.6; UINV8 still required!)
        reps = bucket["tabs-10k"]
        itp_10k = [num(r["metrics"]["input_to_present_ms"]["p99"], "tabs-10k.itp.p99") for r in reps]
        mem_10k = [num(r["metrics"]["memory_mb"], "tabs-10k.memory_mb") for r in reps]
        uinv8_10k = all(r["details"].get("uinv8_preserved") is True for r in reps)
        record(
            "UINV8 tabs-10k state preservation",
            uinv8_10k,
            f"preserved={sum(1 for r in reps if r['details'].get('uinv8_preserved') is True)}/{REPS}",
            gated=True,
        )
        record(
            "UB6 tabs-10k input_to_present p99 (gated in U5.6 < 50 ms)",
            statistics.median(itp_10k) < 50.0,
            f"median_p99={fmt_med_range(itp_10k)} ms",
            gated=False,
        )
        record(
            "UB9 tabs-10k private memory (target < 450 MB)",
            max(mem_10k) < 450.0,
            f"median={fmt_med_range(mem_10k)} MB",
            gated=False,
        )

        # UB4 / UTC-idle: 0 frames drawn and 0 view renders over 10 s with 2 docs (1 modified)
        reps = bucket["idle-shell"]
        max_frames = max(int(num(r["metrics"]["frames"], "idle.frames")) for r in reps)
        max_renders = max(int(num(r["metrics"]["renders"], "idle.renders")) for r in reps)
        shell_ok = all(
            r["shell"].get("modified_docs") == 1
            and r["shell"].get("toasts") == 0
            and r["shell"].get("toast_timer_armed") is False
            for r in reps
        )
        record(
            "UB4 idle-shell (2 docs, 1 modified, 10 s)",
            max_frames == 0 and max_renders == 0 and shell_ok,
            f"max_frames={max_frames}, max_renders={max_renders}, shell_state={'ok' if shell_ok else 'FAIL'}",
        )

    lines.append("")
    lines.append(f"OVERALL: {'PASS' if all_passed else 'FAIL'}")
    return lines, all_passed


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: summarize.py <attempt-dir>", file=sys.stderr)
        return 2
    lines, passed = summarize(Path(sys.argv[1]))
    print("\n".join(lines))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
