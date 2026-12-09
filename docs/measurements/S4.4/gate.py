#!/usr/bin/env python3
"""Run, verify invariants, or replay the S4.4 Milestone S4 Orion gate (canvas plan 2.1)."""

import argparse
from collections import defaultdict
from contextlib import redirect_stdout
import csv
from datetime import datetime, timezone
import gzip
import hashlib
import io
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import signal
from statistics import median
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "bench-baseline"))
from compare_orion import FRAMES, REPETITIONS, SCALES, check_conditions, read_report
from reference import PANEL, command, dump, set_scale, snapshot

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "T1.6"))
from attribute import attribute, describe

CPU = "i5-7300U"

# Phase A: frozen 20-case CPU/solver workload matching S2.3 / sim-plan SB1-SB4 + XD9.
# (name, budget_id, expected_samples, limit_ms_or_None)
CPU_CASES = (
    ("sb1_erc_cold_1k", "SB1", 50, 5.0),
    ("sb1_erc_inc_1k", "SB1", 50, 5.0),
    ("sb1_erc_cached_1k", "SB1", 100, 5.0),
    ("sb1_erc_cold_10k", "SB1", 20, 40.0),
    ("sb1_erc_inc_10k", "SB1", 20, 40.0),
    ("sb1_erc_cached_10k", "SB1", 100, 40.0),
    ("sb2_lower_cold_1k", "SB2", 50, 5.0),
    ("sb2_lower_inc_1k", "SB2", 50, 5.0),
    ("sb2_lower_cached_1k", "SB2", 100, 5.0),
    ("sb2_lower_cold_10k", "SB2", 20, 40.0),
    ("sb2_lower_inc_10k", "SB2", 20, 40.0),
    ("sb2_lower_cached_10k", "SB2", 100, 40.0),
    ("xd9_bindings_cold_1k", "XD9", 100, None),
    ("xd9_bindings_inc_1k", "XD9", 100, None),
    ("xd9_bindings_cold_10k", "XD9", 100, None),
    ("xd9_bindings_inc_10k", "XD9", 100, None),
    ("sb3_wien_ngspice", "SB3", 20, 150.0),
    ("sb3_wien_risc", "SB3", 20, 50.0),
    ("sb4_cancel_ngspice", "SB4", 10, 100.0),
    ("sb4_cancel_risc", "SB4", 10, 100.0),
)
CPU_META = {name: (budget, count, limit) for name, budget, count, limit in CPU_CASES}
CPU_CASE_NAMES = tuple(name for name, *_ in CPU_CASES)
CPU_JSON_CASES = {"sb3_wien_ngspice", "sb3_wien_risc", "sb4_cancel_ngspice", "sb4_cancel_risc"}

# Phase B: frozen 5-case Wayland GUI workload per scale (SB5, SB6, SB8, B3-B5, B9, B10, UB3, UB4).
GUI_CASES = (
    "sim-live-ngspice",
    "sim-live-risc",
    "10k-pan-b4",
    "10k-zoom-b4",
    "sim-idle-10k",
)
SIM_LIVE_CASES = {"sim-live-ngspice", "sim-live-risc"}
B4_CASES = {"10k-pan-b4", "10k-zoom-b4"}
REQUIRED_INVARIANT_CHECKS = (
    "sinv1_tree",
    "sim_crates_test",
    "sim_tests_sb7_sinv8",
    "app_sinv9",
    "app_sim_gate_s3",
    "cli_sim_mcp",
    "bench_sim_and_s44",
    "sd12_ngspice_audit",
)

B3_MAX_P99_MS = 16.7
SB5_B5_MAX_MS = 33.3
B4_MAX_P99_MS = 33.3
B4_B5_MAX_MS = 50.0
B9_MAX_MB = 300.0
IDLE_SECONDS = 10.0
IDLE_SETTLE_MS = 1_000
IDLE_MAX_CPU_PERCENT = 1.0
SCENE_1K_COUNTS = (1_000, 2_000)
SCENE_10K_COUNTS = (10_000, 20_000)
MIN_SCOPE_UPDATES_PER_RUN = FRAMES // 2


def schedule_phase_a():
    order = []
    n = len(CPU_CASE_NAMES)
    for repetition in range(1, REPETITIONS + 1):
        for offset in range(n):
            case = CPU_CASE_NAMES[(repetition - 1 + offset) % n]
            order.append([repetition, case])
    return order


def schedule_phase_b():
    order = []
    n = len(GUI_CASES)
    for tag in SCALES:
        for repetition in range(1, REPETITIONS + 1):
            offset = (repetition - 1) % n
            rotated = GUI_CASES[offset:] + GUI_CASES[:offset]
            for case in rotated:
                order.append([tag, repetition, case])
    return order


def args_for_cpu(case, csv_path, json_path, worker, ngspice_lib):
    if case == "sb3_wien_ngspice":
        return (
            [
                "sim",
                "--circuit",
                "wien",
                "--engine",
                "ngspice",
                "--iterations",
                "20",
                "--warmup",
                "2",
                "--worker",
                str(worker),
                "--lib",
                str(ngspice_lib),
                "--csv",
                str(csv_path),
                "--json",
                str(json_path),
            ],
            {},
        )
    if case == "sb3_wien_risc":
        return (
            [
                "sim",
                "--circuit",
                "wien",
                "--engine",
                "risc",
                "--iterations",
                "20",
                "--warmup",
                "2",
                "--csv",
                str(csv_path),
                "--json",
                str(json_path),
            ],
            {},
        )
    if case == "sb4_cancel_ngspice":
        return (
            [
                "sim",
                "--script",
                "cancel",
                "--engine",
                "ngspice",
                "--iterations",
                "10",
                "--warmup",
                "1",
                "--worker",
                str(worker),
                "--lib",
                str(ngspice_lib),
                "--csv",
                str(csv_path),
                "--json",
                str(json_path),
            ],
            {},
        )
    if case == "sb4_cancel_risc":
        return (
            [
                "sim",
                "--script",
                "cancel",
                "--engine",
                "risc",
                "--iterations",
                "10",
                "--warmup",
                "1",
                "--csv",
                str(csv_path),
                "--json",
                str(json_path),
            ],
            {},
        )
    if case in CPU_META:
        return (["--bench", "--exact", case, "--noplot"], {"OMNIA_SIM_CASE": case, "OMNIA_SIM_CSV": str(csv_path)})
    raise ValueError(f"unknown S4.4 Phase A case: {case!r}")


def args_for_gui(case, size):
    if case == "sim-live-ngspice":
        return (
            [
                "ui",
                "--sheet",
                "1k",
                "--script",
                "sim-live",
                "--engine",
                "ngspice",
                "--warmup",
                str(FRAMES),
                "--iterations",
                str(FRAMES),
                "--size",
                size,
            ],
            True,
            True,
        )
    if case == "sim-live-risc":
        return (
            [
                "ui",
                "--sheet",
                "1k",
                "--script",
                "sim-live",
                "--engine",
                "risc",
                "--warmup",
                str(FRAMES),
                "--iterations",
                str(FRAMES),
                "--size",
                size,
            ],
            True,
            False,
        )
    if case == "10k-pan-b4":
        return (
            [
                "run",
                "--sheet",
                "10k",
                "--script",
                "pan",
                "--warmup",
                str(FRAMES),
                "--frames",
                str(FRAMES),
                "--size",
                size,
            ],
            True,
            False,
        )
    if case == "10k-zoom-b4":
        return (
            [
                "run",
                "--sheet",
                "10k",
                "--script",
                "zoom",
                "--warmup",
                str(FRAMES),
                "--frames",
                str(FRAMES),
                "--size",
                size,
            ],
            True,
            False,
        )
    if case == "sim-idle-10k":
        return (
            [
                "idle",
                "--shell",
                "--sim-idle",
                "--sheet",
                "10k",
                "--seconds",
                "10",
                "--settle-ms",
                str(IDLE_SETTLE_MS),
                "--size",
                size,
            ],
            False,
            False,
        )
    raise ValueError(f"unknown S4.4 Phase B case: {case!r}")


def load(path):
    return json.loads(path.read_text(encoding="utf-8"))


def sha256_file(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def fingerprint(bench, sim_bench, worker, ngspice_lib):
    return {
        "bench_sha256": sha256_file(bench),
        "sim_bench_sha256": sha256_file(sim_bench),
        "worker_sha256": sha256_file(worker),
        "ngspice_lib_sha256": sha256_file(ngspice_lib),
        "commit": command("git", "-C", ROOT, "rev-parse", "HEAD"),
        "tracked_status": command(
            "git", "-C", ROOT, "status", "--porcelain", "--untracked-files=no"
        ),
    }


def active_panel():
    outputs = json.loads(command("kscreen-doctor", "--json"))["outputs"]
    native = next((output for output in outputs if output["name"] == PANEL), None)
    if native is None or not native["enabled"]:
        raise ValueError(f"expected the native {PANEL} panel to be enabled")
    return native


def capture(scale=None):
    panel = active_panel()
    if scale is not None and panel.get("scale") != scale:
        raise ValueError(f"panel scale drifted: expected {scale}, got {panel.get('scale')}")
    conditions = snapshot()
    conditions["time_utc"] = datetime.now(timezone.utc).isoformat()
    conditions["dpms"] = command("kscreen-doctor", "--dpms", "show")
    return conditions


def validate_conditions(conditions, scale):
    if scale is not None:
        check_conditions(conditions, scale)
    else:
        screen = conditions["panel"]
        if (
            screen["size"] != {"width": 1920, "height": 1080}
            or not 59.9 <= screen["refreshRate"] <= 60.1
        ):
            raise ValueError(f"expected 1920x1080 60 Hz panel: {screen}")
        if "1" not in conditions["mains_online"].values():
            raise ValueError("reference runs require AC power")
    governors = conditions["governor"]
    if len(governors) != 4 or not conditions["processes"] or not conditions["time_utc"]:
        raise ValueError("expected all four CPU governors and a timestamped process snapshot")
    if set(governors.values()) != {"performance"}:
        raise ValueError(f"expected performance CPU governor on all four CPUs: {governors}")
    if not any(
        line.strip().lower() == "dpms mode for screen edp-1: on"
        for line in conditions["dpms"].splitlines()
    ):
        raise ValueError(f"expected active eDP-1 panel: {conditions['dpms']}")


def write_record(journal, case, phase, conditions, exit_code):
    record = {"case": case, "phase": phase, "conditions": conditions, "exit": exit_code}
    journal.write(json.dumps(record) + "\n")
    journal.flush()


def verify_orion_preflight(artifacts):
    if platform.system() != "Linux" or os.environ.get("XDG_SESSION_TYPE") != "wayland":
        raise ValueError("run on Orion in its local Wayland session")
    cpu = next(
        line.split(":", 1)[1].strip()
        for line in Path("/proc/cpuinfo").read_text().splitlines()
        if line.startswith("model name")
    )
    if CPU not in cpu:
        raise ValueError(f"expected Orion {CPU}, got {cpu!r}")
    for name, path in artifacts.items():
        if not path.is_file():
            raise ValueError(f"missing required artifact {name}: {path}")
        if name != "ngspice_lib" and not os.access(path, os.X_OK):
            raise ValueError(f"expected executable {name}: {path}")
    source_status = command("git", "-C", ROOT, "status", "--porcelain")
    if source_status:
        raise ValueError(f"run from a clean source checkout:\n{source_status}")
    initial_governors = capture()["governor"]
    if len(initial_governors) != 4 or set(initial_governors.values()) != {"performance"}:
        raise ValueError(
            f"expected performance CPU governor on all four CPUs: {initial_governors}"
        )
    return cpu, source_status


def pack_tar_gz(src_dir, archive_path):
    with tarfile.open(archive_path, "w:gz", format=tarfile.USTAR_FORMAT) as tar:
        for path in sorted(src_dir.rglob("*")):
            arcname = str(Path("raw") / path.relative_to(src_dir))
            info = tar.gettarinfo(path, arcname=arcname)
            info.mtime = 0
            info.uid = 0
            info.gid = 0
            info.uname = ""
            info.gname = ""
            if info.isreg():
                with path.open("rb") as f:
                    tar.addfile(info, f)
            else:
                tar.addfile(info)


def collect(bench, sim_bench, worker, ngspice_lib, output):
    artifacts = {
        "bench": bench,
        "sim_bench": sim_bench,
        "worker": worker,
        "ngspice_lib": ngspice_lib,
    }
    cpu, source_status = verify_orion_preflight(artifacts)
    original_scale = active_panel()["scale"]

    output.mkdir(parents=True)
    (output / "status.txt").write_text("incomplete\n", encoding="utf-8")
    phase_a_dir = output / "phase-a"
    phase_b_dir = output / "phase-b"
    phase_a_dir.mkdir()
    phase_b_dir.mkdir()
    for tag in SCALES:
        (phase_b_dir / tag).mkdir()

    order_a = schedule_phase_a()
    order_b = schedule_phase_b()
    dump(
        output / "hardware.json",
        {"cpu": cpu, "os": command("uname", "-a"), "session": "wayland", "panel": PANEL},
    )
    dump(
        output / "source.json",
        {
            "bench": str(bench),
            "sim_bench": str(sim_bench),
            "worker": str(worker),
            "ngspice_lib": str(ngspice_lib),
            "source_status": source_status,
        },
    )
    dump(phase_a_dir / "order.json", order_a)
    dump(phase_b_dir / "order.json", order_b)
    dump(output / "binary-before.json", fingerprint(bench, sim_bench, worker, ngspice_lib))

    base_env = {**os.environ}
    base_env.pop("WAYLAND_DEBUG", None)
    base_env.pop("OMNIA_BENCH_TRACE", None)
    base_env.pop("OMNIA_BENCH_FULLSCREEN", None)

    try:
        # Phase A: CPU & simulation engine micro/run benchmarks.
        with tempfile.TemporaryDirectory(prefix="s44-phase-a-") as tmp_str:
            tmp_dir = Path(tmp_str)
            raw_dir = tmp_dir / "raw"
            criterion_dir = tmp_dir / "criterion"
            raw_dir.mkdir()
            criterion_dir.mkdir()
            with (phase_a_dir / "runs.jsonl").open("x", encoding="utf-8") as journal_a:
                for repetition, case in order_a:
                    tag = f"{repetition:02d}-{case}"
                    csv_path = raw_dir / f"{tag}.csv"
                    json_path = raw_dir / f"{tag}.json"
                    cli_args, extra_env = args_for_cpu(case, csv_path, json_path, worker, ngspice_lib)
                    if case in CPU_JSON_CASES:
                        cmd = [str(bench), *cli_args]
                        run_env = dict(base_env)
                    else:
                        cmd = [str(sim_bench), *cli_args]
                        run_env = {**base_env, **extra_env, "CRITERION_HOME": str(criterion_dir)}

                    print(f"phase-a {repetition}/{REPETITIONS} {case}", flush=True)
                    identity = [repetition, case]
                    before = capture()
                    write_record(journal_a, identity, "before", before, None)
                    validate_conditions(before, None)
                    result = subprocess.run(
                        cmd,
                        env=run_env,
                        cwd=ROOT,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.STDOUT,
                        timeout=600,
                    )
                    after = capture()
                    write_record(journal_a, identity, "after", after, result.returncode)
                    if result.returncode != 0:
                        (phase_a_dir / f"{tag}.failed.log").write_bytes(result.stdout)
                    result.check_returncode()
                    validate_conditions(after, None)
            pack_tar_gz(raw_dir, phase_a_dir / "raw.tar.gz")

        # Phase B: Wayland GUI live-sim and 10k B4/SB8 benchmarks.
        gui_base_env = {**base_env, "OMNIA_BENCH_FULLSCREEN": "1"}
        previous_tag = None
        with (phase_b_dir / "runs.jsonl").open("x", encoding="utf-8") as journal_b:
            for tag, repetition, case in order_b:
                scale, viewport = SCALES[tag]
                if tag != previous_tag:
                    set_scale(scale)
                    previous_tag = tag
                stem = phase_b_dir / tag / f"{case}-{repetition}"
                size = f"{viewport[0]}x{viewport[1]}"
                path = stem.with_suffix(".json")
                cli_args, traced_run, needs_worker = args_for_gui(case, size)
                run_env = dict(gui_base_env)
                if traced_run:
                    run_env["OMNIA_BENCH_TRACE"] = "1"
                if needs_worker:
                    run_env["OMNIA_NGSPICE_WORKER"] = str(worker)
                    run_env["OMNIA_NGSPICE_LIB"] = str(ngspice_lib)
                print(f"phase-b {tag} {repetition}/{REPETITIONS} {case}", flush=True)
                identity = [tag, repetition, case]
                before = capture(scale)
                write_record(journal_b, identity, "before", before, None)
                validate_conditions(before, scale)
                with stem.with_suffix(".log").open("xb") as log:
                    result = subprocess.run(
                        [str(bench), *cli_args, "--json", str(path)],
                        env=run_env,
                        cwd=ROOT,
                        stdout=log,
                        stderr=subprocess.STDOUT,
                        timeout=600,
                    )
                after = capture(scale)
                write_record(journal_b, identity, "after", after, result.returncode)
                result.check_returncode()
                validate_conditions(after, scale)
                payload = path.read_bytes()
                stem.with_suffix(".json.gz").write_bytes(gzip.compress(payload, mtime=0))
                path.unlink()
                log_path = stem.with_suffix(".log")
                if log_path.stat().st_size == 0:
                    log_path.unlink()
    finally:
        try:
            set_scale(original_scale)
        finally:
            dump(output / "binary-after.json", fingerprint(bench, sim_bench, worker, ngspice_lib))


def run_invariants(bench, sim_bench, worker, ngspice_lib, output):
    if not output.is_dir():
        raise ValueError(f"missing campaign output directory: {output}")
    binary_now = fingerprint(bench, sim_bench, worker, ngspice_lib)
    before = load(output / "binary-before.json")
    after = load(output / "binary-after.json")
    if binary_now != before or binary_now != after or before["tracked_status"]:
        raise ValueError("binaries or tracked checkout changed before Phase C invariants")

    cargo = shutil.which("cargo") or "cargo"
    base_env = {
        **os.environ,
        "OMNIA_NGSPICE_WORKER": str(worker),
        "OMNIA_NGSPICE_LIB": str(ngspice_lib),
        "OMNIA_NGSPICE_REQUIRED": "1",
        "OMNIA_HEADLESS_CI": "1",
    }

    checks_spec = [
        (
            "sinv1_tree",
            [cargo, "tree", "--locked", "-p", "omnia-sim", "-p", "omnia-sim-ngspice", "-p", "omnia-sim-risc"],
        ),
        (
            "sim_crates_test",
            [cargo, "test", "--release", "--locked", "-p", "omnia-sim", "-p", "omnia-sim-risc", "-p", "omnia-sim-ngspice"],
        ),
        (
            "sim_tests_sb7_sinv8",
            [cargo, "test", "--release", "--locked", "-p", "omnia-sim-tests"],
        ),
        (
            "app_sinv9",
            [cargo, "test", "--release", "--locked", "-p", "omnia-app", "--lib", "--", "sinv9"],
        ),
        (
            "app_sim_gate_s3",
            [cargo, "test", "--release", "--locked", "-p", "omnia-app", "--test", "sim_gate_s3"],
        ),
        (
            "cli_sim_mcp",
            [cargo, "test", "--release", "--locked", "-p", "omnia-cli", "--test", "sim_mcp"],
        ),
        (
            "bench_sim_and_s44",
            [
                "bash",
                "-c",
                '"$1" test --release --locked -p omnia-bench --features headless -- ui::tests::s4_4 && '
                '"$1" test --release --locked -p omnia-bench --features headless -- headless_sim_ && '
                '"$1" test --release --locked -p omnia-bench --lib -- sim::tests',
                "bench_sim_and_s44",
                cargo,
            ],
        ),
        (
            "sd12_ngspice_audit",
            ["bash", str(ROOT / "scripts/build-ngspice.sh"), "--audit", str(ngspice_lib), str(worker)],
        ),
    ]

    transcript = []
    results = {}
    for name, cmd in checks_spec:
        print(f"phase-c {name}", flush=True)
        proc = subprocess.run(
            cmd,
            cwd=ROOT,
            env=base_env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=2400,
        )
        transcript.append(f"=== {name} (exit {proc.returncode}) ===\n{proc.stdout}\n")
        passed = proc.returncode == 0
        extra = {}
        if name == "sinv1_tree":
            forbidden = [
                line.strip()
                for line in proc.stdout.splitlines()
                if re.search(r"\b(gpui|omnia-app)\b", line)
            ]
            if forbidden:
                passed = False
                extra["forbidden_deps"] = forbidden
        results[name] = {"passed": passed, "exit_code": proc.returncode, **extra}

    if shutil.which("cargo-deny"):
        deny = subprocess.run(
            [cargo, "deny", "check"],
            cwd=ROOT,
            env=base_env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=300,
        )
        transcript.append(f"=== cargo_deny (exit {deny.returncode}) ===\n{deny.stdout}\n")
        cargo_deny_status = "passed" if deny.returncode == 0 else "failed"
    else:
        cargo_deny_status = "not_installed"

    log_bytes = "".join(transcript).encode("utf-8", errors="replace")
    (output / "invariants-release.txt.gz").write_bytes(gzip.compress(log_bytes, mtime=0))
    dump(
        output / "invariants.json",
        {
            "binary_after": fingerprint(bench, sim_bench, worker, ngspice_lib),
            "checks": results,
            "cargo_deny": cargo_deny_status,
        },
    )


def metric(value):
    if type(value) not in (int, float) or not math.isfinite(value) or value < 0:
        raise ValueError(f"invalid metric: {value!r}")
    return value


def integer_count(value):
    if type(value) is not int or value < 0:
        raise ValueError(f"invalid count: {value!r}")
    return value


def nearest_rank(sorted_vals, pct):
    idx = (len(sorted_vals) * pct + 99) // 100 - 1
    return sorted_vals[idx]


def read_ns_csv(raw_bytes, expected_rows, label):
    text = raw_bytes.decode("utf-8-sig")
    rows = list(csv.DictReader(io.StringIO(text)))
    if rows == [] or "ns" not in (rows[0].keys()):
        raise ValueError(f"{label}: missing `ns` CSV column")
    if len(rows) != expected_rows:
        raise ValueError(f"{label}: expected {expected_rows} samples, got {len(rows)}")
    values = []
    for row in rows:
        ns = int(row["ns"])
        if ns < 0:
            raise ValueError(f"{label}: negative ns value {ns}")
        values.append(ns)
    values.sort()
    return nearest_rank(values, 99) / 1e6


def check_orion_env(environment, scale, viewport):
    gpu = environment.get("gpu") or {}
    gpu_names = f"{gpu.get('device_name', '')} {gpu.get('driver_name', '')}".lower()
    if (
        environment.get("os") != "linux"
        or environment.get("fullscreen") is not True
        or environment.get("scale_factor") != scale
        or environment.get("viewport_logical") != viewport
        or environment.get("viewport_device") != [1920, 1080]
        or not 59.9 <= (environment.get("refresh_hz") or 0) <= 60.1
        or gpu.get("is_software_emulated") is not False
        or not all(word in gpu_names for word in ("intel", "620", "mesa"))
    ):
        raise ValueError(
            f"expected Orion fullscreen viewport/refresh/Intel HD 620 Mesa: {environment}"
        )


def validate_sim_live_report(report, case, scale, viewport):
    expected_engine = "ngspice" if case == "sim-live-ngspice" else "risc"
    expected_config = {
        "sheet": "1k",
        "script": "sim-live",
        "engine": expected_engine,
        "docs": 1,
        "iterations": FRAMES,
        "warmup": FRAMES,
        "frames": FRAMES,
        "window_logical": viewport,
        "scene_counts": False,
        "diagnostic_trace": True,
        "ours_scope": "overlay+driver",
    }
    if report.get("kind") != "ui" or report.get("schema") != 1 or report.get("config") != expected_config:
        raise ValueError(f"unexpected sim-live config/schema: {report.get('config')}")
    check_orion_env(report["environment"], scale, viewport)

    frames = report["frames"]
    if (
        report["warnings"] != []
        or frames["drawn"] != FRAMES
        or frames["unmeasured"] != 0
        or frames["on_time"] + frames["late"] != FRAMES
    ):
        raise ValueError(f"incomplete frame sampling or warnings: {frames}, {report['warnings']}")

    sim_live = report.get("sim_live") or {}
    consumed = sim_live.get("samples_consumed") or []
    if (
        sim_live.get("engine") != expected_engine
        or sim_live.get("worker_orphan_alive") is not False
        or sim_live.get("solver_error") is not None
        or sim_live.get("results_panel_open") is not True
        or integer_count(sim_live.get("results_traces")) < 1
        or len(consumed) != 2
        or integer_count(consumed[0]) < 1
        or integer_count(consumed[1]) < 1
        or integer_count(sim_live.get("scope_ticks")) < MIN_SCOPE_UPDATES_PER_RUN
        or integer_count(sim_live.get("scope_paints")) < MIN_SCOPE_UPDATES_PER_RUN
        or integer_count(sim_live.get("solver_runs_started")) < 1
    ):
        raise ValueError(f"incomplete or failing sim-live state: {sim_live}")

    metrics = report["metrics"]
    p99 = metric(metrics["frame_ms"]["p99"])
    work_max = metric(metrics["frame_ms"]["max"])
    max_frame = metric(metrics["max_frame_ms"])
    if not 0 < p99 <= work_max:
        raise ValueError(f"invalid frame p99/max: {p99}, {work_max}")
    sheet_paints = integer_count(metrics["sheet_paints"])
    ours_max = metric(metrics["allocs_per_frame"]["ours"]["max"])
    memory = metric(metrics["memory_mb"])
    if memory == 0:
        raise ValueError("expected positive private memory")
    traced_b3 = attribute(report, 1.5)
    return (p99, max(work_max, max_frame), sheet_paints, ours_max, memory, traced_b3)


def validate_b4_report(report, case, scale, viewport):
    expected_script = "pan" if case == "10k-pan-b4" else "zoom"
    expected_config = {
        "sheet": "10k",
        "script": expected_script,
        "frames": FRAMES,
        "warmup": FRAMES,
        "window_logical": viewport,
        "scene_counts": False,
        "diagnostic_trace": True,
    }
    if (
        report.get("kind") != "run"
        or report.get("schema") != 1
        or report.get("config") != expected_config
        or report.get("scene_details")
        != {"seed": 42, "parts": SCENE_10K_COUNTS[0], "wires": SCENE_10K_COUNTS[1]}
    ):
        raise ValueError(f"unexpected B4 config or scene_details: {report.get('config')}")
    check_orion_env(report["environment"], scale, viewport)

    frames = report["frames"]
    if (
        report["warnings"] != []
        or frames["drawn"] != FRAMES
        or frames["unmeasured"] != 0
        or frames["on_time"] + frames["late"] != FRAMES
    ):
        raise ValueError(f"incomplete frame sampling or warnings: {frames}, {report['warnings']}")

    metrics = report["metrics"]
    p99 = metric(metrics["frame_ms"]["p99"])
    work_max = metric(metrics["frame_ms"]["max"])
    max_frame = metric(metrics["max_frame_ms"])
    if not 0 < p99 <= work_max:
        raise ValueError(f"invalid frame p99/max: {p99}, {work_max}")
    ours_max = metric(metrics["allocs_per_frame"]["ours"]["max"])
    memory = metric(metrics["memory_mb"])
    if memory == 0:
        raise ValueError("expected positive private memory")
    traced_b4 = attribute(report, 2.5)
    return (p99, max(work_max, max_frame), ours_max, memory, traced_b4)


def validate_sim_idle_report(report, scale, viewport):
    expected_config = {
        "sheet": "10k",
        "shell": True,
        "docs": 1,
        "modified": False,
        "sim_idle": True,
        "seconds": IDLE_SECONDS,
        "settle_ms": IDLE_SETTLE_MS,
        "window_logical": viewport,
    }
    if report.get("kind") != "idle" or report.get("schema") != 1 or report.get("config") != expected_config:
        raise ValueError(f"unexpected sim-idle config: {report.get('config')}")
    check_orion_env(report["environment"], scale, viewport)
    sim_idle = report.get("sim_idle") or {}
    if (
        sim_idle.get("phase") != "idle"
        or sim_idle.get("scope_open") is not True
        or sim_idle.get("results_open") is not True
    ):
        raise ValueError(f"sim-idle views missing or non-idle: {sim_idle}")
    metrics = report["metrics"]
    return {
        "frames": integer_count(metrics["frames"]),
        "renders": integer_count(metrics["renders"]),
        "cpu_percent": metric(metrics["cpu_percent"]),
        "memory_mb": metric(metrics["memory_mb"]),
        "scope_ticks": integer_count(sim_idle["scope_ticks"]),
        "scope_paints": integer_count(sim_idle["scope_paints"]),
        "scope_renders": integer_count(sim_idle["scope_renders"]),
        "results_renders": integer_count(sim_idle["results_renders"]),
        "instrument_layer_renders": integer_count(sim_idle["instrument_layer_renders"]),
        "worker_processes_alive": integer_count(sim_idle["worker_processes_alive"]),
    }


def med_range(values):
    return f"{median(values):.3f} [{min(values):.3f}, {max(values):.3f}]"


def replay_phase_a(phase_a_dir):
    expected_order = schedule_phase_a()
    if load(phase_a_dir / "order.json") != expected_order:
        raise ValueError("phase-a/order.json does not match frozen 200-run schedule")
    records = [
        json.loads(line)
        for line in (phase_a_dir / "runs.jsonl").read_text(encoding="utf-8").splitlines()
    ]
    expected_records = [(case, phase) for case in expected_order for phase in ("before", "after")]
    if [(r["case"], r["phase"]) for r in records] != expected_records:
        raise ValueError("phase-a/runs.jsonl incomplete or out of order")

    case_p99s = defaultdict(list)
    orphan_counts = []
    with tarfile.open(phase_a_dir / "raw.tar.gz", "r:gz") as tar:
        members = {m.name: m for m in tar.getmembers() if m.isfile()}
        for (pre, post), (rep, case) in zip(zip(records[::2], records[1::2], strict=True), expected_order, strict=True):
            if pre["exit"] is not None or post["exit"] != 0:
                raise ValueError(f"phase-a {rep:02d}-{case}: bad exit records {pre['exit']}, {post['exit']}")
            validate_conditions(pre["conditions"], None)
            validate_conditions(post["conditions"], None)
            budget, expected_rows, _ = CPU_META[case]
            csv_name = f"raw/{rep:02d}-{case}.csv"
            if csv_name not in members:
                raise ValueError(f"missing {csv_name} in phase-a/raw.tar.gz")
            csv_bytes = tar.extractfile(members[csv_name]).read()
            p99_ms = read_ns_csv(csv_bytes, expected_rows, csv_name)
            case_p99s[case].append(p99_ms)
            if case in CPU_JSON_CASES:
                json_name = f"raw/{rep:02d}-{case}.json"
                if json_name not in members:
                    raise ValueError(f"missing {json_name} in phase-a/raw.tar.gz")
                report = json.loads(tar.extractfile(members[json_name]).read().decode("utf-8"))
                expected_budget = "SB3" if case.startswith("sb3_") else "SB4"
                if report.get("kind") != "sim" or report.get("config", {}).get("budget") != expected_budget:
                    raise ValueError(f"{json_name}: unexpected budget report")
                if expected_budget == "SB4":
                    orphan_counts.append(integer_count(report.get("orphans")))

    passed = True
    print("\n== Phase A: CPU & Engine Benchmarks (SB1-SB4, XD9)")
    for case, budget, _, limit in CPU_CASES:
        vals = case_p99s[case]
        if len(vals) != REPETITIONS:
            raise ValueError(f"phase-a {case}: expected {REPETITIONS} passes, got {len(vals)}")
        med = median(vals)
        if limit is None:
            print(f"INFO {budget} {case} p99 {med_range(vals)} ms")
        else:
            ok = med < limit
            passed &= ok
            print(f"{'PASS' if ok else 'FAIL'} {budget} {case} p99 {med_range(vals)} ms (< {limit:.1f})")
    sb4_orphans_ok = len(orphan_counts) == 2 * REPETITIONS and max(orphan_counts) == 0
    passed &= sb4_orphans_ok
    print(f"{'PASS' if sb4_orphans_ok else 'FAIL'} SB4/SINV5 worker orphans max={max(orphan_counts, default=-1)} (== 0)")
    return passed


def replay_phase_b(phase_b_dir):
    order = schedule_phase_b()
    if load(phase_b_dir / "order.json") != order:
        raise ValueError("phase-b/order.json does not match frozen 100-run schedule")
    records = [
        json.loads(line)
        for line in (phase_b_dir / "runs.jsonl").read_text(encoding="utf-8").splitlines()
    ]
    expected_records = [(case, phase) for case in order for phase in ("before", "after")]
    if [(r["case"], r["phase"]) for r in records] != expected_records:
        raise ValueError("phase-b/runs.jsonl incomplete or out of order")

    sim_live_runs = defaultdict(list)
    b4_runs = defaultdict(list)
    idle_runs = defaultdict(list)
    conditions = defaultdict(set)
    adapters = set()
    attribution = []

    for (pre, post), (tag, rep, case) in zip(zip(records[::2], records[1::2], strict=True), order, strict=True):
        scale, viewport = SCALES[tag]
        stem = phase_b_dir / tag / f"{case}-{rep}"
        if pre["exit"] is not None or post["exit"] != 0:
            raise ValueError(f"{stem}: unexpected exit records {pre['exit']}, {post['exit']}")
        for rec in (pre, post):
            state = rec["conditions"]
            validate_conditions(state, scale)
            conditions[tag].add(
                (
                    tuple(sorted(set(state["governor"].values()))),
                    state["power_profile"],
                    tuple(state["platform_profile"].values()),
                )
            )
        report = read_report(stem)
        gpu = report["environment"]["gpu"]
        adapters.add((gpu["device_name"], gpu["driver_name"]))
        if case in SIM_LIVE_CASES:
            res = validate_sim_live_report(report, case, scale, viewport)
            sim_live_runs[tag, case].append(res)
            attribution.extend(describe(f"{tag}/{stem.name}", res[-1]))
        elif case in B4_CASES:
            res = validate_b4_report(report, case, scale, viewport)
            b4_runs[tag, case].append(res)
            attribution.extend(describe(f"{tag}/{stem.name}", res[-1]))
        elif case == "sim-idle-10k":
            idle_runs[tag].append(validate_sim_idle_report(report, scale, viewport))
        else:
            raise ValueError(f"unexpected Phase B case: {case!r}")

    print(f"\n== Phase B: Wayland GUI Benchmarks (Vulkan adapters: {sorted(adapters)})")
    all_ok = True

    def verdict(ok, text):
        nonlocal all_ok
        all_ok &= ok
        print(f"{'PASS' if ok else 'FAIL'} {text}")

    for tag, (scale, viewport) in SCALES.items():
        print(f"\n-- {tag}: scale {scale}, {viewport}, governors/profiles {sorted(conditions[tag], key=str)}")
        for case in ("sim-live-ngspice", "sim-live-risc"):
            p99s, maxes, sheet_paints, ours_max, memory, traced = zip(*sim_live_runs[tag, case], strict=True)
            verdict(median(p99s) < B3_MAX_P99_MS, f"SB5/B3 {case} frame p99 {med_range(p99s)} ms (< {B3_MAX_P99_MS})")
            traced_ok = sum(r["passed"] for r in traced)
            verdict(traced_ok == REPETITIONS, f"SB5/B3 {case} 1.5R attribution {traced_ok}/{REPETITIONS} passed")
            verdict(max(maxes) <= SB5_B5_MAX_MS, f"SB5/B5 {case} worst frame {max(maxes):.3f} ms (<= {SB5_B5_MAX_MS})")
            verdict(max(sheet_paints) == 0, f"SB5/UB3/SINV9 {case} max sheet_paints {max(sheet_paints)} (== 0)")
            verdict(max(ours_max) == 0, f"SB5/B10/SINV9 {case} max allocs_per_frame.ours {max(ours_max):.0f} (== 0)")
            verdict(max(memory) < B9_MAX_MB, f"SB6/B9 {case} private memory {med_range(memory)} MB (all < {B9_MAX_MB})")

        for case in ("10k-pan-b4", "10k-zoom-b4"):
            p99s, maxes, ours_max, memory, traced = zip(*b4_runs[tag, case], strict=True)
            verdict(median(p99s) < B4_MAX_P99_MS, f"B4 {case} frame p99 {med_range(p99s)} ms (< {B4_MAX_P99_MS})")
            traced_ok = sum(r["passed"] for r in traced)
            verdict(traced_ok == REPETITIONS, f"B4 {case} 2.5R attribution {traced_ok}/{REPETITIONS} passed")
            verdict(max(maxes) <= B4_B5_MAX_MS, f"B5 {case} worst frame {max(maxes):.3f} ms (<= {B4_B5_MAX_MS})")
            verdict(max(ours_max) == 0, f"B10 {case} max allocs_per_frame.ours {max(ours_max):.0f} (== 0)")
            verdict(max(memory) < B9_MAX_MB, f"B9/SB6 {case} private memory {med_range(memory)} MB (all < {B9_MAX_MB})")

        idles = idle_runs[tag]
        max_frames = max(r["frames"] for r in idles)
        max_renders = max(r["renders"] for r in idles)
        max_ticks = max(r["scope_ticks"] for r in idles)
        max_paints = max(r["scope_paints"] for r in idles)
        max_view_renders = max(
            r["scope_renders"] + r["results_renders"] + r["instrument_layer_renders"] for r in idles
        )
        max_workers = max(r["worker_processes_alive"] for r in idles)
        cpus = [r["cpu_percent"] for r in idles]
        mems = [r["memory_mb"] for r in idles]
        verdict(
            max_frames == 0 and max_renders == 0 and max_ticks == 0 and max_paints == 0 and max_view_renders == 0 and max_workers == 0,
            f"SB8/UB4 sim-idle-10k zero renders/ticks/workers (frames={max_frames}, renders={max_renders}, ticks={max_ticks}, paints={max_paints}, view_renders={max_view_renders}, workers={max_workers})",
        )
        verdict(max(cpus) <= IDLE_MAX_CPU_PERCENT, f"SB8 sim-idle-10k CPU {med_range(cpus)}% (<= {IDLE_MAX_CPU_PERCENT}%)")
        verdict(max(mems) < B9_MAX_MB, f"SB6/B9 sim-idle-10k private memory {med_range(mems)} MB (all < {B9_MAX_MB})")

    print("\n== Missed-Refresh Attribution")
    print("\n".join(attribution))
    return all_ok


def replay_phase_c(output, binary_before):
    inv = load(output / "invariants.json")
    if inv.get("binary_after") != binary_before:
        raise ValueError("invariants.json binary_after does not match binary-before.json")
    checks = inv.get("checks") or {}
    print("\n== Phase C: Determinism, Differential Accuracy & Invariants (SB7, SINV1-SINV12)")
    ok = True
    for name in REQUIRED_INVARIANT_CHECKS:
        entry = checks.get(name)
        entry_ok = bool(entry and entry.get("passed") is True and entry.get("exit_code") == 0)
        ok &= entry_ok
        print(f"{'PASS' if entry_ok else 'FAIL'} {name}: {entry}")
    deny_status = inv.get("cargo_deny")
    if deny_status == "failed":
        ok = False
        print("FAIL cargo_deny failed")
    elif deny_status in ("passed", "not_installed"):
        print(f"INFO cargo_deny={deny_status}")
    else:
        raise ValueError(f"unexpected cargo_deny status: {deny_status!r}")
    return ok


def summarize(output):
    before = load(output / "binary-before.json")
    after = load(output / "binary-after.json")
    if before != after or before.get("tracked_status"):
        raise ValueError("binaries or tracked git checkout changed during campaign")
    hardware = load(output / "hardware.json")
    if (
        CPU not in hardware["cpu"]
        or not hardware["os"].startswith("Linux ")
        or hardware["session"] != "wayland"
        or hardware["panel"] != PANEL
    ):
        raise ValueError(f"unexpected Orion hardware metadata: {hardware}")

    print(
        f"Orion: {hardware['cpu']}, {hardware['os']}, {hardware['session']}, {hardware['panel']}, "
        f"commit {before['commit']}"
    )
    ok_a = replay_phase_a(output / "phase-a")
    ok_b = replay_phase_b(output / "phase-b")
    ok_c = replay_phase_c(output, before)
    overall = ok_a and ok_b and ok_c
    print(f"\nS4.4 Milestone S4 Gate: {'PASS' if overall else 'FAIL'} (A={ok_a}, B={ok_b}, C={ok_c})")
    return overall


def interrupted(_signum, _frame):
    raise KeyboardInterrupt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    for cmd_name, help_text in (
        ("run", "capture Phase A + B on Orion"),
        ("invariants", "run Phase C post-timing invariants on Orion"),
    ):
        p = sub.add_parser(cmd_name, help=help_text)
        p.add_argument("output", type=Path)
        p.add_argument("--bench", type=Path, default=ROOT / "target/release/omnia-bench")
        p.add_argument("--sim-bench", type=Path, required=True)
        p.add_argument("--worker", type=Path, default=ROOT / "target/release/omnia-ngspice-worker")
        p.add_argument("--ngspice-lib", type=Path, required=True)

    for cmd_name in ("replay", "summarize"):
        p = sub.add_parser(cmd_name, help="verify an existing S4.4 campaign archive without running binaries")
        p.add_argument("output", type=Path)

    args = parser.parse_args()
    try:
        output = args.output.resolve()
        if args.action == "run":
            signal.signal(signal.SIGTERM, interrupted)
            collect(
                args.bench.resolve(),
                args.sim_bench.resolve(),
                args.worker.resolve(),
                args.ngspice_lib.resolve(),
                output,
            )
            return 0
        if args.action == "invariants":
            run_invariants(
                args.bench.resolve(),
                args.sim_bench.resolve(),
                args.worker.resolve(),
                args.ngspice_lib.resolve(),
                output,
            )
            return 0
        buf = io.StringIO()
        with redirect_stdout(buf):
            passed = summarize(output)
        text = buf.getvalue()
        sys.stdout.write(text)
        return 0 if passed else 1
    except KeyboardInterrupt:
        print("campaign interrupted", file=sys.stderr)
        return 130
    except StopIteration:
        print("incomplete: could not identify Orion CPU or panel", file=sys.stderr)
        return 2
    except (OSError, subprocess.SubprocessError, KeyError, TypeError, ValueError, tarfile.TarError, EOFError) as error:
        print(f"incomplete: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
