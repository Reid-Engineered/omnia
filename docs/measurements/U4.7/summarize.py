#!/usr/bin/env python3
"""Summarise a U4.7 campaign (Milestone U4 gate) and print one verdict per budget and scale.

Usage: python3 -B summarize.py ATTEMPT_DIR

Reads ATTEMPT_DIR/{utc,focus,scale}-tests.txt and ATTEMPT_DIR/s{100,125}/repNN-<case>.json
written by run.sh and applies ui-plan.md's UB2 (popovers, dialogs), UB3 (instrument-drag,
resize), UINV12 and UTC-scale pass rules under canvas-plan.md section 2.1 (the gate reads the
median over the ten repetitions of each run's statistic and reports the range).
Exit 0 when every check passes at both scales, 1 on any miss, 2 when the campaign is incomplete
or a report is malformed.
"""

import json
import re
import statistics
import sys
from pathlib import Path

CASES = ["popovers", "dialogs", "instrument-drag", "resize"]
SCALES = ["s100", "s125"]
REPS = 10

B3_FRAME_P99_MS = 16.7  # B3: p99 frame time < 16.7 ms, the frame budget UB2 names
DRAG_PX = 200.0         # UTC-instrument: drag 200 px (over 30 frames)
MIN_UTC_TESTS = 13      # utc_instrument (1) and utc_small (12) lib tests in omnia-app
MIN_FOCUS_TESTS = 11    # tests/focus.rs: UINV12 and the U4.5 focus tests
MIN_SCALE_TESTS = 3     # tests/scale.rs headless UTC-scale checks (the window half is Windows-only)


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


def read_log(attempt: Path, name: str) -> str:
    path = attempt / name
    if not path.is_file():
        raise Incomplete(f"missing {name}")
    return path.read_text()


def libtest_check(attempt: Path, name: str, label: str, minimum: int):
    """A libtest log (`test result: ok. N passed; 0 failed`)."""
    match = re.search(r"test result: (\w+)\. (\d+) passed; (\d+) failed", read_log(attempt, name))
    if not match:
        raise Incomplete(f"{name} has no test result line")
    status, passed, failed = match.group(1), int(match.group(2)), int(match.group(3))
    ok = status == "ok" and failed == 0 and passed >= minimum
    return ok, (f"{label}: {passed} passed, {failed} failed "
                f"(need >= {minimum} passed, 0 failed)")


def scale_check(attempt: Path):
    """tests/scale.rs has no libtest harness: it prints one `test NAME ... ok` line per check."""
    text = read_log(attempt, "scale-tests.txt")
    oks = re.findall(r"^test (\S+) \.\.\. ok", text, re.MULTILINE)
    bad = re.findall(r"^test (\S+) \.\.\. (?!ok|skipped)", text, re.MULTILINE)
    skipped = re.findall(r"^test (\S+) \.\.\. skipped", text, re.MULTILINE)
    if not oks and not bad:
        raise Incomplete("scale-tests.txt has no test lines")
    ok = len(oks) >= MIN_SCALE_TESTS and not bad
    return ok, (f"UTC-scale (tests/scale.rs): {len(oks)} ok, {len(bad)} failed, "
                f"{len(skipped)} skipped (need >= {MIN_SCALE_TESTS} ok, 0 failed; the window "
                f"half is skipped where render_to_image is unsupported, as on Linux)")


def evaluate(reports, attempt: Path):
    """Returns (lines, passed)."""
    lines = []
    passed = True

    def verdict(ok, text):
        nonlocal passed
        passed = passed and ok
        lines.append(f"{'PASS' if ok else 'FAIL'}  {text}")

    ok, text = libtest_check(attempt, "utc-tests.txt", "UTC-instrument and UTC-small lib tests",
                             MIN_UTC_TESTS)
    verdict(ok, text)
    ok, text = libtest_check(attempt, "focus-tests.txt",
                             "UINV12 focus tests (tests/focus.rs)", MIN_FOCUS_TESTS)
    verdict(ok, text)
    ok, text = scale_check(attempt)
    verdict(ok, text)

    for scale in SCALES:
        lines.append(f"== {scale}")
        for case in CASES:
            for problem in common_problems(case, reports[(scale, case)]):
                verdict(False, problem)

        # UB2: popovers and dialogs are drawn in the next frame, and the frame p99 stays within
        # B3, with the 1k sheet open.
        for case in ("popovers", "dialogs"):
            runs = reports[(scale, case)]
            dtp = [metric(r, "metrics", "dirty_to_present_ms", "p99") for r in runs]
            refresh = [metric(r, "details", "refresh_interval_ms") for r in runs]
            if any(value is None for value in refresh):
                raise Incomplete(f"{scale} {case}: refresh interval unknown")
            limit = max(refresh)
            verdict(statistics.median(dtp) <= limit,
                    f"UB2 {case} dirty-to-present p99 <= {limit:.3f} ms: {spread(dtp)}")
            frame = [metric(r, "metrics", "frame_ms", "p99") for r in runs]
            verdict(statistics.median(frame) < B3_FRAME_P99_MS,
                    f"UB2 {case} frame p99 < {B3_FRAME_P99_MS} ms (B3): {spread(frame)}")
            # Informational: a dialog moves focus, which repaints the sheet (UQ14 allows it).
            paints = [metric(r, "metrics", "shell_sheet_paints") for r in runs]
            lines.append(f"INFO  {case} shell-caused sheet paints per run: max {max(paints)} "
                         f"over {metric(runs[0], 'config', 'iterations')} steps")

        # UB3: an instrument-frame move leaves the sheet paint count at 0.
        drag = reports[(scale, "instrument-drag")]
        shell_paints = [metric(r, "metrics", "shell_sheet_paints") for r in drag]
        verdict(max(shell_paints) == 0,
                f"UB3 instrument-drag shell-caused sheet paints 0: max {max(shell_paints)}")
        bounded = all(metric(r, "metrics", "modality_paints")
                      <= metric(r, "details", "modality_switches") for r in drag)
        verdict(bounded, "UB3 instrument-drag modality paints <= modality switches (UQ15)")
        travel = [metric(r, "details", "frame_x", "travel") for r in drag]
        verdict(min(travel) >= DRAG_PX - 1.0,
                f"UTC-instrument the dragged frame moved {DRAG_PX:.0f} px in every rep: "
                f"min travel {min(travel):.1f}")
        dtp = [metric(r, "metrics", "dirty_to_present_ms", "p99") for r in drag]
        lines.append(f"INFO  instrument-drag dirty-to-present p99: {spread(dtp)}")

        # UB3: a panel or splitter resize paints the sheet at most once per frame.
        per_frame = [metric(r, "metrics", "max_sheet_paints_per_frame")
                     for r in reports[(scale, "resize")]]
        verdict(max(per_frame) <= 1,
                f"UB3 resize sheet paints per frame <= 1: max {max(per_frame)}")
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
    print("U4.7 gate:", "PASS" if passed else "FAIL")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
