#!/usr/bin/env python3
"""Compare complete U5.6 reference campaigns for the canvas §10 GPUI upgrade gate.

Run both frozen campaigns on Orion first. This compares every reported p99 metric;
it does not replace their budget verdicts, hardware review or Windows goldens.
"""
import json
import math
import runpy
import statistics
import sys
from pathlib import Path

SCHEMA = runpy.run_path(str(Path(__file__).resolve().parents[1] / "U5.6/summarize.py"))
CASES = SCHEMA["CASES"]
REPS = 10
LIMIT = 1.10


class Incomplete(ValueError):
    pass


def p99_metrics(value, prefix=""):
    found = {}
    if isinstance(value, dict):
        for key, item in value.items():
            name = f"{prefix}.{key}" if prefix else key
            if key == "p99":
                if isinstance(item, bool) or not isinstance(item, (int, float)) or not math.isfinite(item) or item < 0:
                    raise Incomplete(f"invalid p99: {name} = {item!r}")
                found[name] = item
            elif isinstance(item, dict):
                found.update(p99_metrics(item, name))
    return found


def load(folder):
    expected = [f"s{scale}/rep{rep:02d}-{CASES[(rep - 1 + slot) % len(CASES)]}"
                for scale in (100, 125) for rep in range(1, REPS + 1) for slot in range(len(CASES))]
    try:
        status = (folder / "status.txt").read_text().strip()
        if status not in ("PASS", "FAIL"):
            raise Incomplete(f"{folder}: U5.6 campaign is incomplete")
        for name in ("planned-order.txt", "order.txt"):
            if (folder / name).read_text().splitlines() != expected:
                raise Incomplete(f"{folder}: incomplete or changed {name}")
        reports = {}
        for tag in expected:
            report = json.loads((folder / f"{tag}.json").read_text())
            if report.get("warnings") or report.get("frames", {}).get("unmeasured", 0):
                raise Incomplete(f"{folder}/{tag}: warnings or unmeasured frames")
            reports[tag] = p99_metrics(report.get("metrics", {}))
        return reports, status
    except (OSError, json.JSONDecodeError) as error:
        raise Incomplete(str(error)) from error


def compare(base, candidate):
    (before, base_status), (after, candidate_status) = load(base), load(candidate)
    for tag in before:
        if before[tag].keys() != after[tag].keys():
            raise Incomplete(f"{tag}: metric schema changed")
    comparisons = []
    for scale in (100, 125):
        for case in CASES:
            tags = [f"s{scale}/rep{rep:02d}-{case}" for rep in range(1, REPS + 1)]
            keys = before[tags[0]].keys()
            if any(before[tag].keys() != keys for tag in tags):
                raise Incomplete(f"s{scale}/{case}: metric schema changed between repetitions")
            for key in sorted(keys):
                a, b = ([reports[tag][key] for tag in tags] for reports in (before, after))
                old, new = statistics.median(a), statistics.median(b)
                comparisons.append({"scale": scale, "case": case, "metric": key,
                    "base": {"median": old, "range": [min(a), max(a)]},
                    "candidate": {"median": new, "range": [min(b), max(b)]},
                    "within_10_percent": new <= old * LIMIT})
    if not comparisons:
        raise Incomplete("no p99 metrics found")
    return {"scope": "p99 comparison only; reference conditions and Windows goldens require review",
            "base_budget_status": base_status, "candidate_budget_status": candidate_status,
            "passed": base_status == candidate_status == "PASS" and all(row["within_10_percent"] for row in comparisons),
            "comparisons": comparisons}


def main():
    if len(sys.argv) != 3:
        print("usage: compare.py BASE_U56_ATTEMPT CANDIDATE_U56_ATTEMPT", file=sys.stderr)
        return 2
    try:
        result = compare(Path(sys.argv[1]), Path(sys.argv[2]))
    except Incomplete as error:
        print(f"INCOMPLETE: {error}", file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2, allow_nan=False))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
