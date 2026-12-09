#!/usr/bin/env python3
"""Unit tests for S4.4 Milestone S4 Orion gate verification (std lib only)."""

from contextlib import redirect_stdout
import gzip
import io
import json
from pathlib import Path
import re
import subprocess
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


def make_sim_live_report(
    case,
    scale,
    viewport,
    p99=2.0,
    max_ms=5.0,
    sheet_paints=0,
    ours_max=0.0,
    memory=150.0,
    orphan=False,
    late_idx=None,
    compositor=True,
    scope_ticks=600,
    scope_paints=600,
    measured_consumed=(600, 600),
    measured_forwarded=5000,
    include_solver_error=True,
    ours_scope="overlay+scope",
):
    max_ms = max(max_ms, p99)
    engine = "ngspice" if case == "sim-live-ngspice" else "risc"
    trace = make_trace(late_index=late_idx, compositor=compositor)
    missed = 1 if late_idx is not None else 0
    over_2_5 = 1 if late_idx is not None else 0
    sim_live = {
        "engine": engine,
        "expected_scope_updates": 600,
        "scope_ticks": scope_ticks,
        "scope_paints": scope_paints,
        "scope_renders": scope_ticks,
        "results_renders": 1,
        "instrument_layer_renders": scope_ticks,
        "samples_consumed": [1200, 1200],
        "measured_samples_consumed": list(measured_consumed),
        "samples_dropped": [0, 0],
        "solver_runs_started": 1,
        "solver_runs_completed": 1,
        "solver_samples_forwarded": 5000,
        "measured_solver_samples_forwarded": measured_forwarded,
        "worker_orphan_alive": orphan,
        "results_panel_open": True,
        "results_traces": 2,
    }
    if include_solver_error:
        sim_live["solver_error"] = None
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
            "ours_scope": ours_scope,
        },
        "environment": orion_env(scale, viewport),
        "frames": {"startup_draws": 3, "drawn": 600, "on_time": 600 - missed, "late": missed, "unmeasured": 0},
        "sim_live": sim_live,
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
            "missed_refreshes": int(over_2_5),
            "present_intervals_over_2_5_refreshes": int(over_2_5),
            "allocs_per_frame": {"ours": {"max": ours_max}},
            "memory_mb": memory,
        },
        "diagnostic_trace": trace,
    }


def make_idle_report(
    case,
    scale,
    viewport,
    frames=0,
    renders=0,
    cpu_pct=0.0,
    memory=180.0,
    scope_ticks=0,
    scope_renders=0,
    orphan_alive=False,
    worker_pid=4242,
    fixed_sim_time_ms=40,
    modified_docs=None,
    autosave_armed=True,
):
    is_ub4 = case == "sim-idle-ub4"
    exp_docs = 2 if is_ub4 else 1
    exp_mod = modified_docs if modified_docs is not None else (1 if is_ub4 else 0)
    return {
        "schema": 1,
        "kind": "idle",
        "config": {
            "sheet": "empty" if is_ub4 else "10k",
            "shell": True,
            "docs": exp_docs,
            "modified": is_ub4,
            "sim_idle": True,
            "engine": "ngspice",
            "seconds": 10.0,
            "settle_ms": 1000,
            "window_logical": viewport,
        },
        "environment": orion_env(scale, viewport),
        "shell": {
            "docs": exp_docs,
            "modified_docs": exp_mod,
            "toasts": 0,
            "toast_timer_armed": False,
            "autosave_timer_armed": autosave_armed,
        },
        "metrics": {"frames": frames, "renders": renders, "cpu_percent": cpu_pct, "memory_mb": memory},
        "sim_idle": {
            "engine": "ngspice",
            "phase": "idle",
            "fixed_sim_time_ms": fixed_sim_time_ms,
            "scope_open": True,
            "results_open": True,
            "scope_ticks": scope_ticks,
            "scope_paints": 0,
            "scope_renders": scope_renders,
            "results_renders": 0,
            "instrument_layer_renders": 0,
            "worker_pid": worker_pid,
            "worker_orphan_alive": orphan_alive,
        },
    }


def write_passing_campaign(
    root: Path,
    phase_a_overrides=None,
    phase_a_json_override=None,
    phase_b_overrides=None,
    invariants_override=None,
    source_override=None,
):
    phase_a_overrides = phase_a_overrides or {}
    phase_a_json_override = phase_a_json_override or {}
    phase_b_overrides = phase_b_overrides or {}
    fp = {
        "bench_sha256": "a" * 64,
        "sim_bench_sha256": "b" * 64,
        "worker_sha256": "c" * 64,
        "ngspice_lib_sha256": "d" * 64,
        "commit": "0" * 40,
        "tracked_status": "",
    }
    prov = {
        "build_stamp": gate.expected_sd12_build_stamp("linux"),
        "recorded_sha256": fp["ngspice_lib_sha256"],
        "audit_present": True,
    }
    if source_override:
        source_override(prov)
    (root / "source.json").write_text(json.dumps({"ngspice_provenance": prov}), encoding="utf-8")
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
            if case in gate.CPU_JSON_CONFIGS:
                cfg = dict(gate.CPU_JSON_CONFIGS[phase_a_json_override.get(case, case)])
                orphans = phase_a_overrides.get(f"{case}:orphans", 0)
                jbytes = json.dumps({
                    "schema": 1,
                    "kind": "sim",
                    "config": cfg,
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
                rep_obj = make_idle_report(case, scale, viewport, **ovr)
            raw = json.dumps(rep_obj).encode("utf-8")
            (pb / tag / f"{case}-{rep}.json.gz").write_bytes(gzip.compress(raw, mtime=0))

    checks = {name: {"passed": True, "exit_code": 0} for name in gate.REQUIRED_INVARIANT_CHECKS}
    inv = {"binary_after": fp, "ngspice_provenance": dict(prov), "checks": checks}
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
        self.assertEqual(len(ob), 120)
        self.assertEqual(ob[0], ["s100", 1, "sim-live-ngspice"])
        self.assertEqual(ob[6], ["s100", 2, "sim-live-risc"])

        args, traced, needs_worker = gate.args_for_gui("sim-live-ngspice", "1920x1080")
        self.assertTrue(traced)
        self.assertTrue(needs_worker)
        self.assertEqual(args, ["ui", "--sheet", "1k", "--script", "sim-live", "--engine", "ngspice", "--warmup", "600", "--iterations", "600", "--size", "1920x1080"])

        iargs, itraced, iworker = gate.args_for_gui("sim-idle-ub4", "1536x864")
        self.assertFalse(itraced)
        self.assertTrue(iworker)
        self.assertIn("--modified", iargs)
        self.assertIn("--docs", iargs)

    def test_owner_run_embedded_python_compiles_and_executes(self):
        import builtins
        from unittest import mock

        script = (S44_DIR / "owner-run.sh").read_text(encoding="utf-8")
        # Extract every embedded python3 snippet and compile it strictly.
        snippets = re.findall(r"python3(?:\s+-I)?\s+-c\s+'\n(.*?)\n'", script, re.DOTALL)
        self.assertGreaterEqual(len(snippets), 4)
        for code in snippets:
            compile(code, "owner-run.sh-embedded", "exec")

        # Execute the busy_processes snippet with a synthetic /proc tree (covers f-strings on all OSes).
        busy_code = next(s for s in snippets if "t3code" in s)
        fake_files = {
            "/proc/999999/comm": io.StringIO("t3code\n"),
            "/proc/999999/cmdline": io.BytesIO(b"/opt/t3code/bin/t3code\x00--flag\x00"),
        }

        def fake_open(path, mode="r", *args, **kwargs):
            if path in fake_files:
                return fake_files[path]
            raise FileNotFoundError(path)

        buf = io.StringIO()
        with (
            mock.patch("os.listdir", return_value=["999999"]),
            mock.patch.object(builtins, "open", side_effect=fake_open),
            redirect_stdout(buf),
        ):
            exec(compile(busy_code, "busy_processes", "exec"), {})
        self.assertIn("pid 999999: t3code:", buf.getvalue())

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

    def test_phase_a_budget_orphan_and_engine_swap_reject(self):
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

        # Swapped engine JSON report under an ngspice case must be rejected (P2-1).
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root, phase_a_json_override={"sb3_wien_ngspice": "sb3_wien_risc"})
            with self.assertRaises(ValueError):
                gate.summarize(root)

    def test_phase_b_budget_and_malformed_stream_or_idle_reject(self):
        fail_cases = [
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
            ("sim-idle-10k", {"orphan_alive": True}),
            ("sim-idle-ub4", {"frames": 1}),
            ("sim-idle-ub4", {"renders": 1}),
        ]
        for case, ovr in fail_cases:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                overrides = {case: ovr} if "p99" in ovr else {("s100", 1, case): ovr}
                write_passing_campaign(root, phase_b_overrides=overrides)
                with redirect_stdout(io.StringIO()):
                    self.assertFalse(gate.summarize(root), f"{case} {ovr}")

        malformed_cases = [
            ("sim-live-ngspice", {"orphan": True}),
            ("sim-live-ngspice", {"scope_ticks": 300}),
            ("sim-live-ngspice", {"scope_paints": 300}),
            ("sim-live-ngspice", {"measured_consumed": (0, 100)}),
            ("sim-live-ngspice", {"measured_forwarded": 0}),
            ("sim-live-ngspice", {"include_solver_error": False}),
            ("sim-live-ngspice", {"ours_scope": "overlay+scope+driver"}),
            ("sim-idle-ub4", {"modified_docs": 0}),
            ("sim-idle-ub4", {"fixed_sim_time_ms": None}),
            ("sim-idle-ub4", {"worker_pid": None}),
        ]
        for case, ovr in malformed_cases:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_passing_campaign(root, phase_b_overrides={("s100", 1, case): ovr})
                with self.assertRaises(ValueError, msg=f"{case} {ovr}"):
                    gate.summarize(root)

    def test_boolean_schema_config_and_phase_c_lib_flag(self):
        # Phase A JSON validator must reject booleans in schema or integer config fields (`True == 1`).
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root)
            pa_tar = root / "phase-a" / "raw.tar.gz"
            with tarfile.open(pa_tar, "r:gz") as src:
                entries = [(m.name, src.extractfile(m).read()) for m in src.getmembers() if m.isfile()]
            with tarfile.open(pa_tar, "w:gz") as dst:
                for name, data in entries:
                    if name == "raw/01-sb3_wien_ngspice.json":
                        obj = json.loads(data.decode("utf-8"))
                        obj["schema"] = True
                        data = json.dumps(obj).encode("utf-8")
                    ti = tarfile.TarInfo(name)
                    ti.size = len(data)
                    dst.addfile(ti, io.BytesIO(data))
            with self.assertRaises(ValueError):
                gate.summarize(root)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root)
            pa_tar = root / "phase-a" / "raw.tar.gz"
            with tarfile.open(pa_tar, "r:gz") as src:
                entries = [(m.name, src.extractfile(m).read()) for m in src.getmembers() if m.isfile()]
            with tarfile.open(pa_tar, "w:gz") as dst:
                for name, data in entries:
                    if name == "raw/01-sb3_wien_ngspice.json":
                        obj = json.loads(data.decode("utf-8"))
                        obj["config"]["warmup"] = True
                        data = json.dumps(obj).encode("utf-8")
                    ti = tarfile.TarInfo(name)
                    ti.size = len(data)
                    dst.addfile(ti, io.BytesIO(data))
            with self.assertRaises(ValueError):
                gate.summarize(root)

        # Phase B validators must reject booleans masquerading as integer `schema: 1`,
        # non-numeric/bool environment fields, and boolean trace/metric integers (`False == 0`).
        for case in ("sim-live-ngspice", "10k-pan-b4", "sim-idle-10k"):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_passing_campaign(root)
                path = root / "phase-b" / "s100" / f"{case}-1.json.gz"
                obj = json.loads(gzip.decompress(path.read_bytes()).decode("utf-8"))
                obj["schema"] = True
                path.write_bytes(gzip.compress(json.dumps(obj).encode("utf-8"), mtime=0))
                with self.assertRaises(ValueError, msg=case):
                    gate.summarize(root)

        # Phase A order.json / runs.jsonl must reject boolean `True` for repetition `1`.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root)
            order_path = root / "phase-a" / "order.json"
            order = json.loads(order_path.read_text(encoding="utf-8"))
            order[0][0] = True
            order_path.write_text(json.dumps(order), encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(root)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root)
            runs_path = root / "phase-a" / "runs.jsonl"
            lines = runs_path.read_text(encoding="utf-8").splitlines()
            first = json.loads(lines[0])
            first["case"][0] = True
            lines[0] = json.dumps(first)
            runs_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(root)

        # Phase A conditions must reject `panel.scale: True` (scale=None on Phase A).
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root)
            runs_path = root / "phase-a" / "runs.jsonl"
            lines = runs_path.read_text(encoding="utf-8").splitlines()
            first = json.loads(lines[0])
            first["conditions"]["panel"]["scale"] = True
            lines[0] = json.dumps(first)
            runs_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(root)

        # Phase B conditions must reject non-dict `governor` (e.g., list) before `check_conditions`.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root)
            runs_path = root / "phase-b" / "runs.jsonl"
            lines = runs_path.read_text(encoding="utf-8").splitlines()
            first = json.loads(lines[0])
            first["conditions"]["governor"] = ["performance"] * 4
            lines[0] = json.dumps(first)
            runs_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                gate.summarize(root)

        # Phase B environment/metrics/trace checks must reject `True`/`False`.
        def corrupt_s100(case_name, mutator, msg):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_passing_campaign(root)
                path = root / "phase-b" / "s100" / f"{case_name}-1.json.gz"
                obj = json.loads(gzip.decompress(path.read_bytes()).decode("utf-8"))
                mutator(obj)
                path.write_bytes(gzip.compress(json.dumps(obj).encode("utf-8"), mtime=0))
                with self.assertRaises(ValueError, msg=msg):
                    gate.summarize(root)

        corrupt_s100(
            "sim-live-ngspice",
            lambda o: o["environment"].__setitem__("scale_factor", True),
            "scale_factor=True",
        )
        corrupt_s100(
            "sim-live-ngspice",
            lambda o: o["metrics"].__setitem__("missed_refreshes", False),
            "missed_refreshes=False",
        )
        corrupt_s100(
            "10k-pan-b4",
            lambda o: o["metrics"].__setitem__("present_intervals_over_2_5_refreshes", False),
            "over_2_5=False",
        )
        corrupt_s100(
            "sim-live-ngspice",
            lambda o: o["diagnostic_trace"].__setitem__("journal_lost", False),
            "journal_lost=False",
        )

        # Phase C provenance must reject `audit_present: 1` (int != bool True).
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(
                root,
                source_override=lambda p: p.__setitem__("audit_present", 1),
                invariants_override=lambda inv: inv["ngspice_provenance"].__setitem__("audit_present", 1),
            )
            with self.assertRaises(ValueError):
                gate.summarize(root)

        # Float-serialized viewport/seconds fields from Rust (`f32`/`f64`) must still pass cleanly.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(root)
            for tag in gate.SCALES:
                for path in (root / "phase-b" / tag).glob("*.json.gz"):
                    obj = json.loads(gzip.decompress(path.read_bytes()).decode("utf-8"))
                    obj["config"]["window_logical"] = [float(x) for x in obj["config"]["window_logical"]]
                    if "seconds" in obj["config"]:
                        obj["config"]["seconds"] = float(obj["config"]["seconds"])
                    obj["environment"]["viewport_logical"] = [float(x) for x in obj["environment"]["viewport_logical"]]
                    obj["environment"]["viewport_device"] = [float(x) for x in obj["environment"]["viewport_device"]]
                    path.write_bytes(gzip.compress(json.dumps(obj).encode("utf-8"), mtime=0))
            with redirect_stdout(io.StringIO()):
                self.assertTrue(gate.summarize(root))

        # Phase C headless cargo test invocations must pass `--lib` so integration bins do not overwrite release bench,
        # and `app_sim_gate_s3` must omit `--release` so GPUI `debug_selector()` stays compiled in.
        gate_src = (S44_DIR / "gate.py").read_text(encoding="utf-8")
        headless_lines = [line for line in gate_src.splitlines() if "--features headless" in line]
        self.assertGreaterEqual(len(headless_lines), 2)
        for line in headless_lines:
            self.assertIn("--lib", line)
        sim_gate_match = re.search(r'"app_sim_gate_s3",\s*(?:#[^\n]*\n\s*)?\[([^\]]+)\]', gate_src)
        self.assertIsNotNone(sim_gate_match)
        self.assertNotIn("--release", sim_gate_match.group(1))

    def test_phase_c_provenance_cargo_deny_and_integrity_reject(self):
        for check_name in ("sim_tests_sb7_sinv8", "cargo_deny", "sd12_ngspice_audit"):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_passing_campaign(
                    root,
                    invariants_override=lambda inv, n=check_name: inv["checks"][n].update({"passed": False, "exit_code": 1}),
                )
                with redirect_stdout(io.StringIO()):
                    self.assertFalse(gate.summarize(root), check_name)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_passing_campaign(
                root,
                invariants_override=lambda inv: inv["ngspice_provenance"].update({"build_stamp": "0" * 64}),
            )
            with self.assertRaises(ValueError):
                gate.summarize(root)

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
