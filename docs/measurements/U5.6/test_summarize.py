#!/usr/bin/env python3
"""Unit tests for docs/measurements/U5.6/summarize.py."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize  # noqa: E402

REFRESH_HZ = 60.008
REFRESH_NS = int(round(1e9 / REFRESH_HZ))


def make_env(scale: int, logical: list[float], windowed: bool = True) -> dict:
    env: dict = {"os": "linux", "arch": "x86_64", "logical_cpus": 4}
    if windowed:
        env.update(
            {
                "fullscreen": True,
                "scale_factor": scale / 100.0,
                "viewport_device": [1920.0, 1080.0],
                "viewport_logical": logical,
                "refresh_hz": REFRESH_HZ,
                "gpu": {
                    "device_name": "Intel(R) HD Graphics 620 (KBL GT2)",
                    "driver_name": "Intel open-source Mesa driver",
                    "is_software_emulated": False,
                },
            }
        )
    return env


def make_trace(startup: int, warmup: int, frames: int, over_limit_ns: int | None = None,
               compositor_side: bool = False) -> dict:
    events = []
    t = 10_000_000
    total = startup + warmup + frames
    prev_end = None
    for idx in range(total):
        step = idx - startup - warmup
        if over_limit_ns is not None and step == 5:
            if compositor_side:
                # Idle wait > 1R, then signal->present < 1R (passes (a)-(e)).
                signal = prev_end + over_limit_ns - 2_000_000
                draw_start = signal + 100_000
                draw_end = draw_start + 800_000
                present_start = draw_end + 100_000
                present_end = present_start + 1_000_000
            else:
                # Signal on time, slow work > limit (counts as Omnia miss).
                signal = prev_end + 1_000_000
                draw_start = signal + 100_000
                draw_end = signal + over_limit_ns - 500_000
                present_start = draw_end + 100_000
                present_end = prev_end + over_limit_ns
        else:
            signal = t if prev_end is None else prev_end + 1_000_000
            draw_start = signal + 100_000
            draw_end = draw_start + 1_000_000
            present_start = draw_end + 100_000
            present_end = signal + REFRESH_NS - 1_000_000 if prev_end is not None else draw_end + 1_000_000
        interval = None if prev_end is None else present_end - prev_end
        events.append(
            {
                "event": "draw",
                "window": 1,
                "signal_ns": signal,
                "signal_source": "native",
                "start_ns": draw_start,
                "end_ns": draw_end,
            }
        )
        events.append(
            {
                "event": "present",
                "window": 1,
                "start_ns": present_start,
                "end_ns": present_end,
                "animation_interval_ns": interval,
            }
        )
        prev_end = present_end
        t = present_end + 1_000_000
    return {
        "units": "nanoseconds since trace creation",
        "events": events,
        "foreground": [],
        "journal_lost": 0,
    }


def make_report(case: str, scale: int, logical: list[float]) -> dict:
    if case in ("start", "start-shell", "start-home"):
        cfg: dict = {"runs": 10, "window_logical": logical, "shell": case == "start-shell"}
        if case == "start-home":
            cfg.update({"home": True, "recent": 20, "preview_primitives": 2000})
            median = 310.0
        elif case == "start-shell":
            median = 235.0
        else:
            median = 190.0
        return {
            "schema": 1,
            "kind": "start",
            "config": cfg,
            "environment": make_env(scale, logical, windowed=False),
            "warnings": [],
            "metrics": {"start_ms": {"median": median, "p99": median + 10.0}},
        }

    if case == "idle-shell":
        return {
            "schema": 1,
            "kind": "idle",
            "config": {
                "shell": True,
                "docs": 2,
                "modified": True,
                "seconds": 10.0,
                "window_logical": logical,
            },
            "environment": make_env(scale, logical),
            "warnings": [],
            "details": {
                "modified_docs": 1,
                "toasts": 0,
                "toast_timer_armed": False,
                "autosave_timer_armed": True,
            },
            "metrics": {"frames": 0, "renders": 0, "memory_mb": 120.0},
        }

    if case.endswith("-shell"):
        script_name, sheet_name, _ = case.split("-", 2)
        is_10k = sheet_name == "10k"
        details: dict = {"view_renders": {"readouts": 600}}
        if script_name == "hover":
            details.update(
                {
                    "hover_targets": 72,
                    "hover_transitions": 600,
                    "hover_mismatches": 0,
                    "net_highlight_frames": 200,
                    "overlay_paints": 600,
                }
            )
        return {
            "schema": 1,
            "kind": "run",
            "config": {
                "shell": True,
                "script": script_name,
                "sheet": sheet_name,
                "frames": 600,
                "warmup": 60,
                "window_logical": logical,
                "diagnostic_trace": True,
            },
            "environment": make_env(scale, logical),
            "frames": {"startup_draws": 3, "drawn": 600, "on_time": 600, "late": 0, "unmeasured": 0},
            "details": details,
            "warnings": [],
            "metrics": {
                "frame_ms": {"p99": 4.2 if is_10k else 2.1},
                "max_frame_ms": 9.5 if is_10k else 5.2,
                "missed_refreshes": 0,
                "present_intervals_over_2_5_refreshes": 0,
                "allocs_per_frame": {"ours": {"max": 0.0, "p99": 0.0}},
                "sheet_paints": 0 if script_name == "hover" else 600,
                "memory_mb": 195.0 if is_10k else 115.0,
            },
            "diagnostic_trace": make_trace(3, 60, 600),
        }

    ui_specs = {
        "menus-1k": ("menus", "1k", 240, 20, None),
        "panels-1k": ("panels", "1k", 180, 20, None),
        "popovers-1k": ("popovers", "1k", 240, 20, None),
        "dialogs-1k": ("dialogs", "1k", 120, 20, None),
        "chrome-hover-1k": ("chrome-hover", "1k", 300, 20, None),
        "instrument-drag-1k": ("instrument-drag", "1k", 600, 20, None),
        "resize-1k": ("resize", "1k", 240, 20, None),
        "tabs-1k": ("tabs", "1k", 60, 10, 2),
        "tabs-10k": ("tabs", "10k", 60, 10, 2),
        "theme-1k": ("theme", "1k", 600, 30, None),
        "theme-10k": ("theme", "10k", 600, 30, None),
        "open-10k": ("open", "10k", 5, 1, None),
        "save-10k": ("save", "10k", 20, 2, None),
        "autosave-10k": ("autosave", "10k", 20, 2, None),
    }
    script_name, sheet_name, iters, warmup, docs = ui_specs[case]
    cfg = {
        "script": script_name,
        "sheet": sheet_name,
        "iterations": iters,
        "warmup": warmup,
        "window_logical": logical,
    }
    if docs is not None:
        cfg["docs"] = docs

    details = {"refresh_interval_ms": 1000.0 / REFRESH_HZ}
    metrics: dict = {
        "dirty_to_present_ms": {"p99": 3.5},
        "frame_ms": {"p99": 2.8},
        "max_frame_ms": 12.0,
        "max_present_interval_ms": 16.6,
        "memory_mb": 210.0 if sheet_name == "10k" else 110.0,
    }

    if case in ("menus-1k", "chrome-hover-1k", "instrument-drag-1k"):
        metrics["shell_sheet_paints"] = 0
        metrics["modality_paints"] = 0
        details["modality_switches"] = 0
    if case == "instrument-drag-1k":
        details["frame_x"] = {"travel": 200.0}
    if case == "resize-1k":
        metrics["max_sheet_paints_per_frame"] = 1
    if case in ("tabs-1k", "tabs-10k"):
        details["uinv8_preserved"] = True
        metrics["dispatch_ms"] = {"p99": 0.4}
        if case == "tabs-10k":
            metrics["dirty_to_present_ms"] = {"p99": 8.2}
            metrics["memory_mb"] = 242.0
    if case in ("theme-1k", "theme-10k"):
        metrics.update(
            {
                "theme_switches": 20,
                "switch_windows": 20,
                "present_intervals_over_2_refreshes": 0,
                "present_intervals_over_2_5_refreshes": 0,
                "switch_max_present_interval_refreshes": 1.22,
                "theme_mismatches": 0,
                "sheet_paints_per_switch": {"min": 1, "max": 1},
            }
        )
    if case == "open-10k":
        metrics["step_gap_ms"] = {"max": 22.0}
        metrics["max_frame_ms"] = 24.0
        metrics["max_present_interval_ms"] = 25.0
    if case == "save-10k":
        metrics["ui_stall_ms"] = {"p99": 28.0}
    if case == "autosave-10k":
        metrics["ui_stall_ms"] = {"p99": 27.5}
        details.update(
            {
                "gesture_predicate_active_during_drag": True,
                "autosave_timer_armed_while_dirty": True,
                "autosave_timer_cleared_after_clean": True,
            }
        )

    return {
        "schema": 1,
        "kind": "ui",
        "config": cfg,
        "environment": make_env(scale, logical),
        "frames": {"drawn": iters, "on_time": iters, "late": 0, "unmeasured": 0},
        "details": details,
        "warnings": [],
        "metrics": metrics,
    }


def build_valid_attempt(root: Path) -> Path:
    attempt = root / "attempt-valid"
    (attempt / "s100").mkdir(parents=True)
    (attempt / "s125").mkdir(parents=True)

    schedule = summarize.expected_schedule()
    (attempt / "planned-order.txt").write_text("\n".join(schedule) + "\n", encoding="utf-8")
    (attempt / "order.txt").write_text("\n".join(schedule) + "\n", encoding="utf-8")
    sha = "a" * 64 + "  target/release/omnia-bench\n"
    (attempt / "binary-before.sha256").write_text(sha, encoding="utf-8")
    (attempt / "binary-after.sha256").write_text(sha, encoding="utf-8")

    (attempt / "uinv-app-tests.txt").write_text("test result: ok. 42 passed; 0 failed;\n", encoding="utf-8")
    (attempt / "utc-app-tests.txt").write_text("test result: ok. 36 passed; 0 failed;\n", encoding="utf-8")
    (attempt / "focus-tests.txt").write_text("test result: ok. 11 passed; 0 failed;\n", encoding="utf-8")
    (attempt / "scale-tests.txt").write_text(
        "test headless_workspace ... ok\n"
        "test headless_home ... ok\n"
        "test headless_first_boot ... ok\n"
        "test window_parity ... skipped\n",
        encoding="utf-8",
    )
    (attempt / "doc-undo-tests.txt").write_text("test result: ok. 5 passed; 0 failed;\n", encoding="utf-8")
    (attempt / "bench-ui-tests.txt").write_text("test result: ok. 30 passed; 0 failed;\n", encoding="utf-8")

    for scale, logical in summarize.SCALES:
        for rep in range(1, summarize.REPS + 1):
            for case in summarize.CASES:
                tag = f"s{scale}/rep{rep:02d}-{case}"
                (attempt / f"{tag}.json").write_text(
                    json.dumps(make_report(case, scale, logical)), encoding="utf-8"
                )
                (attempt / f"{tag}.before.txt").write_text("ok\n", encoding="utf-8")
                (attempt / f"{tag}.after.txt").write_text("ok\n", encoding="utf-8")
    return attempt


def mutate_case(attempt: Path, scale: int, case: str, fn, reps=range(1, summarize.REPS + 1)) -> None:
    for rep in reps:
        path = attempt / f"s{scale}/rep{rep:02d}-{case}.json"
        data = json.loads(path.read_text(encoding="utf-8"))
        fn(data)
        path.write_text(json.dumps(data), encoding="utf-8")


class SummarizeTests(unittest.TestCase):
    def test_valid_campaign_passes_and_writes_markdown(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            md_out = Path(td) / "table.md"
            rc = summarize.main(["summarize.py", str(attempt), "--markdown", str(md_out)])
            self.assertEqual(rc, 0)
            table = md_out.read_text(encoding="utf-8")
            for i in range(1, 11):
                self.assertIn(f"| **UB{i}** |", table)
            self.assertNotIn("**MISS**", table)

    def test_ub1_shell_share_fail(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 125, "start-shell", lambda d: d["metrics"]["start_ms"].update({"median": 280.0}))
            lines, passed, md = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UB1 shell share" in l for l in lines))
            self.assertIn("| **UB1** |", md)
            self.assertIn("**MISS**", md)

    def test_ub2_dialogs_fail(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 100, "dialogs-1k", lambda d: d["metrics"]["dirty_to_present_ms"].update({"p99": 18.0}))
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UB2 dialogs-1k d2p" in l for l in lines))

    def test_ub3_hover_sheet_paint_fail(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 100, "hover-1k-shell", lambda d: d["metrics"].update({"sheet_paints": 1}), reps=[3])
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "hover-1k-shell sheet_paints" in l for l in lines))

    def test_ub4_idle_renders_fail(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 125, "idle-shell", lambda d: d["metrics"].update({"renders": 1}), reps=[2])
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UB4 idle-shell" in l for l in lines))

    def test_ub5_warm_alloc_fail(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 100, "hover-1k-shell", lambda d: d["metrics"]["allocs_per_frame"]["ours"].update({"max": 1.0}), reps=[1])
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UB5/B10 hover-1k-shell" in l for l in lines))

    def test_b3_compositor_side_miss_excluded_while_omnia_miss_fails(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            # Compositor-side >1.5R skip must still PASS under T1.6 attribution.
            def add_comp_miss(d):
                d["metrics"]["missed_refreshes"] = 1
                d["diagnostic_trace"] = make_trace(3, 60, 600, over_limit_ns=int(2.1 * REFRESH_NS), compositor_side=True)

            mutate_case(attempt, 100, "pan-1k-shell", add_comp_miss, reps=[4])
            _, passed, _ = summarize.evaluate(attempt)
            self.assertTrue(passed)

            # Omnia-side >1.5R miss must FAIL.
            def add_omnia_miss(d):
                d["metrics"]["missed_refreshes"] = 1
                d["diagnostic_trace"] = make_trace(3, 60, 600, over_limit_ns=int(2.1 * REFRESH_NS), compositor_side=False)

            mutate_case(attempt, 100, "pan-1k-shell", add_omnia_miss, reps=[4])
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "pan-1k-shell 0 counted intervals" in l for l in lines))

    def test_ub6_tabs_10k_latency_and_uinv8_fail(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 100, "tabs-10k", lambda d: d["metrics"]["dirty_to_present_ms"].update({"p99": 51.0}))
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UB6 tabs-10k d2p" in l for l in lines))

        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 125, "tabs-10k", lambda d: d["details"].update({"uinv8_preserved": False}), reps=[5])
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UB6/UINV8" in l for l in lines))

    def test_ub7_theme_interval_fail(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 100, "theme-1k", lambda d: d["metrics"].update({"present_intervals_over_2_refreshes": 1}), reps=[7])
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UB7 theme-1k" in l for l in lines))

    def test_ub9_memory_1x_and_2x_fail(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 100, "zoom-10k-shell", lambda d: d["metrics"].update({"memory_mb": 305.0}), reps=[1])
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "1x 10k memory" in l for l in lines))

        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 125, "tabs-10k", lambda d: d["metrics"].update({"memory_mb": 455.0}), reps=[1])
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "2x 10k memory" in l for l in lines))

    def test_ub10_open_and_save_fail(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 100, "open-10k", lambda d: d["metrics"]["step_gap_ms"].update({"max": 52.0}), reps=[2])
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UB10/B5 open-10k" in l for l in lines))

        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 125, "save-10k", lambda d: d["metrics"]["ui_stall_ms"].update({"p99": 34.0}))
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UB10 save-10k" in l for l in lines))

    def test_validation_rejects_bad_gpu_warnings_schedule_and_hash(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(
                attempt,
                100,
                "menus-1k",
                lambda d: d["environment"]["gpu"].update({"is_software_emulated": True}),
                reps=[1],
            )
            with self.assertRaises(summarize.ValidationError):
                summarize.evaluate(attempt)

        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            mutate_case(attempt, 100, "menus-1k", lambda d: d.update({"warnings": ["window inactive"]}), reps=[1])
            with self.assertRaises(summarize.ValidationError):
                summarize.evaluate(attempt)

        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            (attempt / "binary-after.sha256").write_text("b" * 64 + "  bin\n", encoding="utf-8")
            with self.assertRaises(summarize.ValidationError):
                summarize.evaluate(attempt)

        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            (attempt / "order.txt").write_text("s100/rep01-start\n", encoding="utf-8")
            with self.assertRaises(summarize.ValidationError):
                summarize.evaluate(attempt)

    def test_uinv_test_failure_fails_gate(self):
        with tempfile.TemporaryDirectory() as td:
            attempt = build_valid_attempt(Path(td))
            (attempt / "uinv-app-tests.txt").write_text(
                "test result: FAILED. 41 passed; 1 failed;\n", encoding="utf-8"
            )
            lines, passed, _ = summarize.evaluate(attempt)
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in l and "UINV1-UINV14" in l for l in lines))


if __name__ == "__main__":
    unittest.main()
