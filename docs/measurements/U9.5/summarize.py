#!/usr/bin/env python3
"""Summarise a U9.5 campaign (UB1, Home with saved projects) and print one verdict per check.

Usage: python3 -B summarize.py ATTEMPT_DIR
       python3 -B summarize.py --probe s100|s125 REPORT   # only the window of an untimed run

Reads ATTEMPT_DIR/s{100,125}/repNN-<case>.json written by run.sh and applies ui-plan.md's UB1 rule
for Home under canvas-plan.md section 2.1 (the gate reads the median over the ten repetitions of
each run's median, worked out here from its samples, and reports the range). Exit 0 when every
check passes at both scales, 1 on any miss, 2 when the campaign is not valid evidence: a missing or
malformed report, another order or binary than planned, or a run under other conditions.
"""

import json
import math
import statistics
import sys
from pathlib import Path

CASES = {"start-home": 0, "start-home-projects": 3}  # saved projects
# Scale factor and logical size of the fullscreen window; both are 1920x1080 device pixels.
SCALES = {"s100": (1.0, [1920, 1080]), "s125": (1.25, [1536, 864])}
REPS = 10
RUNS = 5
RECENT = 20
DESIGNS, ENTRIES = 2_000, 20_000  # UK19, in each saved project
UB1_HOME_MS = 400.0
# Canvas plan section 2.1: the Intel HD 620 through Mesa's Vulkan driver.
GPU, DRIVER = "HD Graphics 620", "Intel open-source Mesa driver"


class Incomplete(Exception):
    pass


# What reading a report of another shape than expected can raise.
MALFORMED = (Incomplete, TypeError, ValueError, KeyError, AttributeError, OSError,
             ArithmeticError)


def planned_order():
    cases = list(CASES)
    return [f"{scale}/rep{rep:02d}-{cases[(rep - 1 + slot) % len(cases)]}"
            for scale in SCALES for rep in range(1, REPS + 1) for slot in range(len(cases))]


def text(attempt: Path, name):
    try:
        return (attempt / name).read_text()
    except OSError as error:
        raise Incomplete(f"missing {name}") from error


def load(attempt: Path):
    for name in ("planned-order.txt", "order.txt"):
        if text(attempt, name).split() != planned_order():
            raise Incomplete(f"{name} is not the frozen order")
    before = text(attempt, "binary-before.sha256").split()
    if not before or before != text(attempt, "binary-after.sha256").split():
        raise Incomplete("the binary changed during the campaign")
    reports = {}
    for scale in SCALES:
        for case in CASES:
            runs = []
            for rep in range(1, REPS + 1):
                path = attempt / scale / f"rep{rep:02d}-{case}.json"
                if not path.is_file():
                    raise Incomplete(f"missing report {path.relative_to(attempt)}")
                try:
                    runs.append(json.loads(path.read_text()))
                except ValueError as error:
                    raise Incomplete(f"{path.relative_to(attempt)}: {error}") from error
            reports[(scale, case)] = runs
    return reports


def metric(report, *keys):
    value = report
    for key in keys:
        if not isinstance(value, dict) or key not in value:
            raise Incomplete(f"report lacks {'.'.join(keys)}")
        value = value[key]
    return value


def close(value, expected, tolerance):
    return isinstance(value, (int, float)) and abs(value - expected) <= tolerance


def check_run(report, scale, projects):
    """Raises unless the report is a run of this case under the reference conditions."""
    _, logical = SCALES[scale]
    config = metric(report, "config")
    expected = {"home": True, "recent": RECENT, "projects": projects, "runs": RUNS,
                "designs_per_project": DESIGNS, "entries_per_project": ENTRIES,
                "window_logical": logical}
    for key, value in expected.items():
        if metric(config, key) != value:
            raise Incomplete(f"config.{key} is {config[key]}, expected {value}")
    if not metric(config, "preview_primitives") > 0:
        raise Incomplete("the recent designs have no previews")
    if metric(report, "environment", "os") != "linux":
        raise Incomplete("not run on Linux")
    check_windows(report, scale, RUNS)


def check_windows(report, scale, runs):
    """Raises unless every run drew its first frame, and the next, as the reference setup does."""
    factor, logical = SCALES[scale]
    windows = metric(report, "windows")
    if len(windows) != runs:
        raise Incomplete(f"{len(windows)} windows described, expected {runs}")
    for window in windows:
        frames = (metric(window, "first_frame"), window)
        if not (metric(window, "present_confirmed") is True
                and all(drawn_as_planned(frame, factor, logical) for frame in frames)
                and metric(window, "gpu", "is_software_emulated") is False
                and GPU in metric(window, "gpu", "device_name")
                and DRIVER in metric(window, "gpu", "driver_name")):
            raise Incomplete(f"a window ran under other conditions: {json.dumps(window)}")


def drawn_as_planned(frame, factor, logical):
    viewport = metric(frame, "viewport_logical")
    return (metric(frame, "fullscreen") is True
            and close(metric(frame, "scale_factor"), factor, 1e-3)
            and len(viewport) == 2
            and all(close(a, b, 0.5) for a, b in zip(viewport, logical)))


def run_median(report):
    samples = metric(report, "samples_ms")
    if len(samples) != RUNS or not all(
            isinstance(s, (int, float)) and math.isfinite(s) and s > 0 for s in samples):
        raise Incomplete(f"samples_ms is not {RUNS} times: {samples}")
    median = statistics.median(samples)
    if not close(metric(report, "metrics", "start_ms", "median"), median, 0.002):
        raise Incomplete(f"the reported median is not that of the samples ({median})")
    return median


def evaluate(reports):
    """Returns (lines, passed)."""
    lines, passed = [], True
    for scale in SCALES:
        lines.append(f"== {scale}")
        medians = {}
        for case, projects in CASES.items():
            runs = reports[(scale, case)]
            for rep, report in enumerate(runs, 1):
                try:
                    check_run(report, scale, projects)
                    run_median(report)
                except MALFORMED as error:
                    raise Incomplete(f"{scale}/rep{rep:02d}-{case}: {error}") from error
            values = [run_median(r) for r in runs]
            medians[case] = statistics.median(values)
            ok = medians[case] < UB1_HOME_MS
            passed = passed and ok
            lines.append(f"{'PASS' if ok else 'FAIL'}  UB1 {case} interactive < "
                         f"{UB1_HOME_MS:.0f} ms: median {medians[case]:.3f} "
                         f"(range {min(values):.3f}-{max(values):.3f})")
        added = medians["start-home-projects"] - medians["start-home"]
        lines.append(f"INFO  saved projects add {added:+.3f} ms (no budget)")
    return lines, passed


def main(argv):
    if len(argv) == 4 and argv[1] == "--probe" and argv[2] in SCALES:
        try:
            check_windows(json.loads(Path(argv[3]).read_text()), argv[2], 1)
        except MALFORMED as error:
            print(f"INCOMPLETE  {error}")
            return 2
        return 0
    if len(argv) != 2:
        print(__doc__.strip().splitlines()[2], file=sys.stderr)
        return 2
    try:
        lines, passed = evaluate(load(Path(argv[1])))
    except Incomplete as error:
        print(f"INCOMPLETE  {error}")
        return 2
    print("\n".join(lines))
    print("U9.5 UB1:", "PASS" if passed else "FAIL")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
