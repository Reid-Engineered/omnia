#!/usr/bin/env python3
"""Summarise a U3.8 campaign (Milestone U3 gate) and print one verdict per budget and scale.

Usage: python3 -B summarize.py ATTEMPT_DIR

Reads ATTEMPT_DIR/uinv-tests.txt and ATTEMPT_DIR/s{100,125}/repNN-<case>.json written by run.sh
and applies ui-plan.md's UB1 (Home) and UB7 pass rules under canvas-plan.md section 2.1 (the
gate reads the median over the ten repetitions of each run's statistic and reports the range).
Exit 0 when every check passes at both scales, 1 on any miss, 2 when the campaign is incomplete
or a report is malformed.
"""

import json
import re
import statistics
import sys
from pathlib import Path

CASES = ["start-home", "theme-1k", "theme-10k"]
SCALES = ["s100", "s125"]
REPS = 10
RECENT = 20
SWITCHES = 20           # 600 measured frames / 30 frames per switch

UB1_HOME_MS = 400.0     # Home with 20 recent entries is interactive in < 400 ms
UB7_1K_REFRESHES = 2.0  # no present interval over 2 refresh intervals around a switch at 1k
UB7_10K_REFRESHES = 2.5  # B4's limit at 10k
MIN_UINV_TESTS = 8      # 5 uinv11_* and 3 uinv1_* tests in omnia-app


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


def uinv_lines(attempt: Path):
    """Returns (lines, passed) for the UINV11 and UINV1 test log."""
    path = attempt / "uinv-tests.txt"
    if not path.is_file():
        raise Incomplete("missing uinv-tests.txt")
    text = path.read_text()
    match = re.search(r"test result: (\w+)\. (\d+) passed; (\d+) failed", text)
    if not match:
        raise Incomplete("uinv-tests.txt has no test result line")
    status, passed_n, failed_n = match.group(1), int(match.group(2)), int(match.group(3))
    ok = status == "ok" and failed_n == 0 and passed_n >= MIN_UINV_TESTS
    return [f"{'PASS' if ok else 'FAIL'}  UINV11/UINV1 tests: {passed_n} passed, "
            f"{failed_n} failed (need >= {MIN_UINV_TESTS} passed, 0 failed)"], ok


def evaluate(reports, attempt: Path):
    """Returns (lines, passed)."""
    lines, passed = uinv_lines(attempt)

    def verdict(ok, text):
        nonlocal passed
        passed = passed and ok
        lines.append(f"{'PASS' if ok else 'FAIL'}  {text}")

    for scale in SCALES:
        lines.append(f"== {scale}")
        for case in CASES:
            for problem in common_problems(case, reports[(scale, case)]):
                verdict(False, problem)

        home = reports[(scale, "start-home")]
        shaped = all(metric(r, "config", "home") is True
                     and metric(r, "config", "recent") == RECENT
                     and metric(r, "config", "preview_primitives") > 0 for r in home)
        verdict(shaped, f"UB1 start --home ran with {RECENT} recent entries and card previews")
        medians = [metric(r, "metrics", "start_ms", "median") for r in home]
        verdict(statistics.median(medians) < UB1_HOME_MS,
                f"UB1 Home with {RECENT} recent entries interactive < {UB1_HOME_MS:.0f} ms: "
                f"{spread(medians)}")

        for case, limit, key in (
            ("theme-1k", UB7_1K_REFRESHES, "present_intervals_over_2_refreshes"),
            ("theme-10k", UB7_10K_REFRESHES, "present_intervals_over_2_5_refreshes"),
        ):
            runs = reports[(scale, case)]
            switches = [metric(r, "metrics", "theme_switches") for r in runs]
            windows = [metric(r, "metrics", "switch_windows") for r in runs]
            verdict(min(switches) == SWITCHES and min(windows) == SWITCHES,
                    f"UB7 {case} measured {SWITCHES} switch windows in every rep")
            over = [metric(r, "metrics", key) for r in runs]
            worst = [metric(r, "metrics", "switch_max_present_interval_refreshes") for r in runs]
            verdict(max(over) == 0,
                    f"UB7 {case} present intervals over {limit} refreshes in the 10 frames "
                    f"around a switch: 0 in every rep: max count {max(over)}; worst interval "
                    f"in refreshes {spread(worst)}")
            mismatches = [metric(r, "metrics", "theme_mismatches") for r in runs]
            verdict(max(mismatches) == 0,
                    f"UTC-theme {case} every switch left the expected theme: "
                    f"max mismatches {max(mismatches)}")
            paints = [metric(r, "metrics", "sheet_paints_per_switch") for r in runs]
            verdict(all(p["min"] == 1 and p["max"] == 1 for p in paints),
                    f"UTC-theme {case} each switch repaints the open sheet once: "
                    f"min {min(p['min'] for p in paints)}, max {max(p['max'] for p in paints)}")
    return lines, passed


def main(argv):
    if len(argv) != 2:
        print(__doc__.strip().splitlines()[2], file=sys.stderr)
        return 2
    attempt = Path(argv[1])
    try:
        lines, passed = evaluate(load(attempt), attempt)
    except Incomplete as error:
        print(f"INCOMPLETE  {error}")
        return 2
    print("\n".join(lines))
    print("U3.8 gate:", "PASS" if passed else "FAIL")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
