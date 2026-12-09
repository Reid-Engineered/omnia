#!/usr/bin/env python3
"""Unit tests for S4.4 Milestone S4 Orion gate verification (std lib only)."""

from contextlib import redirect_stdout
import gzip
import io
import json
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest

S44_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(S44_DIR))
import gate  # noqa: E402


def orion_conditions(scale=1.0):
    return {
        "time_utc": "2026-12-08T12:00:00+00:00",
        "panel": {
            "scale": scale,
            "size": {"width": 1920, "height": 1080},
            "refreshRate": 60.0,
        },
        "mains_online": {"AC": "1"},
        "governor": {"cpu0": "performance", "cpu1": "performance", "cpu2": "performance", "cpu3": "performance"},
        "power_profile": "balanced",
        "platform_profile": {"acpi": "balanced"},
        "processes": [{"pid": 1, "comm": "systemd"}],
        "dpms": "DPMS mode for screen eDP-1: on",
    }


def make_trace(frames=600, warmup=600, startup_draws=3, late_index=None, compositor=True):
    refresh_ns = 16_666_667
    events = []
    t = 1_000_000_000
    prev_end = t - refresh_ns
    t += refresh_ns
    for idx in range(startup_draws + warmup + frames):
        measured_idx = idx - startup_draws - warmup
        if measured_idx == late_index:
            if compositor:
                # Compositor idle wait (> 2.5R so valid for both 1.5R and 2.5R tests):
                # gap > refresh_ns, work < refresh_ns, main thread idle > refresh_ns.
                sig = prev_end + 2 * refresh_ns + 10_000_000
                ds = sig + 100_000
                de = ds + 1_000_000
                ps = de + 500_000
                pe = ps + 500_000
                interval = pe - prev_end
            else:
                # App fault: signal within 1 refresh (b fails) and draw/work > 2.5R
                sig = prev_end + 100_000
                ds = sig + 50_000
                de = ds + 43_000_000
                ps = de + 500_000
                pe = ps + 500_000
                interval = pe - prev_end
            events.append({"window": 1, "event": "draw", "signal_ns": sig, "signal_source": "native", "dirty_ns": sig, "start_ns": ds, "end_ns": de})
            events.append({"window": 1, "event": "present", "start_ns": ps, "end_ns": pe, "animation_interval_ns": interval})
            prev_end = pe
        else:
            sig = prev_end + 50_000
            ds = sig + 50_000
            de = ds + 1_000_000
            ps = de + 500_000
            pe = prev_end + refresh_ns
            if pe <= ps:
                pe = ps + 100_000
            interval = pe - prev_end
            events.append({"window": 1, "event": "draw", "signal_ns": sig, "signal_source": "native", "dirty_ns": sig, "start_ns": ds, "end_ns": de})
            events.append({"window": 1, "event": "present", "start_ns": ps, "end_ns": pe, "animation_interval_ns": interval})
            prev_end = pe
    return {
        "units": "nanoseconds since trace creation",
        "events": events,
        "foreground": [],
        "journal_lost": 0,
    }


def orion_env(scale, viewport):
    return {
        "os": "linux",
        "fullscreen": True,
        "scale_factor": scale,
        "viewport_logical": viewport,
        "viewport_device": [1920, 1080],
        "refresh_hz": 60.0,
        "gpu": {
            "device_name": "Intel(R) HD Graphics 620 (KBL GT2)",
            "driver_name": "Intel open-source Mesa driver",
            "is_software_emulated": False,
        },
    }


def make_sim_live_report(case, scale, viewport, p99=2.0, max_ms=5.0, sheet_paints=0, ours_max=0.0, memory=150.0, orphan=False, late_idx=None, compositor=True):
    max_ms = max(max_ms, p99)
    engine = "ngspice" if case == "sim-live-ngspice" else "risc"
    trace = make_trace(late_index=late_idx, compositor=compositor)
    missed = 1 if late_idx is not None else 0
    over_2_5 = 1 if late_idx is not None else 0
    return {
        "schema": 1,
        "kind": "ui",
        "config": {
            "sheet": "1k",
            "script": "sim-live",
            "engine": engine,
            "docs": 1,
            "iterations": 600,
            "warmup": 600,
            "frames": 600,
            "window_logical": viewport,
            "scene_counts": False,
            "diagnostic_trace": True,
            "ours_scope": "overlay+driver",
        },
        "environment": orion_env(scale, viewport),
        "frames": {"startup_draws": 3, "drawn": 600, "on_time": 600 - missed, "late": missed, "unmeasured": 0},
        "sim_live": {
            "engine": engine,
            "scope_ticks": 600,
            "scope_paints": 600,
            "scope_renders": 600,
            "results_renders": 1,
            "instrument_layer_renders": 600,
            "samples_consumed": [1200, 1200],
            "samples_dropped": [0, 0],
            "solver_runs_started": 1,
            "solver_runs_completed": 1,
            "solver_samples_forwarded": 5000,
            "solver_error": None,
            "worker_orphan_alive": orphan,
            "results_panel_open": True,
            "results_traces": 2,
        },
        "warnings": [],
        "metrics": {
            "frame_ms": {"p99": p99, "max": max_ms},
            "max_frame_ms": max_ms,
            "missed_refreshes": missed,
            "present_intervals_over_2_5_refreshes": over_2_5,
            "sheet_paints": sheet_paints,
            "allocs_per_frame": {"ours": {"max": ours_max}},
            "memory_mb": memory,
        },
        "diagnostic_trace": trace,
    }


def make_b4_report(case, scale, viewport, p99=12.0, max_ms=18.0, ours_max=0.0, memory=180.0, over_2_5=False, compositor=True):
    max_ms = max(max_ms, p99)
    script = "pan" if case == "10k-pan-b4" else "zoom"
    late_idx = 100 if over_2_5 else None
    trace = make_trace(startup_draws=0, late_index=late_idx, compositor=compositor)
    return {
        "schema": 1,
        "kind": "run",
        "config": {
            "sheet": "10k",
            "script": script,
            "frames": 600,
            "warmup": 600,
            "window_logical": viewport,
            "scene_counts": False,
            "diagnostic_trace": True,
        },
        "scene_details": {"seed": 42, "parts": 10_000, "wires": 20_000},
        "environment": orion_env(scale, viewport),
        "frames": {"startup_draws": 0, "drawn": 600, "on_time": 600 - int(over_2_5), "late": int(over_2_5), "unmeasured": 0},
        "warnings": [],
        "metrics": {
            "frame_ms": {"p99": p99, "max": max_ms},
            "max_frame_ms": max_ms,
            "missed_refreshes": int(over_2_5),
            "present_intervals_over_2_5_refreshes": int(over_2_5),
            "allocs_per_frame": {"ours": {"max": ours_max}},
            "memory_mb": memory,
        },
        "diagnostic_trace": trace,
    }


def make_idle_report(scale, viewport, frames=0, renders=0, cpu_pct=0.0, memory=180.0, scope_ticks=0, scope_renders=0, workers=0):
    return {
        "schema": 1,
        "kind": "idle",
        "config": {
            "sheet": "10k",
            "shell": True,
            "docs": 1,
            "modified": False,
            "sim_idle": True,
            "seconds": 10.0,
            "settle_ms": 1000,
            "window_logical": viewport,
        },
        "environment": orion_env(scale, viewport),
        "metrics": {"frames": frames, "renders": renders, "cpu_percent": cpu_pct, "memory_mb": memory},
        "sim_idle": {
            "phase": "idle",
            "scope_open": True,
            "results_open": True,
            "scope_ticks": scope_ticks,
            "scope_paints": 0,
            "scope_renders": scope_renders,
            "results_renders": 0,
            "instrument_layer_renders": 0,
            "worker_processes_alive": workers,
        },
    }


def write_passing_campaign(root: Path, phase_a_overrides=None, phase_b_overrides=None, invariants_override=None):
    phase_a_overrides = phase_a_overrides or {}
    phase_b_overrides = phase_b_overrides or {}
    fp = {
        "bench_sha256": "a" * 64,
        "sim_bench_sha256": "b" * 64,
        "worker_sha256": "c" * 64,
        "ngspice_lib_sha256": "d" * 64,
        "commit": "0" * 40,
        "tracked_status": "",
    }
    (root / "binary-before.json").write_text(json.dumps(fp), encoding="utf-8")
    (root / "binary-after.json").write_text(json.dumps(fp), encoding="utf-8")
    (root / "hardware.json").write_text(
        json.dumps({
            "cpu": "Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz",
            "os": "Linux orion 6.12.0 x86_64",
            "session": "wayland",
            "panel": "eDP-1",
        }),
        encoding="utf-8",
    )

    pa = root / "phase-a"
    pa.mkdir()
    order_a = gate.schedule_phase_a()
    (pa / "order.json").write_text(json.dumps(order_a), encoding="utf-8")
    with (pa / "runs.jsonl").open("w", encoding="utf-8") as ja, tarfile.open(pa / "raw.tar.gz", "w:gz") as tar:
        for rep, case in order_a:
            ja.write(json.dumps({"case": [rep, case], "phase": "before", "conditions": orion_conditions(), "exit": None}) + "\n")
            ja.write(json.dumps({"case": [rep, case], "phase": "after", "conditions": orion_conditions(), "exit": 0}) + "\n")
            _, rows, limit = gate.CPU_META[case]
            default_ns = int(((limit * 0.5) if limit else 1.0) * 1e6)
            ns_val = phase_a_overrides.get(case, default_ns)
            csv_bytes = ("sample,ns\n" + "".join(f"{i},{ns_val}\n" for i in range(rows))).encode("utf-8")
            ti = tarfile.TarInfo(f"raw/{rep:02d}-{case}.csv")
            ti.size = len(csv_bytes)
            tar.addfile(ti, io.BytesIO(csv_bytes))
            if case in gate.CPU_JSON_CASES:
                orphans = phase_a_overrides.get(f"{case}:orphans", 0)
                jbytes = json.dumps({
                    "kind": "sim",
                    "config": {"budget": "SB3" if case.startswith("sb3_") else "SB4"},
                    "orphans": orphans,
                }).encode("utf-8")
                ti2 = tarfile.TarInfo(f"raw/{rep:02d}-{case}.json")
                ti2.size = len(jbytes)
                tar.addfile(ti2, io.BytesIO(jbytes))

    pb = root / "phase-b"
    pb.mkdir()
    for tag in gate.SCALES:
        (pb / tag).mkdir()
    order_b = gate.schedule_phase_b()
    (pb / "order.json").write_text(json.dumps(order_b), encoding="utf-8")
    with (pb / "runs.jsonl").open("w", encoding="utf-8") as jb:
        for tag, rep, case in order_b:
            scale, viewport = gate.SCALES[tag]
            jb.write(json.dumps({"case": [tag, rep, case], "phase": "before", "conditions": orion_conditions(scale), "exit": None}) + "\n")
            jb.write(json.dumps({"case": [tag, rep, case], "phase": "after", "conditions": orion_conditions(scale), "exit": 0}) + "\n")
            ovr = phase_b_overrides.get((tag, rep, case), {}) or phase_b_overrides.get(case, {})
            if case in gate.SIM_LIVE_CASES:
                rep_obj = make_sim_live_report(case, scale, viewport, **ovr)
            elif case in gate.B4_CASES:
                rep_obj = make_b4_report(case, scale, viewport, **ovr)
            else:
                rep_obj = make_idle_report(scale, viewport, **ovr)
            raw = json.dumps(rep_obj).encode("utf-8")
            (pb / tag / f"{case}-{rep}.json.gz").write_bytes(gzip.compress(raw, mtime=0))

    checks = {name: {"passed": True, "exit_code": 0} for name in gate.REQUIRED_INVARIANT_CHECKS}
    inv = {"binary_after": fp, "checks": checks, "cargo_deny": "passed"}
    if invariants_override:
        invariants_override(inv)
    (root / "invariants.json").write_text(json.dumps(inv), encoding="utf-8")


class GateTest(unittest.TestCase):
    def test_schedules_and_args(self):
        oa = gate.schedule_phase_a()
        self.assertEqual(len(oa), 200)
        self.assertEqual(oa[0], [1, "sb1_erc_cold_1k"])
        self.assertEqual(oa[20], [2, "sb1_erc_inc_1k"])

        ob = gate.schedule_phase_b()
        self.assertEqual(len(ob), 100)
        self.assertEqual(ob[0], ["s100", 1, "sim-live-ngspice"])
        self.assertEqual(ob[5], ["s100", 2, "sim-live-risc"])

        args, traced, needs_worker = gate.args_for_gui("sim-live-ngspice", "1920x1080")
        self.assertTrue(traced)
        self.assertTrue(needs_worker)
        self.assertEqual(args, ["ui", "--sheet", "1k", "--script", "sim-live", "--engine", "ngspice", "--warmup", "600", "--iterations", "600", "--size", "1920x1080"])

        cargs, env = gate.args_for_cpu("sb1_erc_cold_1k", Path("/tmp/a.csv"), Path("/tmp/a.json"), Path("/tmp/w"), Path("/tmp/lib.so"))
        self.assertEqual(cargs, ["--bench", "--exact", "sb1_erc_cold_1k", "--noplot"])
        self.assertEqual(env["OMNIA_SIM_CASE"], "sb1_erc_cold_1k")

    def test_full_passing_replay_with_compositor_exclusions(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(
                root,
                phase_b_overrides={
                    ("s100", 1, "sim-live-ngspice"): {"late_idx": 5, "compositor": True},
                    ("s125", 1, "10k-pan-b4"): {"over_2_5": True, "compositor": True},
                },
            )
            buf = io.StringIO()
            with redirect_stdout(buf):
                self.assertTrue(gate.summarize(root))
            self.assertIn("S4.4 Milestone S4 Gate: PASS", buf.getvalue())

    def test_phase_a_budget_and_orphan_failures_reject(self):
        for case, bad_ns in (
            ("sb1_erc_cold_1k", 5_100_000),
            ("sb2_lower_inc_10k", 40_500_000),
            ("sb3_wien_ngspice", 151_000_000),
            ("sb3_wien_risc", 51_000_000),
            ("sb4_cancel_ngspice", 101_000_000),
            ("sb4_cancel_risc:orphans", 1),
        ):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_passing_campaign(root, phase_a_overrides={case: bad_ns})
                with redirect_stdout(io.StringIO()):
                    self.assertFalse(gate.summarize(root), case)

    def test_phase_b_budget_and_attribution_failures_reject(self):
        bad_cases = [
            ("sim-live-ngspice", {"p99": 16.8}),
            ("sim-live-risc", {"max_ms": 33.4}),
            ("sim-live-ngspice", {"sheet_paints": 1}),
            ("sim-live-risc", {"ours_max": 1.0}),
            ("sim-live-ngspice", {"memory": 300.0}),
            ("sim-live-ngspice", {"late_idx": 5, "compositor": False}),
            ("10k-pan-b4", {"p99": 33.4}),
            ("10k-zoom-b4", {"max_ms": 50.1}),
            ("10k-pan-b4", {"over_2_5": True, "compositor": False}),
            ("10k-zoom-b4", {"ours_max": 1.0}),
            ("10k-pan-b4", {"memory": 300.0}),
            ("sim-idle-10k", {"frames": 1}),
            ("sim-idle-10k", {"renders": 1}),
            ("sim-idle-10k", {"scope_ticks": 1}),
            ("sim-idle-10k", {"cpu_pct": 1.1}),
            ("sim-idle-10k", {"workers": 1}),
        ]
        for case, ovr in bad_cases:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_passing_campaign(root, phase_b_overrides={("s100", 1, case): ovr} if len(ovr) == 1 and "p99" not in ovr else {case: ovr})
                with redirect_stdout(io.StringIO()):
                    self.assertFalse(gate.summarize(root), f"{case} {ovr}")

        # Orphan alive in sim-live is malformed/failing
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root, phase_b_overrides={("s100", 1, "sim-live-ngspice"): {"orphan": True}})
            with self.assertRaises(ValueError):
                gate.summarize(root)

    def test_phase_c_and_integrity_failures_reject(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(
                root,
                invariants_override=lambda inv: inv["checks"]["sim_tests_sb7_sinv8"].update({"passed": False, "exit_code": 1}),
            )
            with redirect_stdout(io.StringIO()):
                self.assertFalse(gate.summarize(root))

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root)
            after = json.loads((root / "binary-after.json").read_text())
            after["bench_sha256"] = "f" * 64
            (root / "binary-after.json").write_text(json.dumps(after))
            with self.assertRaises(ValueError):
                gate.summarize(root)


if __name__ == "__main__":
    unittest.main()
