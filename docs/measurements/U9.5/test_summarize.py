#!/usr/bin/env python3
"""Unit tests for summarize.py: python3 -B docs/measurements/U9.5/test_summarize.py"""

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize  # noqa: E402

PASS, MISS, INVALID = 0, 1, 2


def write_attempt(root, change=None):
    order = "\n".join(summarize.planned_order()) + "\n"
    (root / "planned-order.txt").write_text(order)
    (root / "order.txt").write_text(order)
    for name in ("binary-before.sha256", "binary-after.sha256"):
        (root / name).write_text("abc  omnia-bench\n")
    for scale, (factor, logical) in summarize.SCALES.items():
        (root / scale).mkdir()
        for case, projects in summarize.CASES.items():
            for rep in range(1, summarize.REPS + 1):
                report = {
                    "config": {"home": True, "recent": 20, "preview_primitives": 2000,
                               "projects": projects, "designs_per_project": 2000,
                               "entries_per_project": 20000, "runs": summarize.RUNS,
                               "window_logical": [float(v) for v in logical]},
                    "environment": {"os": "linux"},
                    "windows": [{"fullscreen": True, "present_confirmed": True,
                                 "scale_factor": factor, "viewport_logical": list(logical),
                                 "gpu": {"is_software_emulated": False}}
                                for _ in range(summarize.RUNS)],
                    "samples_ms": [300.0] * summarize.RUNS,
                    "metrics": {"start_ms": {"median": 300.0}},
                }
                if change:
                    change(scale, case, rep, report)
                (root / scale / f"rep{rep:02d}-{case}.json").write_text(json.dumps(report))


def take(report, ms):
    report["samples_ms"] = [ms] * summarize.RUNS
    report["metrics"]["start_ms"]["median"] = ms


class Summarize(unittest.TestCase):
    def verdict(self, change=None, files=None):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp), change)
            if files:
                files(Path(tmp))
            with contextlib.redirect_stdout(io.StringIO()):
                return summarize.main(["", tmp])

    def one_run(self, edit):
        """The verdict when `edit` changed a single report at 125%."""
        def change(scale, case, rep, report):
            if (scale, case, rep) == ("s125", "start-home-projects", 7):
                edit(report)
        return self.verdict(change)

    def test_passes_below_the_budget(self):
        self.assertEqual(self.verdict(), PASS)

    def test_either_case_at_400_ms_fails(self):
        for slow in summarize.CASES:
            def change(scale, case, rep, report):
                if case == slow and scale == "s125":
                    take(report, 400.0)
            self.assertEqual(self.verdict(change), MISS, slow)

    def test_one_slow_repetition_does_not_decide(self):
        self.assertEqual(self.one_run(lambda r: take(r, 900.0)), PASS)

    def test_a_median_that_is_not_that_of_the_samples_is_invalid(self):
        self.assertEqual(self.one_run(lambda r: r.update(samples_ms=[900.0] * 5)), INVALID)
        self.assertEqual(self.one_run(lambda r: r.update(samples_ms=[300.0] * 4)), INVALID)
        self.assertEqual(self.one_run(lambda r: r.update(samples_ms=[float("nan")] * 5)), INVALID)

    def test_another_case_or_machine_is_invalid(self):
        for key, value in (("projects", 0), ("recent", 1), ("runs", 1), ("home", False),
                           ("preview_primitives", 0), ("window_logical", [1920.0, 1080.0])):
            self.assertEqual(self.one_run(lambda r: r["config"].update({key: value})), INVALID, key)
        self.assertEqual(self.one_run(lambda r: r["environment"].update(os="macos")), INVALID)

    def test_a_window_under_other_conditions_is_invalid(self):
        for key, value in (("fullscreen", False), ("present_confirmed", None),
                           ("present_confirmed", False), ("scale_factor", 1.0),
                           ("viewport_logical", [1920, 1080]), ("viewport_logical", []),
                           ("gpu", {"is_software_emulated": True}), ("gpu", None)):
            self.assertEqual(self.one_run(lambda r: r["windows"][4].update({key: value})),
                             INVALID, (key, value))
        self.assertEqual(self.one_run(lambda r: r["windows"].pop()), INVALID)
        self.assertEqual(self.one_run(lambda r: r.pop("windows")), INVALID)

    def test_another_order_or_binary_is_invalid(self):
        for name in ("order.txt", "planned-order.txt"):
            def reorder(root):
                lines = (root / name).read_text().split()
                (root / name).write_text("\n".join(reversed(lines)))
            self.assertEqual(self.verdict(files=reorder), INVALID, name)
        self.assertEqual(
            self.verdict(files=lambda r: (r / "binary-after.sha256").write_text("def  x\n")),
            INVALID)
        self.assertEqual(self.verdict(files=lambda r: (r / "order.txt").unlink()), INVALID)

    def test_a_missing_or_malformed_report_is_invalid(self):
        report = Path("s125") / "rep10-start-home.json"
        self.assertEqual(self.verdict(files=lambda r: (r / report).write_text("{")), INVALID)
        self.assertEqual(self.verdict(files=lambda r: (r / report).unlink()), INVALID)

    def test_the_order_rotates(self):
        order = summarize.planned_order()
        self.assertEqual(order[:4], ["s100/rep01-start-home", "s100/rep01-start-home-projects",
                                     "s100/rep02-start-home-projects", "s100/rep02-start-home"])
        self.assertEqual(len(order), 40)


if __name__ == "__main__":
    unittest.main()
