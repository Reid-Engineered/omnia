#!/usr/bin/env python3
"""Unit tests for summarize.py: python3 -B docs/measurements/U3.8/test_summarize.py"""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize  # noqa: E402

UINV_OK = "running 8 tests\ntest result: ok. 8 passed; 0 failed; 0 ignored; 0 measured\n"

THEME = {
    "warnings": [],
    "frames": {"unmeasured": 0},
    "metrics": {
        "theme_switches": 20,
        "switch_windows": 20,
        "theme_mismatches": 0,
        "sheet_paints_per_switch": {"min": 1, "max": 1},
        "present_intervals_over_2_refreshes": 0,
        "present_intervals_over_2_5_refreshes": 0,
        "switch_max_present_interval_refreshes": 1.2,
    },
}

PASSING = {
    "start-home": {
        "warnings": [],
        "config": {"home": True, "recent": 20, "preview_primitives": 2000},
        "metrics": {"start_ms": {"median": 300.0}},
    },
    "theme-1k": THEME,
    "theme-10k": THEME,
}


def write_attempt(root: Path, overrides=None, uinv=UINV_OK):
    if uinv is not None:
        (root / "uinv-tests.txt").write_text(uinv)
    for scale in summarize.SCALES:
        (root / scale).mkdir(parents=True)
        for case in summarize.CASES:
            for rep in range(1, summarize.REPS + 1):
                report = copy.deepcopy(PASSING[case])
                if overrides:
                    overrides(scale, case, rep, report)
                (root / scale / f"rep{rep:02d}-{case}.json").write_text(json.dumps(report))


class Summarize(unittest.TestCase):
    def run_with(self, overrides=None, uinv=UINV_OK):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp), overrides, uinv)
            return summarize.evaluate(summarize.load(Path(tmp)), Path(tmp))

    def test_all_checks_pass(self):
        lines, passed = self.run_with()
        self.assertTrue(passed, "\n".join(lines))

    def test_ub1_home_median_at_400_ms_fails(self):
        def slow(scale, case, rep, report):
            if case == "start-home":
                report["metrics"]["start_ms"]["median"] = 400.0
        _, passed = self.run_with(slow)
        self.assertFalse(passed)

    def test_ub1_reads_median_of_runs(self):
        def one_slow(scale, case, rep, report):
            if case == "start-home" and rep == 1:
                report["metrics"]["start_ms"]["median"] = 900.0
        _, passed = self.run_with(one_slow)
        self.assertTrue(passed, "one slow rep does not move the median")

    def test_ub1_home_without_20_recent_entries_fails(self):
        def short(scale, case, rep, report):
            if case == "start-home" and rep == 4:
                report["config"]["recent"] = 5
        _, passed = self.run_with(short)
        self.assertFalse(passed)

    def test_ub7_present_interval_over_2_refreshes_at_1k_fails(self):
        def jank(scale, case, rep, report):
            if case == "theme-1k" and rep == 6:
                report["metrics"]["present_intervals_over_2_refreshes"] = 1
        _, passed = self.run_with(jank)
        self.assertFalse(passed)

    def test_ub7_10k_uses_the_2_5_refresh_count(self):
        def over_two_only(scale, case, rep, report):
            if case == "theme-10k":
                report["metrics"]["present_intervals_over_2_refreshes"] = 3
        _, passed = self.run_with(over_two_only)
        self.assertTrue(passed, "B4's limit at 10k is 2.5 refresh intervals")

        def over_two_and_a_half(scale, case, rep, report):
            if case == "theme-10k" and scale == "s125":
                report["metrics"]["present_intervals_over_2_5_refreshes"] = 1
        _, passed = self.run_with(over_two_and_a_half)
        self.assertFalse(passed)

    def test_theme_that_does_not_apply_fails(self):
        def mismatch(scale, case, rep, report):
            if case == "theme-1k" and rep == 2:
                report["metrics"]["theme_mismatches"] = 1
        _, passed = self.run_with(mismatch)
        self.assertFalse(passed)

    def test_two_sheet_paints_per_switch_fails(self):
        def twice(scale, case, rep, report):
            if case == "theme-10k" and rep == 9:
                report["metrics"]["sheet_paints_per_switch"] = {"min": 1, "max": 2}
        _, passed = self.run_with(twice)
        self.assertFalse(passed)

    def test_too_few_switch_windows_fails(self):
        def few(scale, case, rep, report):
            if case == "theme-1k" and rep == 3:
                report["metrics"]["switch_windows"] = 19
        _, passed = self.run_with(few)
        self.assertFalse(passed)

    def test_warning_fails_the_run(self):
        def warn(scale, case, rep, report):
            if case == "theme-10k" and rep == 2:
                report["warnings"] = ["window was not active"]
        _, passed = self.run_with(warn)
        self.assertFalse(passed)

    def test_uinv_failure_fails_the_gate(self):
        _, passed = self.run_with(
            uinv="test result: FAILED. 7 passed; 1 failed; 0 ignored; 0 measured\n")
        self.assertFalse(passed)

    def test_uinv_filter_matching_too_few_tests_fails(self):
        _, passed = self.run_with(
            uinv="test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured\n")
        self.assertFalse(passed)

    def test_missing_uinv_log_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp), uinv=None)
            with self.assertRaises(summarize.Incomplete):
                summarize.evaluate(summarize.load(Path(tmp)), Path(tmp))

    def test_missing_report_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp))
            (Path(tmp) / "s125" / "rep10-theme-10k.json").unlink()
            with self.assertRaises(summarize.Incomplete):
                summarize.load(Path(tmp))


if __name__ == "__main__":
    unittest.main()
