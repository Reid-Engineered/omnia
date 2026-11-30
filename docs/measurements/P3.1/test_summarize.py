"""P3.1 evidence validation regressions; no timing or budget certification."""
import copy
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("summary", Path(__file__).with_name("summarize.py"))
summary = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(summary)


class ReferenceEvidence(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for name in ("gui-planned-order.txt", "gui-order.txt"):
            (self.root / name).write_text("\n".join(summary.gui_schedule()) + "\n")
        for name in ("binaries-before.sha256", "binaries-after.sha256"):
            (self.root / name).write_text("\n".join(f"{i:064x}  bin{i}" for i in range(5)))
        (self.root / "raw").mkdir()
        (self.root / "raw/memory-preview_move_100_10k.csv").touch()
        for tag in summary.gui_schedule():
            scale = 1 if tag.startswith("s100/") else 1.25
            logical = [1920, 1080] if scale == 1 else [1536, 864]
            script = tag.rsplit("-", 1)[1]
            report = dict(schema=1, kind="start" if script == "start" else "run",
                          config=dict(sheet="empty" if script == "start" else "embedded-10k",
                                      window_logical=logical, script=script, runs=10, frames=120, warmup=20),
                          environment=dict(os="linux", fullscreen=True, scale_factor=scale,
                                           viewport_device=[1920, 1080], viewport_logical=logical, refresh_hz=60,
                                           gpu=dict(is_software_emulated=False, device_name="HD Graphics 620", driver_name="Mesa")),
                          samples_ms=[100] * 10,
                          metrics=dict(start_ms=dict(median=100), memory_mb=200,
                                       allocs_per_frame=dict(ours=dict(max=0))))
            path = self.root / f"{tag}.json"
            path.parent.mkdir(exist_ok=True)
            path.write_text(json.dumps(report))
            for phase in ("before", "after"):
                (self.root / f"{tag}.{phase}.txt").touch()

    def test_complete_reference_evidence(self):
        self.assertEqual(len(summary.reference_gui(self.root)), 6)

    def test_changed_binary_rejected(self):
        (self.root / "binaries-after.sha256").write_text("changed")
        with self.assertRaises(SystemExit):
            summary.reference_gui(self.root)

    def test_missing_gui_run_rejected(self):
        (self.root / "s125/rep10-zoom.json").unlink()
        with self.assertRaises(FileNotFoundError):
            summary.reference_gui(self.root)

    def test_wrong_workload_viewport_and_invalid_metrics_rejected(self):
        path = self.root / "s100/rep01-pan.json"
        original = json.loads(path.read_text())
        for section, key, value in [("config", "sheet", "empty"), ("environment", "fullscreen", False),
                                    ("environment", "scale_factor", 1.25), ("metrics", "memory_mb", None),
                                    ("metrics", "memory_mb", float("nan")), ("metrics", "memory_mb", -1)]:
            with self.subTest(section=section, key=key, value=value):
                report = copy.deepcopy(original)
                report[section][key] = value
                path.write_text(json.dumps(report))
                with self.assertRaises(SystemExit):
                    summary.reference_gui(self.root)

    def test_budget_failure_reported_without_discarding_campaign(self):
        path = self.root / "s100/rep01-pan.json"
        report = json.loads(path.read_text())
        report["metrics"]["memory_mb"] = 300
        path.write_text(json.dumps(report))
        self.assertTrue(any("s100 pan: FAIL" in line for line in summary.reference_gui(self.root)))

    def test_wrong_schedule_rejected(self):
        (self.root / "gui-order.txt").write_text("s100/rep01-pan\n")
        with self.assertRaises(SystemExit):
            summary.reference_gui(self.root)


if __name__ == "__main__":
    unittest.main()
