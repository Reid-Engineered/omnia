#!/usr/bin/env python3
"""Collect or replay the W2.5 Orion campaign under canvas plan §2.1."""

import argparse
from collections import defaultdict
from contextlib import redirect_stdout
import csv
import importlib.util
import io
import json
import math
import os
from pathlib import Path
import platform
import py_compile
import signal
from statistics import median
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]

# Share the archived W3.7 reference checks, pan/zoom reader and trace attribution.
spec = importlib.util.spec_from_file_location("w37_gate", HERE.parent / "W3.7/gate.py")
reference = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reference)

CPU_CASES = ("WB1", "WB2", "WB3", "WB7")
DRAGS = ("1k-drag-part", "10k-drag-part")
MOTION = (*DRAGS, "1k-pan", "1k-zoom", "10k-pan", "10k-zoom")
FOLLOW = {
    "WB1": ("10k", "parts", 1),
    "WB2": ("10k", "parts", 100),
    "WB7": ("dense", "refusals", 1),
}
MOVES = 1000
WB3_FILTER = "follow_move_100_parts_10k_apply"
WB3_SAMPLES = 100
SCALES = reference.SCALES
REPETITIONS = reference.REPETITIONS
FRAMES = reference.FRAMES


def schedule():
    order = []
    for tag in SCALES:
        groups = [reference.STARTS, *((case,) for case in MOTION)]
        if tag == "s100":
            groups.extend((case,) for case in CPU_CASES)
        for index in range(REPETITIONS):
            offset = index % len(groups)
            for group in groups[offset:] + groups[:offset]:
                if group == reference.STARTS and index % 2:
                    group = group[::-1]
                order.extend([tag, index + 1, case] for case in group)
    return order


def invocation(case, viewport, stem, bench, wb3):
    """Return argv and the per-case environment overrides for the frozen invocation."""
    if case == "WB3":
        return [wb3, "--bench", "--exact", WB3_FILTER, "--noplot"], {
            "OMNIA_WB3_CSV": str(stem.with_suffix(".csv")),
            "CRITERION_HOME": str(stem.parent.parent / "criterion"),
        }
    if case in FOLLOW:
        sheet, mode, parts = FOLLOW[case]
        selection = ["--parts", str(parts)] if mode == "parts" else ["--refusals"]
        args = ["follow", "--sheet", sheet, *selection, "--moves", str(MOVES), "--seed", "42"]
        traced = False
    else:
        args, traced = reference.args_for(case, f"{viewport[0]}x{viewport[1]}")
        if case in DRAGS:
            args.append("--wired")
    return [bench, *args, "--json", stem.with_suffix(".json")], (
        {"OMNIA_BENCH_TRACE": "1"} if traced else {}
    )


def collect(bench, wb3, output):
    if platform.system() != "Linux" or os.environ.get("XDG_SESSION_TYPE") != "wayland":
        raise ValueError("run on Orion in its local Wayland session")
    cpu = next(
        line.split(":", 1)[1].strip()
        for line in Path("/proc/cpuinfo").read_text().splitlines()
        if line.startswith("model name")
    )
    binaries = {"bench": bench, "wb3": wb3}
    if reference.CPU not in cpu or not all(
        path.is_file() and os.access(path, os.X_OK) for path in binaries.values()
    ):
        raise ValueError("expected Orion's CPU and both prebuilt release bench executables")
    if reference.command("git", "-C", ROOT, "status", "--porcelain"):
        raise ValueError("run from a clean source checkout")

    initial = reference.capture()
    original_scale = initial["panel"]["scale"]
    # The opening scale can differ from the first timed scale.
    reference.validate_conditions(initial, original_scale)
    output.mkdir(parents=True)
    (output / "status.txt").write_text("incomplete\n", encoding="utf-8")
    for tag in SCALES:
        (output / tag).mkdir()

    def record_binaries(phase):
        reference.dump(output / f"binary-{phase}.json", {
            name: reference.fingerprint(path) for name, path in binaries.items()
        })

    reference.dump(output / "hardware.json", {
        "cpu": cpu, "os": reference.command("uname", "-srm"), "session": "wayland",
        "panel": reference.PANEL, "rustc": reference.command("rustc", "-vV"),
    })
    order = schedule()
    reference.dump(output / "order.json", order)
    record_binaries("before")
    env = {**os.environ, "OMNIA_BENCH_FULLSCREEN": "1"}
    for key in ("WAYLAND_DEBUG", "OMNIA_BENCH_TRACE", "OMNIA_BENCH_PAINT_PROBE", "OMNIA_WB3_CSV"):
        env.pop(key, None)

    previous_tag = None
    try:
        with (output / "runs.jsonl").open("x", encoding="utf-8") as journal:
            for identity in order:
                tag, repetition, case = identity
                scale, viewport = SCALES[tag]
                if tag != previous_tag:
                    reference.set_scale(scale)
                    previous_tag = tag
                stem = output / tag / f"{case}-{repetition}"
                argv, overrides = invocation(case, viewport, stem, bench, wb3)
                print(f"{tag} {repetition}/{REPETITIONS} {case}", flush=True)
                before = reference.capture()
                reference.write_record(journal, identity, "before", before, None)
                reference.validate_conditions(before, scale)
                with stem.with_suffix(".log").open("xb") as log:
                    result = subprocess.run(
                        argv, env={**env, **overrides}, cwd=ROOT, stdout=log,
                        stderr=subprocess.STDOUT, timeout=180,
                    )
                after = reference.capture()
                reference.write_record(journal, identity, "after", after, result.returncode)
                result.check_returncode()
                reference.validate_conditions(after, scale)
    finally:
        try:
            reference.set_scale(original_scale)
        finally:
            record_binaries("after")


def wb3_p99(path):
    with path.open(newline="", encoding="utf-8") as stream:
        rows = list(csv.reader(stream))
    if (len(rows) != WB3_SAMPLES + 1 or rows[0] != ["sample", "ns"]
            or any(len(row) != 2 or row[0] != str(i) for i, row in enumerate(rows[1:]))):
        raise ValueError("expected 100 indexed WB3 timing samples")
    samples = sorted(int(ns) for _, ns in rows[1:])
    if samples[0] <= 0:
        raise ValueError("expected positive WB3 timings")
    return samples[math.ceil(0.99 * WB3_SAMPLES) - 1] / 1e6


def startup(report, sheet, viewport):
    # The current bench explicitly records the UB1 shell flag.
    if report["config"] != {
        "sheet": sheet, "shell": False, "runs": reference.START_SAMPLES, "window_logical": viewport,
    }:
        raise ValueError("unexpected startup configuration")
    samples = report["samples_ms"]
    if len(samples) != reference.START_SAMPLES or any(reference.metric(value) == 0 for value in samples):
        raise ValueError("expected ten positive startup samples")
    return median(samples)


def follow(report, case):
    sheet, mode, parts = FOLLOW[case]
    config = {"sheet": sheet, "mode": mode, "parts": parts, "seed": 42, "moves": MOVES}
    if any(report["config"].get(key) != value for key, value in config.items()):
        raise ValueError("unexpected follow configuration")
    if (report["parts"], report["wires"]) != reference.SCENE_COUNTS[sheet]:
        raise ValueError("unexpected follow stress sheet")
    refused = reference.integer_count(report["refused"])
    accepted = reference.integer_count(report["accepted"])
    blockers = report["blocker_kinds"]
    if (report["moves"] != MOVES or refused + accepted != MOVES
            or set(blockers) != {"pin", "wire_end", "wire_body", "label", "overlap", "sheet"}
            or sum(map(reference.integer_count, blockers.values())) != refused):
        raise ValueError("inconsistent follow move or blocker counts")
    if case == "WB7":
        rate = refused / MOVES
        if report["refusal_rate"] != rate or report["metrics"]["refusal_rate"] != rate:
            raise ValueError("inconsistent refusal rate")
        return rate, blockers
    limits = {"WB1": 9, "WB2": 256}
    if not 0 < reference.integer_count(report["runs_per_plan"]["max"]) <= limits[case]:
        raise ValueError("unexpected attached-run count")
    timing = report["metrics"]["plan_follow_ms"]
    p99, maximum = map(reference.metric, (timing["p99"], timing["max"]))
    if not 0 < p99 <= maximum:
        raise ValueError("invalid follow timing")
    return p99


def wired_motion(report, sheet, scale, viewport):
    parts, wires = reference.SCENE_COUNTS[sheet]
    if report["config"] != {
        "sheet": sheet, "script": "drag-part", "wired": True,
        "frames": FRAMES, "warmup": FRAMES, "window_logical": viewport,
        "scene_counts": False, "diagnostic_trace": True,
    } or report["scene_details"] != {"seed": 42, "parts": parts, "wires": wires}:
        raise ValueError("unexpected wired drag configuration or stress sheet")

    env = report["environment"]
    gpu = env["gpu"]
    if (env["fullscreen"] is not True or env["scale_factor"] != scale
            or env["viewport_logical"] != viewport or env["viewport_device"] != [1920, 1080]
            or not 59.9 <= env["refresh_hz"] <= 60.1 or gpu["is_software_emulated"] is not False
            or "HD Graphics 620" not in gpu["device_name"] or "Mesa" not in gpu["driver_name"]):
        raise ValueError(f"unexpected wired drag reference environment: {env}")

    drag, frames, metrics = (report[key] for key in ("drag", "frames", "metrics"))
    if (frames["drawn"] != FRAMES or frames["unmeasured"] != 0
            or frames["on_time"] + frames["late"] != FRAMES
            or metrics["paint_sampling"] != "overlay-every-frame" or metrics["paint_samples"] != FRAMES
            or drag["overlay_paints"] != FRAMES or drag["transitions"] != FRAMES
            or drag["mismatches"] != 0 or drag["waypoints"] < 2
            or not reference.integer_count(drag["affected_wires"])
            or not reference.integer_count(drag["plan_calls"])
            or reference.integer_count(drag["refused_frames"]) >= FRAMES):
        raise ValueError(f"incomplete wired drag exercise: {drag}, frames {frames}")
    paints = reference.integer_count(drag["sheet_paints"])
    press = reference.integer_count(drag["press_sheet_paints"])
    lift = reference.integer_count(drag["lift_sheet_paints"])
    revisions = reference.integer_count(drag["revision_changes"])
    allowed_warnings = set()
    if press != 0:
        allowed_warnings.add(f"INV11: SheetView painted {press} times during drag press, expected 0")
    if lift != 1:
        allowed_warnings.add(
            f"D7: SheetView painted {lift} times during warm-up lift-off, expected 1"
        )
    if revisions:
        allowed_warnings.add(
            f"INV5: document revision changed on {revisions} measured frames during drag"
        )
    if paints != metrics["sheet_paints"] or set(report["warnings"]) - allowed_warnings:
        raise ValueError(f"inconsistent wired drag report: {report['warnings']}")
    frame = metrics["frame_ms"]
    d2p = metrics["dirty_to_present_ms"]
    p99, maximum, d2p_p99, d2p_max = map(
        reference.metric, (frame["p99"], frame["max"], d2p["p99"], d2p["max"])
    )
    if not (0 < p99 <= maximum and 0 < d2p_p99 <= d2p_max):
        raise ValueError("invalid wired drag timing")
    memory = reference.metric(metrics["memory_mb"]) if sheet == "10k" else None
    if memory == 0:
        raise ValueError("expected positive private memory")
    return (
        p99, maximum, d2p_p99, 1000.0 / env["refresh_hz"],
        reference.metric(metrics["allocs_per_frame"]["ours"]["max"]), memory,
        paints, press, lift, revisions, reference.attribute(report, 2.5 if sheet == "10k" else 1.5),
    )


def summarize(output):
    order = schedule()
    if reference.load(output / "order.json") != order:
        raise ValueError("recorded order does not match the frozen schedule")
    records = [
        json.loads(line)
        for line in (output / "runs.jsonl").read_text(encoding="utf-8").splitlines()
    ]
    if [(r["case"], r["phase"]) for r in records] != [
        (identity, phase) for identity in order for phase in ("before", "after")
    ]:
        raise ValueError("incomplete campaign or run journal out of order")
    before = reference.load(output / "binary-before.json")
    if (before != reference.load(output / "binary-after.json")
            or set(before) != {"bench", "wb3"}
            or any(value["tracked_status"] for value in before.values())
            or before["bench"]["commit"] != before["wb3"]["commit"]):
        raise ValueError("benchmark executables or source checkout changed")
    hardware = reference.load(output / "hardware.json")
    if (reference.CPU not in hardware["cpu"] or not hardware["os"].startswith("Linux ")
            or hardware["session"] != "wayland" or hardware["panel"] != reference.PANEL):
        raise ValueError("unexpected reference machine or session")
    print(f"Orion: {hardware['cpu']}, {hardware['os']}, {hardware['session']}, {hardware['panel']}")
    print(hardware["rustc"])
    print(f"Source {before['bench']['commit']}; SHA-256 bench {before['bench']['sha256']}, "
          f"WB3 {before['wb3']['sha256']}")

    starts = {}
    runs = defaultdict(list)
    cpu = defaultdict(list)
    attribution = []
    profiles = defaultdict(set)
    adapters = set()
    for pre, post, (tag, repetition, case) in zip(records[::2], records[1::2], order, strict=True):
        scale, viewport = SCALES[tag]
        stem = output / tag / f"{case}-{repetition}"
        try:
            if pre["exit"] is not None or post["exit"] != 0:
                raise ValueError("unexpected benchmark exit records")
            for record in (pre, post):
                state = record["conditions"]
                reference.validate_conditions(state, scale)
                profiles[tag].add((state["power_profile"], tuple(state["platform_profile"].values())))
            if case == "WB3":
                cpu[case].append(wb3_p99(stem.with_suffix(".csv")))
                continue
            report = reference.read_report(stem)
            kind = "start" if case in reference.STARTS else "follow" if case in FOLLOW else "run"
            if report["schema"] != 1 or report["kind"] != kind or report["environment"]["os"] != "linux":
                raise ValueError("unexpected report schema, kind or OS")
            if kind == "follow":
                cpu[case].append(follow(report, case))
            elif kind == "start":
                starts[tag, repetition, case] = startup(report, case.split("-", 1)[1], viewport)
            else:
                sheet, script = case.split("-", 1)
                sample = (wired_motion(report, sheet, scale, viewport) if case in DRAGS
                          else reference.motion(report, sheet, script, scale, viewport))
                runs[tag, case].append(sample)
                gpu = report["environment"]["gpu"]
                adapters.add((gpu["device_name"], gpu["driver_name"]))
                attribution.extend(reference.describe(f"{tag}/{stem.name}", sample[-1]))
        except (OSError, TypeError, KeyError, ValueError) as error:
            raise ValueError(f"{stem}: {error}") from error

    print(f"Vulkan device and driver: {sorted(adapters)}")
    results = []

    def verdict(passed, summary):
        results.append(passed)
        print(f"{'PASS' if passed else 'FAIL'} {summary}")

    med_range = reference.med_range
    for case, limit in (("WB1", 0.5), ("WB2", 4), ("WB3", 2)):
        values = cpu[case]
        verdict(median(values) < limit, f"{case} p99 {med_range(values)} ms (< {limit})")
    rate, blockers = cpu["WB7"][0]
    if any(result != (rate, blockers) for result in cpu["WB7"]):
        raise ValueError("WB7 seeded refusal counts changed across repetitions")
    print(f"WB7 recorded {rate:.2%}; blockers {json.dumps(blockers, sort_keys=True)}; "
          "HW3 resolved, WQ7 = Refuse, W4.4 blocked (not needed)")

    for tag, (scale, viewport) in SCALES.items():
        print(f"\n{tag}: scale {scale}, {viewport}, native 1920x1080 at 60 Hz, AC, performance")
        print(f"Power and platform profiles: {sorted(profiles[tag], key=str)}")
        deltas = [
            starts[tag, rep, "start-1k"] - starts[tag, rep, "start-empty"]
            for rep in range(1, REPETITIONS + 1)
        ]
        verdict(median(deltas) < 300, f"B2 startup delta {med_range(deltas)} ms (< 300)")
        for case in MOTION:
            large = case.startswith("10k-")
            budget, p99_limit, max_limit = ("B4", 33.3, 50) if large else ("B3", 16.7, 33.3)
            p99, maxima, d2p, refresh, allocs, memory, paints, press, lift, revisions, traced = zip(
                *runs[tag, case], strict=True
            )
            if case in DRAGS:
                limit = min(refresh)
                verdict(median(d2p) <= limit,
                        f"WB4 {case} dirty-to-present p99 {med_range(d2p)} ms (<= {limit:.6f})")
                verdict(max(revisions) == 0, f"INV5 {case} max revision changes {max(revisions)} (= 0)")
                verdict(max(paints) == max(press) == 0,
                        f"INV11 {case} max motion/press paints {max(paints)}/{max(press)} (= 0/0)")
                verdict(all(count == 1 for count in lift),
                        f"D7 {case} lift paints [{min(lift)}, {max(lift)}] (all = 1)")
            verdict(median(p99) < p99_limit,
                    f"{budget} {case} frame p99 {med_range(p99)} ms (< {p99_limit})")
            passed = sum(result["passed"] for result in traced)
            verdict(passed == REPETITIONS, f"{budget} {case} attribution {passed}/{REPETITIONS} passed")
            verdict(max(maxima) <= max_limit, f"B5 {case} worst frame {max(maxima):.3f} ms (<= {max_limit})")
            verdict(max(allocs) == 0, f"B10 {case} max Omnia allocations/frame {max(allocs):g} (= 0)")
            if large:
                verdict(max(memory) < 300, f"B9 {case} private memory {med_range(memory)} MB (all < 300)")
    print("\nMissed-refresh attribution")
    print("\n".join(attribution))
    return all(results)


def self_check():
    subprocess.run(["bash", "-n", HERE / "owner-run.sh"], check=True)
    with tempfile.TemporaryDirectory() as tmp:
        py_compile.compile(str(__file__), cfile=str(Path(tmp) / "gate.pyc"), doraise=True)
        path = Path(tmp) / "order.json"
        reference.dump(path, schedule())
        order = reference.load(path)
    if order != schedule() or len(order) != 200:
        raise ValueError("expected a deterministic 200-invocation order")
    for tag in SCALES:
        previous = None
        for rep in range(1, 11):
            cases = [case for scale, index, case in order if (scale, index) == (tag, rep)]
            startup = reference.STARTS if rep % 2 else reference.STARTS[::-1]
            start_index = cases.index(startup[0])
            if tuple(cases[start_index:start_index + 2]) != startup:
                raise ValueError("startup pair is not contiguous or alternating")
            groups = cases[:start_index] + ["startup"] + cases[start_index + 2:]
            if previous is None:
                expected = ["startup", *MOTION, *(CPU_CASES if tag == "s100" else ())]
            else:
                expected = previous[1:] + previous[:1]
            if groups != expected:
                raise ValueError(f"unexpected case rotation in {tag}, repetition {rep}")
            previous = groups
    print("W2.5 self-check passed: Python and shell syntax, 200 ordered invocations")


def interrupted(_signum, _frame):
    raise KeyboardInterrupt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="self-test without Orion")
    sub = parser.add_subparsers(dest="action")
    run = sub.add_parser("run", help="collect and summarize a new Orion campaign")
    run.add_argument("output", type=Path)
    run.add_argument("--bench", type=Path, default=ROOT / "target/release/omnia-bench")
    run.add_argument("--wb3", type=Path, required=True)
    sub.add_parser("summarize", help="check the archived campaign").add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        if args.check:
            self_check()
            return 0
        if not args.action:
            parser.error("specify --check, run or summarize")
        output = args.output.resolve()
        if args.action == "summarize":
            return int(not summarize(output))
        signal.signal(signal.SIGTERM, interrupted)
        collect(args.bench.resolve(), args.wb3.resolve(), output)
        summary = io.StringIO()
        try:
            with redirect_stdout(summary):
                passed = summarize(output)
        finally:
            (output / "summary.txt").write_text(summary.getvalue(), encoding="utf-8")
        status = "pass" if passed else "fail"
        (output / "status.txt").write_text(status + "\n", encoding="utf-8")
        print(f"{status}: {output / 'summary.txt'}")
        return int(not passed)
    except KeyboardInterrupt:
        print("incomplete: campaign interrupted", file=sys.stderr)
        return 130
    except (OSError, subprocess.SubprocessError, StopIteration, KeyError, TypeError, ValueError) as error:
        print(f"incomplete: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
