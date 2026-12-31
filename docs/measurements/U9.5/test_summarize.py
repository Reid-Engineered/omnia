#!/usr/bin/env python3
"""Unit tests for summarize.py: python3 -B docs/measurements/U9.5/test_summarize.py"""

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize  # noqa: E402


def write_attempt(root, change=None):
    for scale in summarize.SCALES:
        (root / scale).mkdir()
        for case, projects in summarize.CASES.items():
            for rep in range(1, summarize.REPS + 1):
                report = {
                    "config": {"home": True, "recent": 20, "preview_primitives": 2000,
                               "projects": projects, "designs_per_project": 2000,
                               "entries_per_project": 20000},
                    "samples_ms": [300.0] * summarize.RUNS,
                    "metrics": {"start_ms": {"median": 300.0}},
                }
                if change:
                    change(scale, case, rep, report)
                (root / scale / f"rep{rep:02d}-{case}.json").write_text(json.dumps(report))


class Summarize(unittest.TestCase):
    def passed(self, change=None):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp), change)
            return summarize.evaluate(summarize.load(Path(tmp)))[1]

    def test_passes_below_the_budget(self):
        self.assertTrue(self.passed())

    def test_either_case_at_400_ms_fails(self):
        for slow in summarize.CASES:
            def change(scale, case, rep, report):
                if case == slow and scale == "s125":
                    report["metrics"]["start_ms"]["median"] = 400.0
            self.assertFalse(self.passed(change), slow)

    def test_one_slow_repetition_does_not_decide(self):
        def change(scale, case, rep, report):
            if rep == 1:
                report["metrics"]["start_ms"]["median"] = 900.0
        self.assertTrue(self.passed(change))

    def test_a_run_without_its_projects_fails(self):
        def change(scale, case, rep, report):
            if rep == 7:
                report["config"]["projects"] = 0
        self.assertFalse(self.passed(change))

    def test_a_missing_or_malformed_report_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp))
            report = Path(tmp) / "s125" / "rep10-start-home.json"
            report.write_text("{")
            self.assertEqual(summarize.main(["", tmp]), 2)
            report.unlink()
            self.assertEqual(summarize.main(["", tmp]), 2)


if __name__ == "__main__":
    unittest.main()
