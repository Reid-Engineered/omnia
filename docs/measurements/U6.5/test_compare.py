import json
import tempfile
import unittest
from pathlib import Path
from compare import CASES, Incomplete, compare


class UpgradeComparison(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base, self.candidate = [Path(self.temp.name) / name for name in ("base", "candidate")]
        for folder in (self.base, self.candidate):
            folder.mkdir()
            tags = [f"s{scale}/rep{rep:02d}-{CASES[(rep - 1 + slot) % len(CASES)]}"
                    for scale in (100, 125) for rep in range(1, 11) for slot in range(len(CASES))]
            (folder / "status.txt").write_text("PASS\n")
            for name in ("planned-order.txt", "order.txt"):
                (folder / name).write_text("\n".join(tags) + "\n")
            for tag in tags:
                path = folder / f"{tag}.json"
                path.parent.mkdir(exist_ok=True)
                path.write_text(json.dumps({"metrics": {"frame_ms": {"p99": 100}}}))

    def change_case(self, value):
        for rep in range(1, 11):
            path = self.candidate / f"s100/rep{rep:02d}-{CASES[0]}.json"
            path.write_text(json.dumps({"metrics": {"frame_ms": {"p99": value}}}))

    def test_ten_percent_boundary_and_regression(self):
        self.change_case(110)
        self.assertTrue(compare(self.base, self.candidate)["passed"])
        self.change_case(110.1)
        self.assertFalse(compare(self.base, self.candidate)["passed"])

    def test_failed_budget_campaign_still_fails_the_comparison(self):
        (self.base / "status.txt").write_text("FAIL\n")
        report = compare(self.base, self.candidate)
        self.assertFalse(report["passed"])
        self.assertEqual(report["base_budget_status"], "FAIL")
        self.assertTrue(report["comparisons"])

    def test_missing_run_is_incomplete(self):
        (self.candidate / f"s100/rep01-{CASES[0]}.json").unlink()
        with self.assertRaises(Incomplete):
            compare(self.base, self.candidate)

    def test_non_finite_metric_is_incomplete(self):
        self.change_case(float("nan"))
        with self.assertRaises(Incomplete):
            compare(self.base, self.candidate)

    def test_changed_metric_schema_is_incomplete(self):
        path = self.candidate / f"s100/rep01-{CASES[0]}.json"
        path.write_text('{"metrics": {}}')
        with self.assertRaises(Incomplete):
            compare(self.base, self.candidate)

    def test_changed_schedule_is_incomplete(self):
        (self.candidate / "order.txt").write_text("")
        with self.assertRaises(Incomplete):
            compare(self.base, self.candidate)

    def test_does_not_discard_outlier_and_reports_range(self):
        (self.candidate / f"s100/rep10-{CASES[0]}.json").write_text('{"metrics":{"frame_ms":{"p99":1000}}}')
        report = compare(self.base, self.candidate)
        self.assertTrue(report["passed"])
        self.assertEqual(report["comparisons"][0]["candidate"], {"median": 100.0, "range": [100, 1000]})
