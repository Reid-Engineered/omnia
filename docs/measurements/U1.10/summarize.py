#!/usr/bin/env python3
"""Summarise a U1.10 campaign (Milestone U1 gate) and print one verdict per budget and scale.

Usage: python3 -B summarize.py ATTEMPT_DIR

Reads ATTEMPT_DIR/s{100,125}/repNN-<case>.json written by run.sh and applies ui-plan.md's
UB1-UB5 pass rules under canvas-plan.md section 2.1 (the gate reads the median over the ten
repetitions of each run's statistic and reports the range). Exit 0 when every budget passes
at both scales, 1 on any miss, 2 when the campaign is incomplete or a report is malformed.
"""

import json
import statistics
import sys
from pathlib import Path

CASES = [
    "start", "start-shell", "menus", "panels", "chrome-hover",
    "resize", "idle-shell", "pan-shell", "zoom-shell",
]
SCALES = ["s100", "s125"]
REPS = 10

UB1_START_MS = 400.0   # B1: interactive empty sheet within 400 ms
UB1_SHELL_SHARE_MS = 80.0


class Incomplete(Exception):
    pass


def load(attempt: Path):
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
                except json.JSONDecodeError as error:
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


def spread(values):
    return f"median {statistics.median(values):.3f} (range {min(values):.3f}-{max(values):.3f})"


def common_problems(case, runs):
    """Warnings and unmeasured frames make a run unusable for a verdict (section 2.1)."""
    problems = []
    for index, report in enumerate(runs, 1):
        for warning in report.get("warnings", []):
            problems.append(f"{case} rep{index:02d}: warning: {warning}")
        unmeasured = report.get("frames", {}).get("unmeasured", 0)
        if unmeasured:
            problems.append(f"{case} rep{index:02d}: {unmeasured} unmeasured frames")
    return problems


def evaluate(reports):
    """Returns (lines, passed)."""
    lines = []
    passed = True

    def verdict(ok, text):
        nonlocal passed
        passed = passed and ok
        lines.append(f"{'PASS' if ok else 'FAIL'}  {text}")

    for scale in SCALES:
        lines.append(f"== {scale}")
        for case in CASES:
            for problem in common_problems(case, reports[(scale, case)]):
                verdict(False, problem)

        plain = [metric(r, "metrics", "start_ms", "median") for r in reports[(scale, "start")]]
        shell = [metric(r, "metrics", "start_ms", "median") for r in reports[(scale, "start-shell")]]
        plain_median = statistics.median(plain)
        shell_median = statistics.median(shell)
        verdict(shell_median < UB1_START_MS,
                f"UB1 start --shell < {UB1_START_MS:.0f} ms: {spread(shell)}")
        verdict(plain_median < UB1_START_MS,
                f"UB1 start < {UB1_START_MS:.0f} ms: {spread(plain)}")
        share = shell_median - plain_median
        verdict(share <= UB1_SHELL_SHARE_MS,
                f"UB1 shell share <= {UB1_SHELL_SHARE_MS:.0f} ms: {share:.3f} ms")

        for case in ("menus", "panels"):
            runs = reports[(scale, case)]
            p99s = [metric(r, "metrics", "dirty_to_present_ms", "p99") for r in runs]
            refresh = [metric(r, "details", "refresh_interval_ms") for r in runs]
            if any(value is None for value in refresh):
                raise Incomplete(f"{scale} {case}: refresh interval unknown")
            limit = max(refresh)
            verdict(statistics.median(p99s) <= limit,
                    f"UB2 {case} dirty-to-present p99 <= {limit:.3f} ms: {spread(p99s)}")
        menus_paints = [metric(r, "metrics", "shell_sheet_paints") for r in reports[(scale, "menus")]]
        verdict(max(menus_paints) == 0,
                f"UB3 menus shell-caused sheet paints 0: max {max(menus_paints)}")

        hover = reports[(scale, "chrome-hover")]
        shell_paints = [metric(r, "metrics", "shell_sheet_paints") for r in hover]
        verdict(max(shell_paints) == 0,
                f"UB3 chrome-hover shell-caused sheet paints 0: max {max(shell_paints)}")
        bounded = all(metric(r, "metrics", "modality_paints")
                      <= metric(r, "details", "modality_switches") for r in hover)
        verdict(bounded, "UB3 chrome-hover modality paints <= modality switches (UQ15)")
        per_frame = [metric(r, "metrics", "max_sheet_paints_per_frame")
                     for r in reports[(scale, "resize")]]
        verdict(max(per_frame) <= 1,
                f"UB3 resize sheet paints per frame <= 1: max {max(per_frame)}")

        idle = reports[(scale, "idle-shell")]
        frames = [metric(r, "metrics", "frames") for r in idle]
        renders = [metric(r, "metrics", "renders") for r in idle]
        verdict(max(frames) == 0 and max(renders) == 0,
                f"UB4 idle --shell 0 frames, 0 renders: max frames {max(frames)}, "
                f"max renders {max(renders)}")

        for case in ("pan-shell", "zoom-shell"):
            ours = [metric(r, "metrics", "allocs_per_frame", "ours", "max")
                    for r in reports[(scale, case)]]
            verdict(max(ours) == 0,
                    f"UB5 {case} allocs_per_frame.ours == 0: max {max(ours)}")
    return lines, passed


def main(argv):
    if len(argv) != 2:
        print(__doc__.strip().splitlines()[2], file=sys.stderr)
        return 2
    attempt = Path(argv[1])
    try:
        lines, passed = evaluate(load(attempt))
    except Incomplete as error:
        print(f"INCOMPLETE  {error}")
        return 2
    print("\n".join(lines))
    print("U1.10 gate:", "PASS" if passed else "FAIL")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
