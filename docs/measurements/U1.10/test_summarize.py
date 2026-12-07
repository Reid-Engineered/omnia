#!/usr/bin/env python3
"""Unit tests for summarize.py: python3 -B docs/measurements/U1.10/test_summarize.py"""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize  # noqa: E402

PASSING = {
    "start": {"warnings": [], "metrics": {"start_ms": {"median": 300.0}}},
    "start-shell": {"warnings": [], "metrics": {"start_ms": {"median": 350.0}}},
    "menus": {"warnings": [], "frames": {"unmeasured": 0},
              "details": {"refresh_interval_ms": 16.6667, "modality_switches": 0},
              "metrics": {"dirty_to_present_ms": {"p99": 12.0}, "shell_sheet_paints": 0}},
    "panels": {"warnings": [], "frames": {"unmeasured": 0},
               "details": {"refresh_interval_ms": 16.6667, "modality_switches": 0},
               "metrics": {"dirty_to_present_ms": {"p99": 14.0}, "shell_sheet_paints": 60}},
    "chrome-hover": {"warnings": [], "frames": {"unmeasured": 0},
                     "details": {"refresh_interval_ms": 16.6667, "modality_switches": 0},
                     "metrics": {"shell_sheet_paints": 0, "modality_paints": 0}},
    "resize": {"warnings": [], "frames": {"unmeasured": 0},
               "details": {"refresh_interval_ms": 16.6667, "modality_switches": 0},
               "metrics": {"max_sheet_paints_per_frame": 1}},
    "idle-shell": {"metrics": {"frames": 0, "renders": 0}},
    "pan-shell": {"warnings": [], "frames": {"unmeasured": 0},
                  "metrics": {"allocs_per_frame": {"ours": {"max": 0}}}},
    "zoom-shell": {"warnings": [], "frames": {"unmeasured": 0},
                   "metrics": {"allocs_per_frame": {"ours": {"max": 0}}}},
}


def write_attempt(root: Path, overrides=None):
    for scale in summarize.SCALES:
        (root / scale).mkdir(parents=True)
        for case in summarize.CASES:
            for rep in range(1, summarize.REPS + 1):
                report = copy.deepcopy(PASSING[case])
                if overrides:
                    overrides(scale, case, rep, report)
                (root / scale / f"rep{rep:02d}-{case}.json").write_text(json.dumps(report))


class Summarize(unittest.TestCase):
    def run_with(self, overrides=None):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp), overrides)
            return summarize.evaluate(summarize.load(Path(tmp)))

    def test_all_budgets_pass(self):
        lines, passed = self.run_with()
        self.assertTrue(passed, "\n".join(lines))

    def test_ub1_shell_share_over_80_ms_fails(self):
        def slow(scale, case, rep, report):
            if case == "start-shell":
                report["metrics"]["start_ms"]["median"] = 390.0
        _, passed = self.run_with(slow)
        self.assertFalse(passed)

    def test_ub2_reads_median_of_run_p99s(self):
        def one_slow(scale, case, rep, report):
            if case == "menus" and rep == 1:
                report["metrics"]["dirty_to_present_ms"]["p99"] = 40.0
        _, passed = self.run_with(one_slow)
        self.assertTrue(passed, "one slow rep does not move the median")

        def all_slow(scale, case, rep, report):
            if case == "panels":
                report["metrics"]["dirty_to_present_ms"]["p99"] = 20.0
        _, passed = self.run_with(all_slow)
        self.assertFalse(passed)

    def test_ub3_any_shell_paint_in_any_rep_fails(self):
        def paint(scale, case, rep, report):
            if case == "chrome-hover" and rep == 7:
                report["metrics"]["shell_sheet_paints"] = 1
        _, passed = self.run_with(paint)
        self.assertFalse(passed)

    def test_ub3_resize_two_paints_in_a_frame_fails(self):
        def double(scale, case, rep, report):
            if case == "resize" and scale == "s125":
                report["metrics"]["max_sheet_paints_per_frame"] = 2
        _, passed = self.run_with(double)
        self.assertFalse(passed)

    def test_ub4_idle_frame_fails(self):
        def frame(scale, case, rep, report):
            if case == "idle-shell" and rep == 3:
                report["metrics"]["frames"] = 1
        _, passed = self.run_with(frame)
        self.assertFalse(passed)

    def test_ub5_ours_allocation_fails(self):
        def alloc(scale, case, rep, report):
            if case == "zoom-shell":
                report["metrics"]["allocs_per_frame"]["ours"]["max"] = 1
        _, passed = self.run_with(alloc)
        self.assertFalse(passed)

    def test_warning_fails_the_run(self):
        def warn(scale, case, rep, report):
            if case == "menus" and rep == 2:
                report["warnings"] = ["window was not active"]
        _, passed = self.run_with(warn)
        self.assertFalse(passed)

    def test_missing_report_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp))
            (Path(tmp) / "s125" / "rep10-resize.json").unlink()
            with self.assertRaises(summarize.Incomplete):
                summarize.load(Path(tmp))


if __name__ == "__main__":
    unittest.main()
