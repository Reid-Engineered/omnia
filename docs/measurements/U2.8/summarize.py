#!/usr/bin/env python3
"""Validate and summarize a U2.8 Orion reference campaign attempt directory.

Usage:
    python3 -B docs/measurements/U2.8/summarize.py <attempt-dir>

Checks:
  - Frozen schedule: 9 cases x 10 rotating repetitions at s100 (1920x1080) and s125 (1536x864)
  - Preserved binary SHA-256 before and after
  - Per-run before/after condition snapshots present
  - Reference Orion viewport/scale/refresh/GPU on every report
  - Strict measurement hygiene: empty `warnings`, `frames.unmeasured == 0`, and for `tabs-*`
    `frames.drawn == iterations` (60)
  - Budget thresholds (canvas-plan.md section 2.1: median of run p99s + range):
      * UB10 / B5 open-1k: worst UI-thread frame `max(max_frame_ms, max_present_interval_ms,
        step_gap_ms.max) <= 33.3 ms`
      * UB10 / B5 open-10k: worst UI-thread frame `max(max_frame_ms, max_present_interval_ms,
        step_gap_ms.max) <= 50.0 ms`
      * UB10 save-1k / save-10k: median run p99 `ui_stall_ms < 33.3 ms`
      * UB10 autosave-1k / autosave-10k: median run p99 `ui_stall_ms < 33.3 ms`,
        `gesture_predicate_active_during_drag == true`, `autosave_timer_armed_while_dirty == true`,
        `autosave_timer_cleared_after_clean == true`
      * UB2 tabs-1k: median run p99 `dirty_to_present_ms <= 1000 / refresh_hz` ms,
        median run p99 `frame_ms < 16.7 ms` (B3), `uinv8_preserved == true`
      * UB4 idle-shell: max `frames == 0`, max `renders == 0`, `modified_docs == 1`,
        `toasts == 0`, `toast_timer_armed == false`, `autosave_timer_armed == true`
      * UB6 / UB9 tabs-10k: `uinv8_preserved == true` (required); `dirty_to_present_ms`
        (invalidation-to-present; formal end-to-end UB6 gated in U5.6 < 50 ms) and `memory_mb`
        (< 450 MB target) recorded only.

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


def get_path(obj, *keys, label: str):
    cur = obj
    for key in keys:
        check(isinstance(cur, dict) and key in cur, f"{label}: missing key `{key}`")
        cur = cur[key]
    return cur


def num(value, label: str) -> float:
    check(
        type(value) in (int, float) and math.isfinite(value) and value >= 0.0,
        f"{label}: expected finite nonnegative number, got {value!r}",
    )
    return float(value)


def num_path(obj, *keys, label: str) -> float:
    return num(get_path(obj, *keys, label=label), label)


def expected_schedule() -> list[str]:
    out = []
    for scale, _ in SCALES:
        for rep in range(1, REPS + 1):
            for slot in range(len(CASES)):
                name = CASES[(rep - 1 + slot) % len(CASES)]
                out.append(f"s{scale}/rep{rep:02d}-{name}")
    return out


def verify_env(report: dict, scale: int, logical: list[float], tag: str) -> float:
    env = get_path(report, "environment", label=tag)
    check(isinstance(env, dict), f"{tag}: missing environment")
    check(env.get("os") == "linux", f"{tag}: expected linux os, got {env.get('os')!r}")
    check(env.get("fullscreen") is True, f"{tag}: expected fullscreen=true")
    check(
        abs(num_path(env, "scale_factor", label=f"{tag}.scale_factor") - (scale / 100.0)) < 1e-4,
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
    refresh = num_path(env, "refresh_hz", label=f"{tag}.refresh_hz")
    check(59.0 <= refresh <= 61.0, f"{tag}: unexpected refresh_hz {refresh}")
    gpu = get_path(env, "gpu", label=f"{tag}.gpu")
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
    cfg = get_path(report, "config", label=tag)
    check(isinstance(cfg, dict), f"{tag}: missing config")
    check(cfg.get("window_logical") == logical, f"{tag}: wrong config.window_logical")
    if case == "idle-shell":
        check(report.get("kind") == "idle", f"{tag}: expected kind=idle")
        check(cfg.get("shell") is True, f"{tag}: expected config.shell=true")
        check(cfg.get("docs") == 2, f"{tag}: expected config.docs=2")
        check(cfg.get("modified") is True, f"{tag}: expected config.modified=true")
        check(num_path(cfg, "seconds", label=f"{tag}.seconds") >= 10.0, f"{tag}: seconds < 10")
        return

    check(report.get("kind") == "ui", f"{tag}: expected kind=ui")
    warnings = get_path(report, "warnings", label=f"{tag}.warnings")
    check(isinstance(warnings, list) and len(warnings) == 0, f"{tag}: non-empty warnings: {warnings}")

    frames = get_path(report, "frames", label=f"{tag}.frames")
    check(isinstance(frames, dict), f"{tag}: missing frames")
    unmeasured = num_path(frames, "unmeasured", label=f"{tag}.frames.unmeasured")
    check(unmeasured == 0.0, f"{tag}: frames.unmeasured={unmeasured} (must be 0)")
    drawn = num_path(frames, "drawn", label=f"{tag}.frames.drawn")
    check(drawn > 0.0, f"{tag}: frames.drawn must be > 0")

    script, sheet = case.split("-", 1)
    check(cfg.get("script") == script, f"{tag}: expected script={script}")
    check(cfg.get("sheet") == sheet, f"{tag}: expected sheet={sheet}")
    if script == "tabs":
        check(cfg.get("docs") == 2, f"{tag}: expected docs=2")
        check(cfg.get("iterations") == 60 and cfg.get("warmup") == 10, f"{tag}: wrong tabs counts")
        check(drawn == 60.0, f"{tag}: expected frames.drawn == 60 for tabs, got {drawn}")
    elif script == "open":
        check(cfg.get("iterations") == 5 and cfg.get("warmup") == 1, f"{tag}: wrong open counts")
    else:
        check(
            cfg.get("iterations") == 20 and cfg.get("warmup") == 2,
            f"{tag}: wrong save/autosave counts",
        )


def fmt_med_range(vals: list[float]) -> str:
    return f"{statistics.median(vals):.3f} [{min(vals):.3f}, {max(vals):.3f}]"


def summarize(attempt: Path) -> tuple[list[str], bool]:
    expected = expected_schedule()
    for name in ("planned-order.txt", "order.txt"):
        path = attempt / name
        check(path.is_file(), f"missing {name}")
        actual = path.read_text(encoding="utf-8").splitlines()
        check(actual == expected, f"{name}: schedule does not match frozen 9x10x2 rotation")

    for name in ("binary-before.sha256", "binary-after.sha256"):
        check((attempt / name).is_file(), f"missing {name}")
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

        # UB10 / B5: open-1k (<= 33.3 ms) and open-10k (<= 50.0 ms).
        # Gate on max(max_frame_ms, max_present_interval_ms, step_gap_ms.max) so inter-frame
        # UI-thread mounting stalls before `cx.notify()` cannot escape the gate.
        for sheet, limit_ms in (("1k", 33.3), ("10k", 50.0)):
            reps = bucket[f"open-{sheet}"]
            worst_per_rep = []
            load_p99 = []
            for idx, r in enumerate(reps, start=1):
                tag = f"s{scale}/rep{idx:02d}-open-{sheet}"
                mf = num_path(r, "metrics", "max_frame_ms", label=f"{tag}.max_frame_ms")
                pi = num_path(
                    r,
                    "metrics",
                    "max_present_interval_ms",
                    label=f"{tag}.max_present_interval_ms",
                )
                sg = num_path(r, "metrics", "step_gap_ms", "max", label=f"{tag}.step_gap_ms.max")
                worst_per_rep.append(max(mf, pi, sg))
                load_p99.append(
                    num_path(r, "metrics", "load_wall_ms", "p99", label=f"{tag}.load_wall_ms.p99")
                )
            worst = max(worst_per_rep)
            record(
                f"UB10/B5 open-{sheet} worst UI frame/gap <= {limit_ms:.1f} ms",
                worst <= limit_ms,
                f"worst={worst:.3f} ms, median={fmt_med_range(worst_per_rep)} ms "
                f"(load_wall p99 {fmt_med_range(load_p99)} ms)",
            )

        # UB10: save-1k and save-10k (ui_stall_ms p99 < 33.3 ms)
        for sheet in ("1k", "10k"):
            reps = bucket[f"save-{sheet}"]
            stalls = [
                num_path(
                    r,
                    "metrics",
                    "ui_stall_ms",
                    "p99",
                    label=f"s{scale}/rep{idx:02d}-save-{sheet}.ui_stall_ms.p99",
                )
                for idx, r in enumerate(reps, start=1)
            ]
            med = statistics.median(stalls)
            record(
                f"UB10 save-{sheet} ui_stall_ms p99 < 33.3 ms",
                med < 33.3,
                f"median_p99={fmt_med_range(stalls)} ms",
            )

        # UB10: autosave-1k and autosave-10k (ui_stall_ms p99 < 33.3 ms + predicate/UINV9 checks)
        for sheet in ("1k", "10k"):
            reps = bucket[f"autosave-{sheet}"]
            stalls = [
                num_path(
                    r,
                    "metrics",
                    "ui_stall_ms",
                    "p99",
                    label=f"s{scale}/rep{idx:02d}-autosave-{sheet}.ui_stall_ms.p99",
                )
                for idx, r in enumerate(reps, start=1)
            ]
            checks_ok = all(
                get_path(
                    r,
                    "details",
                    "gesture_predicate_active_during_drag",
                    label=f"s{scale}/rep{idx:02d}-autosave-{sheet}.gesture_predicate",
                )
                is True
                and get_path(
                    r,
                    "details",
                    "autosave_timer_armed_while_dirty",
                    label=f"s{scale}/rep{idx:02d}-autosave-{sheet}.timer_armed",
                )
                is True
                and get_path(
                    r,
                    "details",
                    "autosave_timer_cleared_after_clean",
                    label=f"s{scale}/rep{idx:02d}-autosave-{sheet}.timer_cleared",
                )
                is True
                for idx, r in enumerate(reps, start=1)
            )
            med = statistics.median(stalls)
            record(
                f"UB10 autosave-{sheet} ui_stall_ms p99 < 33.3 ms & predicate/UINV9",
                med < 33.3 and checks_ok,
                f"median_p99={fmt_med_range(stalls)} ms, predicate_and_uinv9={'ok' if checks_ok else 'FAIL'}",
            )

        # UB2: tabs-1k (dirty_to_present_ms p99 <= 1 refresh, frame_ms p99 < 16.7 ms, UINV8)
        reps = bucket["tabs-1k"]
        dtp_1k = [
            num_path(
                r,
                "metrics",
                "dirty_to_present_ms",
                "p99",
                label=f"s{scale}/rep{idx:02d}-tabs-1k.dirty_to_present_ms.p99",
            )
            for idx, r in enumerate(reps, start=1)
        ]
        frame_1k = [
            num_path(
                r,
                "metrics",
                "frame_ms",
                "p99",
                label=f"s{scale}/rep{idx:02d}-tabs-1k.frame_ms.p99",
            )
            for idx, r in enumerate(reps, start=1)
        ]
        uinv8_1k = all(
            get_path(
                r,
                "details",
                "uinv8_preserved",
                label=f"s{scale}/rep{idx:02d}-tabs-1k.uinv8_preserved",
            )
            is True
            for idx, r in enumerate(reps, start=1)
        )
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

        # UB6 / UB9: tabs-10k (UINV8 required; dirty_to_present_ms and memory_mb recorded here,
        # formal end-to-end UB6 gated in U5.6)
        reps = bucket["tabs-10k"]
        dtp_10k = [
            num_path(
                r,
                "metrics",
                "dirty_to_present_ms",
                "p99",
                label=f"s{scale}/rep{idx:02d}-tabs-10k.dirty_to_present_ms.p99",
            )
            for idx, r in enumerate(reps, start=1)
        ]
        mem_10k = [
            num_path(
                r,
                "metrics",
                "memory_mb",
                label=f"s{scale}/rep{idx:02d}-tabs-10k.memory_mb",
            )
            for idx, r in enumerate(reps, start=1)
        ]
        uinv8_10k = all(
            get_path(
                r,
                "details",
                "uinv8_preserved",
                label=f"s{scale}/rep{idx:02d}-tabs-10k.uinv8_preserved",
            )
            is True
            for idx, r in enumerate(reps, start=1)
        )
        record(
            "UINV8 tabs-10k state preservation",
            uinv8_10k,
            f"preserved={sum(1 for r in reps if r['details'].get('uinv8_preserved') is True)}/{REPS}",
            gated=True,
        )
        record(
            "UB6 tabs-10k dirty_to_present p99 (invalidation-to-present; end-to-end UB6 gated in U5.6 < 50 ms)",
            statistics.median(dtp_10k) < 50.0,
            f"median_p99={fmt_med_range(dtp_10k)} ms",
            gated=False,
        )
        record(
            "UB9 tabs-10k private memory (target < 450 MB)",
            max(mem_10k) < 450.0,
            f"median={fmt_med_range(mem_10k)} MB",
            gated=False,
        )

        # UB4 / UTC-idle: 0 frames drawn and 0 view renders over 10 s with 2 docs (1 modified,
        # autosave timer armed, 0 toasts, no toast timer)
        reps = bucket["idle-shell"]
        max_frames = max(
            int(num_path(r, "metrics", "frames", label=f"s{scale}/rep{idx:02d}-idle.frames"))
            for idx, r in enumerate(reps, start=1)
        )
        max_renders = max(
            int(num_path(r, "metrics", "renders", label=f"s{scale}/rep{idx:02d}-idle.renders"))
            for idx, r in enumerate(reps, start=1)
        )
        shell_ok = all(
            get_path(r, "shell", "modified_docs", label=f"s{scale}/rep{idx:02d}-idle.modified_docs")
            == 1
            and get_path(r, "shell", "toasts", label=f"s{scale}/rep{idx:02d}-idle.toasts") == 0
            and get_path(
                r, "shell", "toast_timer_armed", label=f"s{scale}/rep{idx:02d}-idle.toast_timer"
            )
            is False
            and get_path(
                r,
                "shell",
                "autosave_timer_armed",
                label=f"s{scale}/rep{idx:02d}-idle.autosave_timer",
            )
            is True
            for idx, r in enumerate(reps, start=1)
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
