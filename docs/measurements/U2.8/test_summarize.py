#!/usr/bin/env python3
"""Unit tests for docs/measurements/U2.8/summarize.py."""

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize  # noqa: E402


def make_env(scale: int, logical: list[float]) -> dict:
    return {
        "os": "linux",
        "fullscreen": True,
        "scale_factor": scale / 100.0,
        "viewport_device": [1920.0, 1080.0],
        "viewport_logical": logical,
        "refresh_hz": 60.0,
        "gpu": {
            "is_software_emulated": False,
            "device_name": "Intel(R) HD Graphics 620 (KBL GT2)",
            "driver_name": "Intel open-source Mesa driver",
        },
    }


def make_report(case: str, scale: int, logical: list[float]) -> dict:
    if case == "idle-shell":
        return {
            "schema": 1,
            "kind": "idle",
            "config": {
                "sheet": "empty",
                "shell": True,
                "docs": 2,
                "modified": True,
                "seconds": 10.0,
                "settle_ms": 1000,
                "window_logical": logical,
            },
            "environment": make_env(scale, logical),
            "shell": {
                "docs": 2,
                "modified_docs": 1,
                "toasts": 0,
                "toast_timer_armed": False,
                "autosave_timer_armed": True,
            },
            "metrics": {"frames": 0, "renders": 0, "cpu_percent": 0.0, "memory_mb": 120.0},
        }
    script, sheet = case.split("-", 1)
    iters, warmup, docs = {
        "open": (5, 1, 1),
        "save": (20, 2, 1),
        "autosave": (20, 2, 1),
        "tabs": (60, 10, 2),
    }[script]
    metrics = {
        "frame_ms": {"p50": 1.5, "p95": 2.0, "p99": 2.4, "max": 3.5, "mean": 1.6},
        "dirty_to_present_ms": {"p50": 2.0, "p95": 3.0, "p99": 4.0, "max": 6.0, "mean": 2.2},
        "max_frame_ms": 12.0 if sheet == "10k" else 4.0,
        "max_present_interval_ms": 16.7,
        "memory_mb": 280.0 if sheet == "10k" else 140.0,
    }
    details = {}
    if script == "open":
        metrics["step_gap_ms"] = {"p50": 16.6, "p95": 17.0, "p99": 18.0, "max": 19.0, "mean": 16.7}
        metrics["ui_stall_ms"] = {"p50": 16.6, "p95": 17.0, "p99": 18.0, "max": 19.0, "mean": 16.7}
        metrics["load_wall_ms"] = {"p50": 95.0, "p95": 105.0, "p99": 110.0, "max": 115.0, "mean": 98.0}
        details = {"parts": 10000 if sheet == "10k" else 1000, "iterations_completed": iters}
    elif script == "save":
        metrics["ui_stall_ms"] = {"p50": 22.0, "p95": 25.0, "p99": 27.0, "max": 29.0, "mean": 23.0}
        metrics["save_wall_ms"] = {"p50": 35.0, "p95": 40.0, "p99": 45.0, "max": 48.0, "mean": 37.0}
        details = {"saved_bytes": 4_900_000, "iterations_completed": iters}
    elif script == "autosave":
        metrics["ui_stall_ms"] = {"p50": 23.0, "p95": 26.0, "p99": 28.0, "max": 30.0, "mean": 24.0}
        metrics["autosave_wall_ms"] = {"p50": 40.0, "p95": 45.0, "p99": 49.0, "max": 52.0, "mean": 42.0}
        details = {
            "gesture_predicate_active_during_drag": True,
            "autosave_timer_armed_while_dirty": True,
            "autosave_timer_cleared_after_clean": True,
            "iterations_completed": iters,
        }
    elif script == "tabs":
        metrics["dispatch_ms"] = {"p50": 0.2, "p95": 0.3, "p99": 0.4, "max": 0.5, "mean": 0.2}
        details = {"uinv8_preserved": True, "uinv8_failures": [], "switches": iters, "docs": 2}
    return {
        "schema": 1,
        "kind": "ui",
        "config": {
            "sheet": sheet,
            "script": script,
            "docs": docs,
            "iterations": iters,
            "warmup": warmup,
            "window_logical": logical,
            "scene_counts": False,
        },
        "environment": make_env(scale, logical),
        "frames": {
            "drawn": iters if script == "tabs" else 25,
            "on_time": iters if script == "tabs" else 25,
            "late": 0,
            "unmeasured": 0,
            "wall_s": 1.0,
        },
        "details": details,
        "warnings": [],
        "metrics": metrics,
    }


def write_attempt(root: Path, mutate=None) -> Path:
    schedule = summarize.expected_schedule()
    (root / "planned-order.txt").write_text("\n".join(schedule) + "\n", encoding="utf-8")
    (root / "order.txt").write_text("\n".join(schedule) + "\n", encoding="utf-8")
    sha = "a" * 64 + "  target/release/omnia-bench\n"
    (root / "binary-before.sha256").write_text(sha, encoding="utf-8")
    (root / "binary-after.sha256").write_text(sha, encoding="utf-8")
    for scale, logical in summarize.SCALES:
        (root / f"s{scale}").mkdir(exist_ok=True)
        for rep in range(1, summarize.REPS + 1):
            for case in summarize.CASES:
                tag = f"s{scale}/rep{rep:02d}-{case}"
                rep_obj = make_report(case, scale, logical)
                if mutate:
                    mutate(tag, case, rep_obj)
                (root / f"{tag}.json").write_text(json.dumps(rep_obj), encoding="utf-8")
                (root / f"{tag}.before.txt").write_text("ok\n", encoding="utf-8")
                (root / f"{tag}.after.txt").write_text("ok\n", encoding="utf-8")
    return root


class SummarizeTests(unittest.TestCase):
    def test_valid_campaign_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            lines, passed = summarize.summarize(write_attempt(Path(tmp)))
            self.assertTrue(passed, "\n".join(lines))
            self.assertIn("OVERALL: PASS", lines[-1])

    def test_open_1k_uses_33_3_ms_b5_limit(self) -> None:
        def bump(tag, case, obj):
            if tag == "s100/rep04-open-1k":
                obj["metrics"]["max_frame_ms"] = 35.0

        with tempfile.TemporaryDirectory() as tmp:
            lines, passed = summarize.summarize(write_attempt(Path(tmp), bump))
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in line and "open-1k" in line for line in lines))

    def test_open_10k_present_interval_stall_fails_b1_gate(self) -> None:
        def bump(tag, case, obj):
            if tag == "s100/rep02-open-10k":
                obj["metrics"]["max_present_interval_ms"] = 62.0

        with tempfile.TemporaryDirectory() as tmp:
            lines, passed = summarize.summarize(write_attempt(Path(tmp), bump))
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in line and "open-10k" in line for line in lines))

    def test_open_10k_step_gap_stall_fails_b1_gate(self) -> None:
        def bump(tag, case, obj):
            if tag == "s125/rep05-open-10k":
                obj["metrics"]["step_gap_ms"]["max"] = 58.0

        with tempfile.TemporaryDirectory() as tmp:
            lines, passed = summarize.summarize(write_attempt(Path(tmp), bump))
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in line and "open-10k" in line for line in lines))

    def test_ub10_save_over_budget_fails(self) -> None:
        def bump(tag, case, obj):
            if case == "save-10k":
                obj["metrics"]["ui_stall_ms"]["p99"] = 35.0

        with tempfile.TemporaryDirectory() as tmp:
            lines, passed = summarize.summarize(write_attempt(Path(tmp), bump))
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in line and "save-10k" in line for line in lines))

    def test_ub4_nonzero_idle_render_fails(self) -> None:
        def bump(tag, case, obj):
            if tag == "s100/rep03-idle-shell":
                obj["metrics"]["renders"] = 1

        with tempfile.TemporaryDirectory() as tmp:
            lines, passed = summarize.summarize(write_attempt(Path(tmp), bump))
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in line and "idle-shell" in line for line in lines))

    def test_ub4_unarmed_autosave_timer_fails(self) -> None:
        def bump(tag, case, obj):
            if tag == "s125/rep02-idle-shell":
                obj["shell"]["autosave_timer_armed"] = False

        with tempfile.TemporaryDirectory() as tmp:
            lines, passed = summarize.summarize(write_attempt(Path(tmp), bump))
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in line and "idle-shell" in line for line in lines))

    def test_uinv8_failure_on_tabs_10k_fails_even_though_ub6_is_record_only(self) -> None:
        def bump(tag, case, obj):
            if tag == "s125/rep01-tabs-10k":
                obj["details"]["uinv8_preserved"] = False

        with tempfile.TemporaryDirectory() as tmp:
            lines, passed = summarize.summarize(write_attempt(Path(tmp), bump))
            self.assertFalse(passed)
            self.assertTrue(any("FAIL" in line and "UINV8 tabs-10k" in line for line in lines))

    def test_non_empty_warnings_fail_validation(self) -> None:
        def bump(tag, case, obj):
            if tag == "s100/rep01-tabs-1k":
                obj["warnings"] = ["window was not active: present intervals are not recorded"]

        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(SystemExit) as ctx:
                summarize.summarize(write_attempt(Path(tmp), bump))
            self.assertIn("VALIDATION ERROR", str(ctx.exception))

    def test_unmeasured_or_short_tabs_frames_fail_validation(self) -> None:
        def bump_unmeasured(tag, case, obj):
            if tag == "s100/rep01-tabs-1k":
                obj["frames"]["unmeasured"] = 2

        def bump_drawn(tag, case, obj):
            if tag == "s125/rep01-tabs-1k":
                obj["frames"]["drawn"] = 58

        for fn in (bump_unmeasured, bump_drawn):
            with tempfile.TemporaryDirectory() as tmp:
                with self.assertRaises(SystemExit) as ctx:
                    summarize.summarize(write_attempt(Path(tmp), fn))
                self.assertIn("VALIDATION ERROR", str(ctx.exception))

    def test_missing_metric_raises_validation_error_not_keyerror(self) -> None:
        def drop_metric(tag, case, obj):
            if tag == "s100/rep01-save-10k":
                del obj["metrics"]["ui_stall_ms"]

        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(SystemExit) as ctx:
                summarize.summarize(write_attempt(Path(tmp), drop_metric))
            self.assertIn("VALIDATION ERROR", str(ctx.exception))

    def test_wrong_schedule_raises_validation_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            attempt = write_attempt(Path(tmp))
            (attempt / "order.txt").write_text("s100/rep01-open-1k\n", encoding="utf-8")
            with self.assertRaises(SystemExit):
                summarize.summarize(attempt)


if __name__ == "__main__":
    unittest.main()
