#!/usr/bin/env python3
"""Summarise a U5.5 campaign (full-shell animated InstrumentStub inside U4.1's FloatingFrame)
and print one verdict per check and scale.

Usage: python3 -B summarize.py ATTEMPT_DIR

Reads ATTEMPT_DIR/u55-{app,bench}-tests.txt and
ATTEMPT_DIR/s{100,125}/repNN-instrument-anim.json written by run.sh and applies T7.3 / U5.5 /
B4 / B5 / B8 / B9 / B10 / INV11 / UB3 / UB4 / UINV2 pass rules under canvas-plan.md section 2.1
(the gate reads the median over the ten repetitions of each run's statistic and reports the range).
Exit 0 when every check passes at both scales, 1 on any miss, 2 when the campaign is incomplete
or a report is malformed.
"""

import json
import re
import statistics
import sys
from pathlib import Path

CASES = ["instrument-anim"]
SCALES = ["s100", "s125"]
REPS = 10

TARGET_FRAME_P99_MS = 16.0  # T7.3 / U5.5: frame_ms.p99 < 16.0 ms at 60 Hz
B5_MAX_MS = 50.0            # B5: worst frame <= 50.0 ms
B9_MAX_MB = 300.0           # B9: private memory < 300 MB
FRAMES_EXPECTED = 600
HZ_EXPECTED = 60
STRIDE_EXPECTED = 1
MIN_APP_TESTS = 2           # u5_5_frame_hosts_animated_stub_with_theme_and_lifecycle + full shell
MIN_BENCH_TESTS = 4         # 2 unit + 2 headless driver tests in instrument_anim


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


def evaluate(reports, attempt: Path):
    """Returns (lines, passed)."""
    lines = []
    passed = True

    def verdict(ok, text):
        nonlocal passed
        passed = passed and ok
        lines.append(f"{'PASS' if ok else 'FAIL'}  {text}")

    ok, text = libtest_check(attempt, "u55-app-tests.txt",
                             "U5.5 app headless tests (omnia-app u5_5_*)", MIN_APP_TESTS)
    verdict(ok, text)
    ok, text = libtest_check(attempt, "u55-bench-tests.txt",
                             "U5.5 bench tests (omnia-bench instrument_anim)", MIN_BENCH_TESTS)
    verdict(ok, text)

    for scale in SCALES:
        lines.append(f"== {scale}")
        runs = reports[(scale, "instrument-anim")]
        for problem in common_problems("instrument-anim", runs):
            verdict(False, problem)

        # Cadence & exercise check.
        cadence_ok = all(
            metric(r, "frames", "drawn") == FRAMES_EXPECTED
            and metric(r, "instrument", "hz") == HZ_EXPECTED
            and metric(r, "instrument", "stride") == STRIDE_EXPECTED
            and metric(r, "instrument", "ticks") >= FRAMES_EXPECTED
            and metric(r, "instrument", "paints") >= FRAMES_EXPECTED
            and metric(r, "instrument", "renders") >= FRAMES_EXPECTED
            and metric(r, "instrument", "layer_renders") >= FRAMES_EXPECTED
            for r in runs
        )
        verdict(cadence_ok,
                f"U5.5 cadence 60 Hz (stride {STRIDE_EXPECTED}, >= {FRAMES_EXPECTED} "
                f"draws/ticks/paints/renders/layer_renders)")

        # T7.3 / U5.5 frame p99 < 16.0 ms.
        frame_p99 = [metric(r, "metrics", "frame_ms", "p99") for r in runs]
        verdict(statistics.median(frame_p99) < TARGET_FRAME_P99_MS,
                f"T7.3/U5.5 frame_ms p99 < {TARGET_FRAME_P99_MS:.1f} ms: {spread(frame_p99)}")

        # Dirty-to-present and missed refreshes.
        dtp = [metric(r, "metrics", "dirty_to_present_ms", "p99") for r in runs]
        refresh = [metric(r, "details", "refresh_interval_ms") for r in runs]
        if any(value is None for value in refresh):
            raise Incomplete(f"{scale} instrument-anim: refresh interval unknown")
        limit = max(refresh)
        verdict(statistics.median(dtp) <= limit,
                f"U5.5 dirty-to-present p99 <= {limit:.3f} ms: {spread(dtp)}")

        over_2_5 = [metric(r, "metrics", "present_intervals_over_2_5_refreshes") for r in runs]
        verdict(max(over_2_5) == 0,
                f"B4 present intervals > 2.5R == 0: max {max(over_2_5)} "
                f"({sum(1 for v in over_2_5 if v == 0)}/{REPS} reps clean)")
        missed = [metric(r, "metrics", "missed_refreshes") for r in runs]
        lines.append(f"INFO  {scale} missed refreshes (> 1.5R): max {max(missed)}, "
                     f"total {sum(missed)} across {REPS} reps")

        # B5 worst frame <= 50.0 ms.
        max_frame = [metric(r, "metrics", "max_frame_ms") for r in runs]
        verdict(max(max_frame) <= B5_MAX_MS,
                f"B5 worst frame <= {B5_MAX_MS:.1f} ms: max {max(max_frame):.3f} ms")

        # INV11 / UB3: sheet_paints == 0 and overlay_paints == 0.
        sheet_paints = [metric(r, "metrics", "sheet_paints") for r in runs]
        overlay_paints = [metric(r, "metrics", "overlay_paints") for r in runs]
        verdict(max(sheet_paints) == 0 and max(overlay_paints) == 0,
                f"INV11/UB3 sheet_paints == 0 and overlay_paints == 0: "
                f"max sheet {max(sheet_paints)}, max overlay {max(overlay_paints)}")

        # UG19 / UINV2: 0 sibling chrome renders.
        sibling = [metric(r, "metrics", "sibling_chrome_renders") for r in runs]
        verdict(max(sibling) == 0,
                f"UG19/UINV2 sibling chrome renders == 0: max {max(sibling)}")

        # B10 / Q5: 0 warm `ours` allocations per frame.
        ours = [metric(r, "metrics", "allocs_per_frame", "ours", "max") for r in runs]
        verdict(max(ours) == 0,
                f"B10/Q5 warm allocs_per_frame.ours == 0: max {max(ours):g}")

        # B9: private memory < 300 MB.
        memory = [metric(r, "metrics", "memory_mb") for r in runs]
        verdict(max(memory) < B9_MAX_MB,
                f"B9 private memory < {B9_MAX_MB:.0f} MB: {spread(memory)}")

        # B8 / UB4: 0 frames, 0 renders, 0 open frames, and stub dropped after closing.
        post_ok = all(
            metric(r, "post_close", "frames") == 0
            and metric(r, "post_close", "renders") == 0
            and metric(r, "post_close", "layer_renders") == 0
            and metric(r, "post_close", "open_count") == 0
            and metric(r, "post_close", "frame_open") is False
            and metric(r, "post_close", "stub_alive") is False
            for r in runs
        )
        max_post_frames = max(metric(r, "post_close", "frames") for r in runs)
        max_post_renders = max(metric(r, "post_close", "renders") for r in runs)
        verdict(post_ok,
                f"B8/UB4 post-close idle 0 frames / 0 renders / stub dropped: "
                f"max frames {max_post_frames}, max renders {max_post_renders}")

    return lines, passed


def main(argv):
    if len(argv) != 2:
        print(__doc__.strip().splitlines()[3], file=sys.stderr)
        return 2
    attempt = Path(argv[1])
    try:
        lines, passed = evaluate(load(attempt), attempt)
    except Incomplete as error:
        print(f"INCOMPLETE  {error}")
        return 2
    print("\n".join(lines))
    print("U5.5 gate:", "PASS" if passed else "FAIL")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
