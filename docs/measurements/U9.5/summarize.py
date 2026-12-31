#!/usr/bin/env python3
"""Summarise a U9.5 campaign (UB1, Home with saved projects) and print one verdict per check.

Usage: python3 -B summarize.py ATTEMPT_DIR

Reads ATTEMPT_DIR/s{100,125}/repNN-<case>.json written by run.sh and applies ui-plan.md's UB1 rule
for Home under canvas-plan.md section 2.1 (the gate reads the median over the ten repetitions of
each run's median and reports the range). Exit 0 when every check passes at both scales, 1 on any
miss, 2 when the campaign is incomplete or a report is malformed.
"""

import json
import statistics
import sys
from pathlib import Path

CASES = {"start-home": 0, "start-home-projects": 3}  # saved projects
SCALES = ["s100", "s125"]
REPS = 10
RUNS = 5
RECENT = 20
DESIGNS, ENTRIES = 2_000, 20_000  # UK19, in each saved project
UB1_HOME_MS = 400.0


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


def ran_as_planned(report, projects):
    config = metric(report, "config")
    return (metric(config, "home") is True
            and metric(config, "recent") == RECENT
            and metric(config, "preview_primitives") > 0
            and metric(config, "projects") == projects
            and metric(config, "designs_per_project") == DESIGNS
            and metric(config, "entries_per_project") == ENTRIES
            and len(metric(report, "samples_ms")) == RUNS)


def evaluate(reports):
    """Returns (lines, passed)."""
    lines, passed = [], True
    for scale in SCALES:
        lines.append(f"== {scale}")
        medians = {}
        for case, projects in CASES.items():
            runs = reports[(scale, case)]
            values = [metric(r, "metrics", "start_ms", "median") for r in runs]
            medians[case] = statistics.median(values)
            for ok, text in (
                (all(ran_as_planned(r, projects) for r in runs),
                 f"{case} ran with {RECENT} recent entries and {projects} saved projects"),
                (medians[case] < UB1_HOME_MS,
                 f"UB1 {case} interactive < {UB1_HOME_MS:.0f} ms: median {medians[case]:.3f} "
                 f"(range {min(values):.3f}-{max(values):.3f})"),
            ):
                passed = passed and ok
                lines.append(f"{'PASS' if ok else 'FAIL'}  {text}")
        added = medians["start-home-projects"] - medians["start-home"]
        lines.append(f"INFO  saved projects add {added:+.3f} ms (no budget)")
    return lines, passed


def main(argv):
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
