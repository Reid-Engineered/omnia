#!/usr/bin/env python3
"""Collect or replay the W4.5 WB5 snap-rules Orion campaign (canvas plan §2.1)."""

import argparse
from collections import defaultdict
from contextlib import redirect_stdout
from datetime import datetime
import importlib.util
import io
import json
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]

spec = importlib.util.spec_from_file_location("w37_gate", HERE.parent / "W3.7/gate.py")
reference = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reference)

CASES = ("hit-10k-snap", "hit-dense-snap")
SHEETS = {
    "hit-10k-snap": "10k",
    "hit-dense-snap": "dense",
}
CLASSES = ("pin", "wire_end", "junction", "wire_body", "grid")
EXPECTED_SNAP = {
    "10k": {
        "unreachable": {"junction", "wire_body"},
        "probes": 135130,
        "classes": {
            "pin": 9845,
            "wire_end": 7253,
            "junction": 0,
            "wire_body": 0,
            "grid": 2902,
        },
        "probe_classes": {
            "pin": 66352,
            "wire_end": 48978,
            "junction": 0,
            "wire_body": 0,
            "grid": 19800,
        },
    },
    "dense": {
        "unreachable": {"wire_body"},
        "probes": 63553,
        "classes": {
            "pin": 5721,
            "wire_end": 11130,
            "junction": 424,
            "wire_body": 0,
            "grid": 2725,
        },
        "probe_classes": {
            "pin": 18213,
            "wire_end": 35264,
            "junction": 1417,
            "wire_body": 0,
            "grid": 8659,
        },
    },
}
FORBIDDEN_PROCESSES = {
    "t3code",
    "t3-code",
    "claude",
    "claude-code",
    "codex",
    "cargo",
    "rustc",
}
STRIP_EXTS = (".js", ".cjs", ".mjs", ".asar", ".exe")
SAMPLES = 20000
RADIUS_NM = 1270000
GRID_NM = 2540000
WB5_LIMIT_MS = 0.2
REPETITIONS = reference.REPETITIONS


def schedule():
    """Ten interleaved, rotating repetitions of hit-10k-snap and hit-dense-snap."""
    order = []
    for index in range(REPETITIONS):
        offset = index % len(CASES)
        for case in CASES[offset:] + CASES[:offset]:
            order.append(["cpu", index + 1, case])
    return order


def invocation(case, stem, bench):
    sheet = SHEETS[case]
    return [
        str(bench),
        "hit",
        "--sheet",
        sheet,
        "--snap",
        "--json",
        str(stem.with_suffix(".json")),
    ]


def scan_busy_processes():
    """Match owner-run.sh busy_processes() by inspecting /proc comm, exe, and cmdline."""
    if not os.path.isdir("/proc"):
        return []
    me = os.getpid()
    found = []
    for pid in sorted((p for p in os.listdir("/proc") if p.isdigit()), key=int):
        if int(pid) == me:
            continue
        try:
            comm = Path(f"/proc/{pid}/comm").read_text(encoding="utf-8", errors="replace").strip()
            raw = Path(f"/proc/{pid}/cmdline").read_bytes()
            argv = [a.decode(errors="replace") for a in raw.split(b"\0") if a]
        except OSError:
            continue
        try:
            exe = os.path.basename(os.readlink(f"/proc/{pid}/exe"))
        except OSError:
            exe = ""
        seen = {comm.lower(), exe.lower()}
        for arg in argv:
            if any(c.isspace() for c in arg):
                continue
            for part in arg.lower().split("/"):
                seen.add(part)
                for ext in STRIP_EXTS:
                    if part.endswith(ext):
                        seen.add(part[: -len(ext)])
        if seen & FORBIDDEN_PROCESSES:
            found.append(f"{pid} {comm} {' '.join(argv)[:160]}".strip())
    return found


def capture_w45():
    conditions = reference.capture()
    conditions["busy_processes"] = scan_busy_processes()
    return conditions


def collect(bench, output):
    if platform.system() != "Linux" or os.environ.get("XDG_SESSION_TYPE") != "wayland":
        raise ValueError("run on Orion in its local Wayland session")
    cpu = next(
        line.split(":", 1)[1].strip()
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines()
        if line.startswith("model name")
    )
    if reference.CPU not in cpu or not bench.is_file() or not os.access(bench, os.X_OK):
        raise ValueError("expected Orion's CPU and a prebuilt release omnia-bench executable")
    if reference.command("git", "-C", ROOT, "status", "--porcelain"):
        raise ValueError("run from a clean source checkout")

    initial = capture_w45()
    scale = initial["panel"]["scale"]
    validate_w45_conditions(initial, scale)

    output.mkdir(parents=True)
    (output / "status.txt").write_text("incomplete\n", encoding="utf-8")
    (output / "cpu").mkdir()

    def record_binary(phase):
        reference.dump(
            output / f"binary-{phase}.json",
            {"bench": reference.fingerprint(bench)},
        )

    reference.dump(
        output / "hardware.json",
        {
            "cpu": cpu,
            "os": reference.command("uname", "-srm"),
            "session": "wayland",
            "panel": reference.PANEL,
            "scale": scale,
            "rustc": reference.command("rustc", "-vV"),
        },
    )
    order = schedule()
    reference.dump(output / "order.json", order)
    record_binary("before")

    try:
        with (output / "runs.jsonl").open("x", encoding="utf-8") as journal:
            for identity in order:
                tag, repetition, case = identity
                stem = output / tag / f"{case}-{repetition}"
                argv = invocation(case, stem, bench)
                print(f"{tag} {repetition}/{REPETITIONS} {case}", flush=True)
                before = capture_w45()
                reference.write_record(journal, identity, "before", before, None)
                validate_w45_conditions(before, scale)
                with stem.with_suffix(".log").open("xb") as log:
                    result = subprocess.run(
                        argv,
                        cwd=ROOT,
                        stdout=log,
                        stderr=subprocess.STDOUT,
                        timeout=180,
                    )
                after = capture_w45()
                reference.write_record(journal, identity, "after", after, result.returncode)
                result.check_returncode()
                validate_w45_conditions(after, scale)
    finally:
        record_binary("after")


def read_hit_snap(report, case):
    sheet = SHEETS[case]
    if report.get("schema") != 1 or report.get("kind") != "hit":
        raise ValueError("unexpected hit report schema or kind")
    expected_config = {
        "sheet": sheet,
        "seed": 42,
        "samples": SAMPLES,
        "snap": True,
        "radius_nm": RADIUS_NM,
        "grid_nm": GRID_NM,
    }
    if report.get("config") != expected_config:
        raise ValueError(f"unexpected hit-snap config: {report.get('config')}")
    env = report.get("environment") or {}
    if env.get("os") != "linux":
        raise ValueError(f"expected Linux reference environment, got {env}")
    if (report.get("parts"), report.get("wires")) != reference.SCENE_COUNTS[sheet]:
        raise ValueError("unexpected stress sheet item counts")

    expected = EXPECTED_SNAP[sheet]
    unreachable = set(report.get("unreachable_classes", []))
    if unreachable != expected["unreachable"]:
        raise ValueError(
            f"unexpected unreachable_classes on {sheet}: {sorted(unreachable)} "
            f"(expected {sorted(expected['unreachable'])})"
        )
    classes = report.get("classes") or {}
    probe_classes = report.get("probe_classes") or {}
    if set(classes) != set(CLASSES) or set(probe_classes) != set(CLASSES):
        raise ValueError("missing snap class counts")
    timed_counts = {c: reference.integer_count(classes[c]) for c in CLASSES}
    probe_counts = {c: reference.integer_count(probe_classes[c]) for c in CLASSES}
    probes = reference.integer_count(report.get("probes"))
    if (
        sum(timed_counts.values()) != SAMPLES
        or probes != expected["probes"]
        or timed_counts != expected["classes"]
        or probe_counts != expected["probe_classes"]
    ):
        raise ValueError(f"snap probe/class counts drifted from frozen {sheet} workload")

    snap_ms = (report.get("metrics") or {}).get("snap_ms") or {}
    p50 = reference.metric(snap_ms["p50"])
    p99 = reference.metric(snap_ms["p99"])
    maximum = reference.metric(snap_ms["max"])
    if not (0 < p50 <= p99 <= maximum):
        raise ValueError(f"invalid snap_ms timing metrics: {snap_ms}")
    return p99, maximum


def is_hex(value, length):
    return isinstance(value, str) and len(value) == length and all(c in "0123456789abcdef" for c in value.lower())


def validate_w45_conditions(conditions, scale):
    reference.validate_conditions(conditions, scale)
    if "power_profile" not in conditions or "platform_profile" not in conditions:
        raise ValueError("condition snapshot missing power_profile or platform_profile")
    if "busy_processes" not in conditions or not isinstance(conditions["busy_processes"], list):
        raise ValueError("condition snapshot missing busy_processes list")
    if conditions["busy_processes"]:
        raise ValueError(f"forbidden build/agent process active during timing: {conditions['busy_processes']}")
    procs = conditions.get("processes")
    if not isinstance(procs, list) or not procs or not all(isinstance(entry, str) and entry.strip() for entry in procs):
        raise ValueError("condition snapshot must contain non-empty string process entries")
    for entry in procs:
        tokens = set()
        for tok in entry.lower().split():
            for part in tok.split("/"):
                tokens.add(part)
                for ext in STRIP_EXTS:
                    if part.endswith(ext):
                        tokens.add(part[: -len(ext)])
        if tokens & FORBIDDEN_PROCESSES:
            raise ValueError(f"forbidden build/agent process active during timing: {entry}")


def parse_utc_timestamp(conditions):
    raw = conditions.get("time_utc") if isinstance(conditions, dict) else None
    if type(raw) is not str or not raw:
        raise ValueError(f"condition snapshot missing string time_utc: {raw!r}")
    try:
        ts = datetime.fromisoformat(raw)
    except ValueError as err:
        raise ValueError(f"invalid condition timestamp: {raw!r}") from err
    if ts.tzinfo is None:
        raise ValueError(f"condition timestamp missing timezone: {raw!r}")
    return ts


def exact_case_match(actual, expected):
    return (
        isinstance(actual, list)
        and len(actual) == 3
        and type(actual[0]) is str
        and type(actual[1]) is int
        and type(actual[2]) is str
        and actual == expected
    )


def verify_journal(campaign, expected_order, scale):
    records = [
        json.loads(line)
        for line in (campaign / "runs.jsonl").read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    if len(records) != len(expected_order) * 2:
        raise ValueError(f"expected {len(expected_order) * 2} journal records, got {len(records)}")
    prev_ts = None
    for idx, identity in enumerate(expected_order):
        before = records[idx * 2]
        after = records[idx * 2 + 1]
        if not isinstance(before, dict) or not isinstance(after, dict):
            raise ValueError(f"journal record at index {idx} is not an object")
        if before.get("phase") != "before" or after.get("phase") != "after":
            raise ValueError("malformed before/after phase sequence in runs.jsonl")
        if not exact_case_match(before.get("case"), identity) or not exact_case_match(
            after.get("case"), identity
        ):
            raise ValueError(f"run identity mismatch at index {idx}")
        if "exit" not in before or before["exit"] is not None:
            raise ValueError(f"unexpected before exit field at index {idx}: {before.get('exit')!r}")
        if "exit" not in after or type(after["exit"]) is not int or after["exit"] != 0:
            raise ValueError(f"non-zero or malformed exit code recorded at index {idx}: {after.get('exit')!r}")
        before_cond = before.get("conditions")
        after_cond = after.get("conditions")
        validate_w45_conditions(before_cond, scale)
        validate_w45_conditions(after_cond, scale)
        before_ts = parse_utc_timestamp(before_cond)
        after_ts = parse_utc_timestamp(after_cond)
        if before_ts > after_ts:
            raise ValueError(f"condition timestamps reversed within run {idx}")
        if prev_ts is not None and before_ts < prev_ts:
            raise ValueError(f"condition timestamps moved backwards at run {idx}")
        prev_ts = after_ts


def summarize(campaign):
    hardware = reference.load(campaign / "hardware.json")
    if (
        reference.CPU not in hardware.get("cpu", "")
        or "Linux" not in hardware.get("os", "")
        or hardware.get("session") != "wayland"
        or hardware.get("panel") != reference.PANEL
    ):
        raise ValueError(f"unexpected hardware metadata: {hardware}")
    scale = hardware.get("scale")
    if scale is None:
        raise ValueError("hardware.json missing panel scale")

    before_bin = reference.load(campaign / "binary-before.json")
    after_bin = reference.load(campaign / "binary-after.json")
    if before_bin != after_bin or set(before_bin) != {"bench"}:
        raise ValueError("binary fingerprint changed or missing")
    bench_fp = before_bin["bench"]
    if (
        not isinstance(bench_fp, dict)
        or not is_hex(bench_fp.get("sha256"), 64)
        or not is_hex(bench_fp.get("commit"), 40)
        or bench_fp.get("tracked_status") != ""
    ):
        raise ValueError(f"invalid or dirty binary provenance: {bench_fp}")

    expected_order = schedule()
    recorded_order = reference.load(campaign / "order.json")
    if recorded_order != expected_order:
        raise ValueError("order.json does not match frozen W4.5 WB5 schedule")
    verify_journal(campaign, expected_order, scale)

    p99s = defaultdict(list)
    maxes = defaultdict(list)
    for tag, repetition, case in expected_order:
        path = campaign / tag / f"{case}-{repetition}.json"
        p99, maximum = read_hit_snap(reference.load(path), case)
        p99s[case].append(p99)
        maxes[case].append(maximum)

    wb5_med = median(p99s["hit-10k-snap"])
    wb5_min, wb5_max = min(p99s["hit-10k-snap"]), max(p99s["hit-10k-snap"])
    wb5_worst = max(maxes["hit-10k-snap"])
    wb5_pass = wb5_med < WB5_LIMIT_MS

    dense_med = median(p99s["hit-dense-snap"])
    dense_min, dense_max = min(p99s["hit-dense-snap"]), max(p99s["hit-dense-snap"])
    dense_worst = max(maxes["hit-dense-snap"])

    buf = io.StringIO()
    with redirect_stdout(buf):
        print(f"W4.5 WB5 Orion summary ({before_bin['bench']['commit'][:7]})")
        print(
            f"WB5  hit-10k-snap   p99 median {wb5_med:.4f} [{wb5_min:.4f}, {wb5_max:.4f}] ms "
            f"(worst {wb5_worst:.4f} ms; limit < {WB5_LIMIT_MS:.1f} ms) -> "
            f"{'PASS' if wb5_pass else 'MISS'}"
        )
        print(
            f"INFO hit-dense-snap p99 median {dense_med:.4f} [{dense_min:.4f}, {dense_max:.4f}] ms "
            f"(worst {dense_worst:.4f} ms; diagnostic coverage incl. junction)"
        )
        print(f"Verdict: {'pass' if wb5_pass else 'fail'}")

    summary_text = buf.getvalue()
    (campaign / "summary.txt").write_text(summary_text, encoding="utf-8")
    (campaign / "status.txt").write_text("pass\n" if wb5_pass else "fail\n", encoding="utf-8")
    sys.stdout.write(summary_text)
    return 0 if wb5_pass else 1


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    run_p = sub.add_parser("run", help="collect and summarize on Orion")
    run_p.add_argument("output", type=Path)
    run_p.add_argument("--bench", type=Path, default=ROOT / "target/release/omnia-bench")

    sum_p = sub.add_parser("summarize", help="validate and summarize a collected campaign")
    sum_p.add_argument("campaign", type=Path)

    args = parser.parse_args(argv)
    if args.cmd == "run":
        collect(args.bench, args.output)
        return summarize(args.output)
    return summarize(args.campaign)


if __name__ == "__main__":
    raise SystemExit(main())
