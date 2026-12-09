#!/usr/bin/env python3
"""Unit tests for summarize.py: python3 -B docs/measurements/U5.5/test_summarize.py"""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize  # noqa: E402

APP_OK = "running 2 tests\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured\n"
BENCH_OK = "running 4 tests\ntest result: ok. 4 passed; 0 failed; 0 ignored; 0 measured\n"

PASSING_REPORT = {
    "warnings": [],
    "frames": {"drawn": 600, "unmeasured": 0},
    "details": {"refresh_interval_ms": 16.664, "modality_switches": 0},
    "instrument": {
        "kind": "FourChannelScope",
        "hz": 60,
        "stride": 1,
        "ticks": 600,
        "paints": 600,
        "renders": 600,
        "layer_renders": 600,
    },
    "metrics": {
        "frame_ms": {"p99": 3.5},
        "dirty_to_present_ms": {"p99": 5.2},
        "max_frame_ms": 6.8,
        "missed_refreshes": 0,
        "present_intervals_over_2_5_refreshes": 0,
        "sheet_paints": 0,
        "overlay_paints": 0,
        "sibling_chrome_renders": 0,
        "allocs_per_frame": {"ours": {"max": 0.0}, "total": {"max": 12.0}},
        "memory_mb": 162.5,
        "post_close_frames": 0,
        "post_close_renders": 0,
    },
    "post_close": {
        "frames": 0,
        "renders": 0,
        "layer_renders": 0,
        "open_count": 0,
        "frame_open": False,
        "stub_alive": False,
    },
}


def write_attempt(root: Path, overrides=None, logs=None):
    texts = {"u55-app-tests.txt": APP_OK, "u55-bench-tests.txt": BENCH_OK}
    texts.update(logs or {})
    for name, text in texts.items():
        if text is not None:
            (root / name).write_text(text)
    for scale in summarize.SCALES:
        (root / scale).mkdir(parents=True)
        for rep in range(1, summarize.REPS + 1):
            report = copy.deepcopy(PASSING_REPORT)
            if overrides:
                overrides(scale, rep, report)
            (root / scale / f"rep{rep:02d}-instrument-anim.json").write_text(json.dumps(report))


class Summarize(unittest.TestCase):
    def run_with(self, overrides=None, logs=None):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp), overrides, logs)
            return summarize.evaluate(summarize.load(Path(tmp)), Path(tmp))

    def test_all_checks_pass(self):
        lines, passed = self.run_with()
        self.assertTrue(passed, "\n".join(lines))

    def test_frame_p99_at_or_above_16ms_fails(self):
        def slow(scale, rep, report):
            if scale == "s125":
                report["metrics"]["frame_ms"]["p99"] = 16.0
        _, passed = self.run_with(slow)
        self.assertFalse(passed)

    def test_frame_p99_reads_median_of_run_p99s(self):
        def one_spike(scale, rep, report):
            if scale == "s100" and rep == 1:
                report["metrics"]["frame_ms"]["p99"] = 22.0
        _, passed = self.run_with(one_spike)
        self.assertTrue(passed, "one slow rep should not move the median")

    def test_dirty_to_present_over_refresh_fails(self):
        def slow(scale, rep, report):
            if scale == "s100":
                report["metrics"]["dirty_to_present_ms"]["p99"] = 17.0
        _, passed = self.run_with(slow)
        self.assertFalse(passed)

    def test_sheet_paint_fails(self):
        def paint(scale, rep, report):
            if rep == 4:
                report["metrics"]["sheet_paints"] = 1
        _, passed = self.run_with(paint)
        self.assertFalse(passed)

    def test_sibling_chrome_render_fails(self):
        def sibling(scale, rep, report):
            if rep == 7:
                report["metrics"]["sibling_chrome_renders"] = 1
        _, passed = self.run_with(sibling)
        self.assertFalse(passed)

    def test_warm_ours_alloc_fails(self):
        def alloc(scale, rep, report):
            if rep == 3:
                report["metrics"]["allocs_per_frame"]["ours"]["max"] = 1.0
        _, passed = self.run_with(alloc)
        self.assertFalse(passed)

    def test_post_close_frame_or_live_stub_fails(self):
        def leaky(scale, rep, report):
            if rep == 9:
                report["post_close"]["frames"] = 1
        _, passed = self.run_with(leaky)
        self.assertFalse(passed)

        def alive(scale, rep, report):
            if rep == 9:
                report["post_close"]["stub_alive"] = True
        _, passed = self.run_with(alive)
        self.assertFalse(passed)

    def test_b4_over_2_5_refreshes_fails(self):
        def miss(scale, rep, report):
            if rep == 2:
                report["metrics"]["present_intervals_over_2_5_refreshes"] = 1
        _, passed = self.run_with(miss)
        self.assertFalse(passed)

    def test_b5_over_50ms_fails(self):
        def stall(scale, rep, report):
            if rep == 6:
                report["metrics"]["max_frame_ms"] = 50.1
        _, passed = self.run_with(stall)
        self.assertFalse(passed)

    def test_b9_over_300mb_fails(self):
        def mem(scale, rep, report):
            if rep == 5:
                report["metrics"]["memory_mb"] = 300.0
        _, passed = self.run_with(mem)
        self.assertFalse(passed)

    def test_short_cadence_fails(self):
        def short(scale, rep, report):
            if rep == 1:
                report["instrument"]["ticks"] = 599
        _, passed = self.run_with(short)
        self.assertFalse(passed)

    def test_warning_or_unmeasured_fails(self):
        def warn(scale, rep, report):
            if rep == 1:
                report["warnings"] = ["window was not active"]
        _, passed = self.run_with(warn)
        self.assertFalse(passed)

        def unmeasured(scale, rep, report):
            if rep == 1:
                report["frames"]["unmeasured"] = 1
        _, passed = self.run_with(unmeasured)
        self.assertFalse(passed)

    def test_failed_or_filtered_test_logs_fail(self):
        _, passed = self.run_with(
            logs={"u55-app-tests.txt": "test result: FAILED. 1 passed; 1 failed; 0 ignored\n"}
        )
        self.assertFalse(passed)

        _, passed = self.run_with(
            logs={"u55-bench-tests.txt": "test result: ok. 2 passed; 0 failed; 0 ignored\n"}
        )
        self.assertFalse(passed)

    def test_missing_report_or_refresh_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp))
            (Path(tmp) / "s125" / "rep10-instrument-anim.json").unlink()
            with self.assertRaises(summarize.Incomplete):
                summarize.load(Path(tmp))

        def no_refresh(scale, rep, report):
            if rep == 1:
                report["details"]["refresh_interval_ms"] = None
        with self.assertRaises(summarize.Incomplete):
            self.run_with(no_refresh)


if __name__ == "__main__":
    unittest.main()
