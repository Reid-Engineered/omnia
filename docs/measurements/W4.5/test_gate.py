#!/usr/bin/env python3
"""Unit tests for the W4.5 WB5 Orion gate script."""

from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gate


def make_conditions(scale=1.0, seconds=0):
    return {
        "mains_online": {"AC": "1"},
        "panel": {
            "name": "eDP-1",
            "enabled": True,
            "scale": scale,
            "size": {"width": 1920, "height": 1080},
            "refreshRate": 60.008,
        },
        "governor": {f"cpu{i}": "performance" for i in range(4)},
        "power_profile": None,
        "platform_profile": {},
        "processes": ["omnia-bench"],
        "busy_processes": [],
        "time_utc": f"2026-12-07T00:00:{seconds:02d}+00:00",
        "dpms": "DPMS mode for screen eDP-1: On",
    }


def make_hit_report(sheet, p99_ms):
    if sheet == "10k":
        parts, wires = 10000, 20000
        classes = {"pin": 9845, "wire_end": 7253, "junction": 0, "wire_body": 0, "grid": 2902}
        probe_classes = {"pin": 66352, "wire_end": 48978, "junction": 0, "wire_body": 0, "grid": 19800}
        unreachable = ["junction", "wire_body"]
        probes = 135130
    else:
        parts, wires = 1000, 12000
        classes = {"pin": 5721, "wire_end": 11130, "junction": 424, "wire_body": 0, "grid": 2725}
        probe_classes = {"pin": 18213, "wire_end": 35264, "junction": 1417, "wire_body": 0, "grid": 8659}
        unreachable = ["wire_body"]
        probes = 63553
    return {
        "schema": 1,
        "kind": "hit",
        "config": {
            "sheet": sheet,
            "seed": 42,
            "samples": gate.SAMPLES,
            "snap": True,
            "radius_nm": gate.RADIUS_NM,
            "grid_nm": gate.GRID_NM,
        },
        "environment": {"os": "linux", "arch": "x86_64", "window": None},
        "classes": classes,
        "probes": probes,
        "probe_classes": probe_classes,
        "unreachable_classes": unreachable,
        "parts": parts,
        "wires": wires,
        "metrics": {
            "snap_ms": {
                "mean": p99_ms * 0.5,
                "p50": p99_ms * 0.5,
                "p95": p99_ms * 0.9,
                "p99": p99_ms,
                "max": p99_ms * 4.0,
            }
        },
        "reference_machine": False,
    }


def write_campaign(root, p99_10k=0.0012, p99_dense=0.0018):
    (root / "cpu").mkdir(parents=True)
    order = gate.schedule()
    (root / "order.json").write_text(json.dumps(order), encoding="utf-8")
    (root / "hardware.json").write_text(
        json.dumps(
            {
                "cpu": "Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz",
                "os": "Linux orion-laptop 7.2.7-arch1-1 x86_64 GNU/Linux",
                "session": "wayland",
                "panel": "eDP-1",
                "scale": 1.0,
                "rustc": "rustc 1.98.1",
            }
        ),
        encoding="utf-8",
    )
    fp = {"bench": {"sha256": "a" * 64, "commit": "a2c4269" + "0" * 33, "tracked_status": ""}}
    (root / "binary-before.json").write_text(json.dumps(fp), encoding="utf-8")
    (root / "binary-after.json").write_text(json.dumps(fp), encoding="utf-8")

    with (root / "runs.jsonl").open("w", encoding="utf-8") as journal:
        for idx, identity in enumerate(order):
            tag, rep, case = identity
            before_cond = make_conditions(1.0, seconds=idx * 2)
            after_cond = make_conditions(1.0, seconds=idx * 2 + 1)
            gate.reference.write_record(journal, identity, "before", before_cond, None)
            gate.reference.write_record(journal, identity, "after", after_cond, 0)
            val = p99_10k if case == "hit-10k-snap" else p99_dense
            if callable(val):
                val = val(rep)
            (root / tag / f"{case}-{rep}.json").write_text(
                json.dumps(make_hit_report(gate.SHEETS[case], val)),
                encoding="utf-8",
            )


class TestW45Gate(unittest.TestCase):
    def test_schedule_interleaves_and_rotates(self):
        order = gate.schedule()
        self.assertEqual(len(order), 20)
        self.assertEqual(order[0], ["cpu", 1, "hit-10k-snap"])
        self.assertEqual(order[1], ["cpu", 1, "hit-dense-snap"])
        self.assertEqual(order[2], ["cpu", 2, "hit-dense-snap"])
        self.assertEqual(order[3], ["cpu", 2, "hit-10k-snap"])

    def test_summarize_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            campaign = Path(tmp) / "orion"
            write_campaign(campaign, p99_10k=0.0015, p99_dense=0.0021)
            out = io.StringIO()
            with redirect_stdout(out):
                rc = gate.summarize(campaign)
            self.assertEqual(rc, 0)
            self.assertEqual((campaign / "status.txt").read_text(encoding="utf-8"), "pass\n")
            self.assertIn("WB5", out.getvalue())
            self.assertIn("PASS", out.getvalue())

    def test_summarize_fails_at_or_above_limit(self):
        with tempfile.TemporaryDirectory() as tmp:
            campaign = Path(tmp) / "orion"
            write_campaign(campaign, p99_10k=0.2)
            out = io.StringIO()
            with redirect_stdout(out):
                rc = gate.summarize(campaign)
            self.assertEqual(rc, 1)
            self.assertEqual((campaign / "status.txt").read_text(encoding="utf-8"), "fail\n")
            self.assertIn("MISS", out.getvalue())

    def test_rejects_non_orion_or_binary_mismatch(self):
        with tempfile.TemporaryDirectory() as tmp:
            campaign = Path(tmp) / "bad-bin"
            write_campaign(campaign)
            after = json.loads((campaign / "binary-after.json").read_text(encoding="utf-8"))
            after["bench"]["sha256"] = "b" * 64
            (campaign / "binary-after.json").write_text(json.dumps(after), encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(campaign)

    def test_rejects_dirty_checkout(self):
        with tempfile.TemporaryDirectory() as tmp:
            campaign = Path(tmp) / "dirty"
            write_campaign(campaign)
            for name in ("binary-before.json", "binary-after.json"):
                fp = json.loads((campaign / name).read_text(encoding="utf-8"))
                fp["bench"]["tracked_status"] = " M wiring-roadmap.md"
                (campaign / name).write_text(json.dumps(fp), encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(campaign)

    def test_rejects_missing_reachable_class(self):
        with tempfile.TemporaryDirectory() as tmp:
            campaign = Path(tmp) / "zero-class"
            write_campaign(campaign)
            p = campaign / "cpu" / "hit-dense-snap-1.json"
            rep = json.loads(p.read_text(encoding="utf-8"))
            rep["classes"]["junction"] = 0
            rep["classes"]["grid"] += 424
            p.write_text(json.dumps(rep), encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(campaign)

    def test_rejects_nonzero_returncode_in_journal(self):
        with tempfile.TemporaryDirectory() as tmp:
            campaign = Path(tmp) / "bad-rc"
            write_campaign(campaign)
            lines = (campaign / "runs.jsonl").read_text(encoding="utf-8").splitlines()
            rec = json.loads(lines[1])
            rec["exit"] = 1
            lines[1] = json.dumps(rec)
            (campaign / "runs.jsonl").write_text("\n".join(lines) + "\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(campaign)

    def test_rejects_forged_unreachable_classes_and_probe_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            campaign = Path(tmp) / "forged-unreachable"
            write_campaign(campaign)
            p = campaign / "cpu" / "hit-dense-snap-1.json"
            rep = json.loads(p.read_text(encoding="utf-8"))
            rep["unreachable_classes"] = ["pin", "wire_end", "junction", "wire_body"]
            rep["probes"] = 1
            rep["classes"] = {"pin": 0, "wire_end": 0, "junction": 0, "wire_body": 0, "grid": 20000}
            rep["probe_classes"] = {"pin": 0, "wire_end": 0, "junction": 0, "wire_body": 0, "grid": 1}
            p.write_text(json.dumps(rep), encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(campaign)

    def test_rejects_missing_provenance_hash_or_commit(self):
        with tempfile.TemporaryDirectory() as tmp:
            campaign = Path(tmp) / "missing-hash"
            write_campaign(campaign)
            for name in ("binary-before.json", "binary-after.json"):
                fp = json.loads((campaign / name).read_text(encoding="utf-8"))
                del fp["bench"]["sha256"]
                (campaign / name).write_text(json.dumps(fp), encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(campaign)

    def test_rejects_missing_profile_fields_and_forbidden_processes(self):
        with tempfile.TemporaryDirectory() as tmp:
            c1 = Path(tmp) / "missing-profile"
            write_campaign(c1)
            lines = (c1 / "runs.jsonl").read_text(encoding="utf-8").splitlines()
            rec = json.loads(lines[0])
            del rec["conditions"]["power_profile"]
            lines[0] = json.dumps(rec)
            (c1 / "runs.jsonl").write_text("\n".join(lines) + "\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(c1)

            c2 = Path(tmp) / "busy-cargo"
            write_campaign(c2)
            lines = (c2 / "runs.jsonl").read_text(encoding="utf-8").splitlines()
            rec = json.loads(lines[0])
            rec["conditions"]["processes"] = ["omnia-bench", "/home/user/.cargo/bin/cargo"]
            lines[0] = json.dumps(rec)
            (c2 / "runs.jsonl").write_text("\n".join(lines) + "\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(c2)

            c3 = Path(tmp) / "non-string-procs"
            write_campaign(c3)
            lines = (c3 / "runs.jsonl").read_text(encoding="utf-8").splitlines()
            rec = json.loads(lines[0])
            rec["conditions"]["processes"] = [42]
            lines[0] = json.dumps(rec)
            (c3 / "runs.jsonl").write_text("\n".join(lines) + "\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(c3)

            c4 = Path(tmp) / "busy-node-agent"
            write_campaign(c4)
            lines = (c4 / "runs.jsonl").read_text(encoding="utf-8").splitlines()
            rec = json.loads(lines[0])
            rec["conditions"]["busy_processes"] = ["1234 node /opt/app/t3code.asar"]
            lines[0] = json.dumps(rec)
            (c4 / "runs.jsonl").write_text("\n".join(lines) + "\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(c4)

    def test_rejects_malformed_journal_types_and_swapped_timestamps(self):
        mutations = [
            ("missing-before-exit", lambda recs: recs[0].pop("exit")),
            ("bool-after-exit", lambda recs: recs[1].__setitem__("exit", False)),
            ("float-after-exit", lambda recs: recs[1].__setitem__("exit", 0.0)),
            ("bool-rep-in-case", lambda recs: recs[0]["case"].__setitem__(1, True)),
            (
                "reversed-within-run",
                lambda recs: (
                    recs[0]["conditions"].__setitem__("time_utc", "2026-12-07T00:00:05+00:00"),
                    recs[1]["conditions"].__setitem__("time_utc", "2026-12-07T00:00:01+00:00"),
                ),
            ),
            (
                "swapped-across-runs",
                lambda recs: (
                    recs[0].__setitem__("conditions", recs[2]["conditions"]),
                    recs[2].__setitem__("conditions", make_conditions(1.0, seconds=0)),
                ),
            ),
        ]
        for label, mutate in mutations:
            with self.subTest(label=label), tempfile.TemporaryDirectory() as tmp:
                campaign = Path(tmp) / label
                write_campaign(campaign)
                recs = [
                    json.loads(line)
                    for line in (campaign / "runs.jsonl").read_text(encoding="utf-8").splitlines()
                ]
                mutate(recs)
                (campaign / "runs.jsonl").write_text(
                    "\n".join(json.dumps(r) for r in recs) + "\n",
                    encoding="utf-8",
                )
                with self.assertRaises(ValueError):
                    gate.summarize(campaign)


if __name__ == "__main__":
    unittest.main()
