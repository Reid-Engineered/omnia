#!/usr/bin/env python3
"""Unit tests for summarize.py: python3 -B docs/measurements/U4.7/test_summarize.py"""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize  # noqa: E402

UTC_OK = "running 13 tests\ntest result: ok. 13 passed; 0 failed; 0 ignored; 0 measured\n"
FOCUS_OK = "running 11 tests\ntest result: ok. 11 passed; 0 failed; 0 ignored; 0 measured\n"
SCALE_OK = (
    "test headless_workspace_chrome_at_all_scales_and_live_change ... ok\n"
    "test headless_utc_scale_workspace_parity ... ok\n"
    "test headless_other_screens_and_text_field_caret_alignment ... ok\n"
    "test window_utc_scale_matches_fresh ... skipped: render_to_image unsupported\n"
)

CHROME_UB2 = {
    "warnings": [],
    "frames": {"unmeasured": 0},
    "config": {"iterations": 120},
    "details": {"refresh_interval_ms": 16.6667, "modality_switches": 0},
    "metrics": {
        "dirty_to_present_ms": {"p99": 12.0},
        "frame_ms": {"p99": 11.0},
        "shell_sheet_paints": 120,
        "modality_paints": 0,
    },
}

PASSING = {
    "popovers": CHROME_UB2,
    "dialogs": CHROME_UB2,
    "instrument-drag": {
        "warnings": [],
        "frames": {"unmeasured": 0},
        "details": {
            "refresh_interval_ms": 16.6667,
            "modality_switches": 0,
            "frame_x": {"min": 24.0, "max": 224.0, "travel": 200.0},
        },
        "metrics": {
            "dirty_to_present_ms": {"p99": 9.0},
            "shell_sheet_paints": 0,
            "modality_paints": 0,
        },
    },
    "resize": {
        "warnings": [],
        "frames": {"unmeasured": 0},
        "details": {"refresh_interval_ms": 16.6667, "modality_switches": 0},
        "metrics": {"max_sheet_paints_per_frame": 1},
    },
}


def write_attempt(root: Path, overrides=None, logs=None):
    texts = {"utc-tests.txt": UTC_OK, "focus-tests.txt": FOCUS_OK, "scale-tests.txt": SCALE_OK}
    texts.update(logs or {})
    for name, text in texts.items():
        if text is not None:
            (root / name).write_text(text)
    for scale in summarize.SCALES:
        (root / scale).mkdir(parents=True)
        for case in summarize.CASES:
            for rep in range(1, summarize.REPS + 1):
                report = copy.deepcopy(PASSING[case])
                if overrides:
                    overrides(scale, case, rep, report)
                (root / scale / f"rep{rep:02d}-{case}.json").write_text(json.dumps(report))


class Summarize(unittest.TestCase):
    def run_with(self, overrides=None, logs=None):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp), overrides, logs)
            return summarize.evaluate(summarize.load(Path(tmp)), Path(tmp))

    def test_all_checks_pass(self):
        lines, passed = self.run_with()
        self.assertTrue(passed, "\n".join(lines))

    def test_ub2_dirty_to_present_over_one_refresh_fails(self):
        def slow(scale, case, rep, report):
            if case == "dialogs":
                report["metrics"]["dirty_to_present_ms"]["p99"] = 17.0
        _, passed = self.run_with(slow)
        self.assertFalse(passed)

    def test_ub2_reads_median_of_run_p99s(self):
        def one_slow(scale, case, rep, report):
            if case == "popovers" and rep == 1:
                report["metrics"]["dirty_to_present_ms"]["p99"] = 40.0
        _, passed = self.run_with(one_slow)
        self.assertTrue(passed, "one slow rep does not move the median of run p99s")

    def test_ub2_frame_p99_over_b3_fails(self):
        def slow(scale, case, rep, report):
            if case == "popovers" and scale == "s125":
                report["metrics"]["frame_ms"]["p99"] = 16.7
        _, passed = self.run_with(slow)
        self.assertFalse(passed)

    def test_ub2_dialog_sheet_paints_are_informational(self):
        lines, passed = self.run_with()
        self.assertTrue(passed)
        self.assertTrue(any(line.startswith("INFO") and "dialogs" in line for line in lines))

    def test_ub3_instrument_drag_shell_paint_fails(self):
        def paint(scale, case, rep, report):
            if case == "instrument-drag" and rep == 5:
                report["metrics"]["shell_sheet_paints"] = 1
        _, passed = self.run_with(paint)
        self.assertFalse(passed)

    def test_ub3_instrument_drag_modality_paint_over_switches_fails(self):
        def over(scale, case, rep, report):
            if case == "instrument-drag" and rep == 2:
                report["metrics"]["modality_paints"] = 1
        _, passed = self.run_with(over)
        self.assertFalse(passed)

    def test_ub3_instrument_drag_that_did_not_travel_fails(self):
        def short(scale, case, rep, report):
            if case == "instrument-drag" and rep == 7:
                report["details"]["frame_x"]["travel"] = 120.0
        _, passed = self.run_with(short)
        self.assertFalse(passed)

    def test_ub3_resize_two_sheet_paints_in_a_frame_fails(self):
        def twice(scale, case, rep, report):
            if case == "resize" and rep == 9:
                report["metrics"]["max_sheet_paints_per_frame"] = 2
        _, passed = self.run_with(twice)
        self.assertFalse(passed)

    def test_warning_fails_the_run(self):
        def warn(scale, case, rep, report):
            if case == "popovers" and rep == 2:
                report["warnings"] = ["window was not active"]
        _, passed = self.run_with(warn)
        self.assertFalse(passed)

    def test_unmeasured_frames_fail_the_run(self):
        def unmeasured(scale, case, rep, report):
            if case == "popovers" and rep == 3:
                report["frames"]["unmeasured"] = 120
        _, passed = self.run_with(unmeasured)
        self.assertFalse(passed)

    def test_failed_utc_test_fails_the_gate(self):
        _, passed = self.run_with(
            logs={"utc-tests.txt": "test result: FAILED. 12 passed; 1 failed; 0 ignored\n"})
        self.assertFalse(passed)

    def test_filter_matching_too_few_focus_tests_fails(self):
        _, passed = self.run_with(
            logs={"focus-tests.txt": "test result: ok. 2 passed; 0 failed; 0 ignored\n"})
        self.assertFalse(passed)

    def test_failed_scale_check_fails_the_gate(self):
        _, passed = self.run_with(logs={
            "scale-tests.txt": SCALE_OK + "test window_utc_scale_matches_fresh ... FAILED\n"})
        self.assertFalse(passed)

    def test_scale_log_with_too_few_ok_lines_fails(self):
        _, passed = self.run_with(logs={
            "scale-tests.txt": "test headless_utc_scale_workspace_parity ... ok\n"})
        self.assertFalse(passed)

    def test_window_scale_check_passing_counts_as_ok(self):
        _, passed = self.run_with(logs={
            "scale-tests.txt": SCALE_OK.replace(
                "skipped: render_to_image unsupported", "ok (8 pixel+scene parity checks)")})
        self.assertTrue(passed)

    def test_missing_test_log_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp), logs={"focus-tests.txt": None})
            with self.assertRaises(summarize.Incomplete):
                summarize.evaluate(summarize.load(Path(tmp)), Path(tmp))

    def test_missing_report_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp))
            (Path(tmp) / "s125" / "rep10-resize.json").unlink()
            with self.assertRaises(summarize.Incomplete):
                summarize.load(Path(tmp))

    def test_unknown_refresh_interval_is_incomplete(self):
        def unknown(scale, case, rep, report):
            if case == "dialogs" and rep == 1:
                report["details"]["refresh_interval_ms"] = None
        with self.assertRaises(summarize.Incomplete):
            self.run_with(unknown)


if __name__ == "__main__":
    unittest.main()
