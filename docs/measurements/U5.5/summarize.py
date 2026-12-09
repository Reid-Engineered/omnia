#!/usr/bin/env python3
"""Summarise a U5.5 campaign (full-shell animated InstrumentStub inside U4.1's FloatingFrame:
stationary 1k isolation plus 10k sheet pan with live animated instrument)
and print one verdict per check and scale.

Usage: python3 -B summarize.py ATTEMPT_DIR

Reads ATTEMPT_DIR/u55-{app,bench}-tests.txt and
ATTEMPT_DIR/s{100,125}/repNN-{instrument-anim,pan-10k-inst60}.json written by run.sh and applies
T7.3 / U5.5 / B4 / B5 / B8 / B9 / B10 / INV11 / UB3 / UB4 / UINV2 pass rules plus strict
canvas-plan.md section 2.1 Orion reference-environment verification
(the gate reads the median over the ten repetitions of each run's statistic and reports the range).
Exit 0 when every check passes at both scales, 1 on any miss, 2 when the campaign is incomplete
or a report is malformed.
"""

import json
import math
import re
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "T1.6"))
from attribute import attribute, describe  # noqa: E402

CASES = ["instrument-anim", "pan-10k-inst60"]
SCALES = ["s100", "s125"]
SCALE_SPECS = {
    "s100": (1.0, [1920.0, 1080.0]),
    "s125": (1.25, [1536.0, 864.0]),
}
REPS = 10

TARGET_FRAME_P99_MS = 16.0  # T7.3 / U5.5: frame_ms.p99 < 16.0 ms at 60 Hz
B5_MAX_MS = 50.0            # B5: worst frame <= 50.0 ms
B9_MAX_MB = 300.0           # B9: private memory < 300 MB
FRAMES_EXPECTED = 600
HZ_EXPECTED = 60
STRIDE_EXPECTED = 1
MIN_PAN_SHEET_PAINTS = 300
MIN_PAN_READOUT_RENDERS = 300
DEVICE_VIEWPORT_EXPECTED = [1920.0, 1080.0]
REFRESH_HZ_MIN = 59.0
REFRESH_HZ_MAX = 61.0
REFRESH_MS_MIN = 1000.0 / REFRESH_HZ_MAX
REFRESH_MS_MAX = 1000.0 / REFRESH_HZ_MIN
MIN_APP_TESTS = 2           # u5_5_frame_hosts_animated_stub_with_theme_and_lifecycle + full shell
MIN_BENCH_TESTS = 7         # 4 unit + 3 headless driver tests in instrument_anim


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


def common_problems(scale, case, runs):
    """Warnings and unmeasured frames make a run unusable for a verdict (section 2.1)."""
    problems = []
    for index, report in enumerate(runs, 1):
        for warning in report.get("warnings", []):
            problems.append(f"{scale} {case} rep{index:02d}: warning: {warning}")
        unmeasured = metric(report, "frames", "unmeasured")
        if unmeasured:
            problems.append(f"{scale} {case} rep{index:02d}: {unmeasured} unmeasured frames")
    return problems


def env_and_config_problems(scale, case, expected_scale, expected_logical, runs):
    """Verify every report recorded the Orion reference environment and expected workload."""
    problems = []
    for index, report in enumerate(runs, 1):
        tag = f"{scale} {case} rep{index:02d}"
        if report.get("schema", 1) != 1:
            problems.append(f"{tag}: unexpected schema {report.get('schema')!r}")

        env = metric(report, "environment")
        if not isinstance(env, dict):
            raise Incomplete(f"{tag}: environment must be an object")

        os_name = metric(env, "os")
        if os_name != "linux":
            problems.append(f"{tag}: environment.os={os_name!r} (expected 'linux')")

        fullscreen = metric(env, "fullscreen")
        if fullscreen is not True:
            problems.append(f"{tag}: environment.fullscreen={fullscreen!r} (expected True)")

        scale_factor = metric(env, "scale_factor")
        if not isinstance(scale_factor, (int, float)) or not math.isfinite(scale_factor):
            raise Incomplete(f"{tag}: invalid environment.scale_factor {scale_factor!r}")
        if abs(float(scale_factor) - expected_scale) >= 1e-4:
            problems.append(
                f"{tag}: environment.scale_factor={scale_factor!r} (expected {expected_scale})"
            )

        viewport_device = metric(env, "viewport_device")
        if viewport_device != DEVICE_VIEWPORT_EXPECTED:
            problems.append(
                f"{tag}: environment.viewport_device={viewport_device!r} "
                f"(expected {DEVICE_VIEWPORT_EXPECTED})"
            )

        viewport_logical = metric(env, "viewport_logical")
        if viewport_logical != expected_logical:
            problems.append(
                f"{tag}: environment.viewport_logical={viewport_logical!r} "
                f"(expected {expected_logical})"
            )

        refresh_hz = metric(env, "refresh_hz")
        if not isinstance(refresh_hz, (int, float)) or not math.isfinite(refresh_hz):
            raise Incomplete(f"{tag}: invalid environment.refresh_hz {refresh_hz!r}")
        if not (REFRESH_HZ_MIN <= float(refresh_hz) <= REFRESH_HZ_MAX):
            problems.append(
                f"{tag}: environment.refresh_hz={refresh_hz!r} (expected 60 Hz)"
            )

        gpu = metric(env, "gpu")
        if not isinstance(gpu, dict):
            raise Incomplete(f"{tag}: environment.gpu must be an object")
        is_sw = metric(gpu, "is_software_emulated")
        if is_sw is not False:
            problems.append(f"{tag}: software-emulated GPU not permitted ({gpu!r})")
        device_name = str(metric(gpu, "device_name"))
        driver_name = str(metric(gpu, "driver_name"))
        if "HD Graphics 620" not in device_name or "Mesa" not in driver_name:
            problems.append(
                f"{tag}: non-reference Vulkan adapter {device_name!r} / {driver_name!r} "
                f"(expected Intel HD Graphics 620 / Mesa)"
            )

        cfg = metric(report, "config")
        if not isinstance(cfg, dict):
            raise Incomplete(f"{tag}: config must be an object")
        if metric(cfg, "window_logical") != expected_logical:
            problems.append(
                f"{tag}: config.window_logical={cfg.get('window_logical')!r} "
                f"(expected {expected_logical})"
            )
        if cfg.get("instrument_hz") != HZ_EXPECTED:
            problems.append(
                f"{tag}: config.instrument_hz={cfg.get('instrument_hz')!r} "
                f"(expected {HZ_EXPECTED})"
            )
        if cfg.get("frames") != FRAMES_EXPECTED:
            problems.append(
                f"{tag}: config.frames={cfg.get('frames')!r} (expected {FRAMES_EXPECTED})"
            )
        if cfg.get("diagnostic_trace") is not True:
            problems.append(
                f"{tag}: config.diagnostic_trace={cfg.get('diagnostic_trace')!r} (expected True)"
            )
        if case == "instrument-anim":
            if report.get("kind") != "ui" or cfg.get("sheet") != "1k" or cfg.get("script") != "instrument-anim":
                problems.append(f"{tag}: unexpected workload config for instrument-anim: {cfg!r}")
        elif case == "pan-10k-inst60":
            if (
                report.get("kind") != "run"
                or cfg.get("shell") is not True
                or cfg.get("sheet") != "10k"
                or cfg.get("script") != "pan"
                or cfg.get("instrument") is not True
            ):
                problems.append(f"{tag}: unexpected workload config for pan-10k-inst60: {cfg!r}")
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


def b4_attribution_check(scale: str, case: str, runs):
    """Enforce zero counted intervals > 2.5R via T1.6/attribute.py (canvas-plan 2.1)."""
    label = "isolation" if case == "instrument-anim" else "10k pan+instrument"
    unusable = 0
    total_counted = 0
    total_compositor = 0
    total_aggregate = 0
    clean_reps = 0
    details = []
    for index, report in enumerate(runs, 1):
        res = attribute(report, 2.5)
        agg = res["aggregate"] if isinstance(res["aggregate"], int) else 0
        total_aggregate += agg
        if not res["usable"]:
            unusable += 1
            details.extend(describe(f"{scale} {case} rep{index:02d}", res))
            continue
        total_compositor += res["compositor"]
        total_counted += res["counted"]
        if res["passed"]:
            clean_reps += 1
        else:
            details.extend(describe(f"{scale} {case} rep{index:02d}", res))
    ok = unusable == 0 and total_counted == 0
    summary = (
        f"B4 {label} counted intervals > 2.5R == 0: counted {total_counted}, "
        f"compositor-side {total_compositor}, raw {total_aggregate}, unusable {unusable} "
        f"({clean_reps}/{len(runs)} reps clean)"
    )
    return ok, summary, details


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
        expected_scale, expected_logical = SCALE_SPECS[scale]
        lines.append(f"== {scale}")

        runs = reports[(scale, "instrument-anim")]
        env_issues = env_and_config_problems(
            scale, "instrument-anim", expected_scale, expected_logical, runs
        )
        verdict(
            not env_issues,
            f"instrument-anim Orion reference environment ({scale}, {expected_logical}, 60 Hz, Mesa HD 620)"
            + (f": {env_issues[0]}" if env_issues else ""),
        )
        for problem in common_problems(scale, "instrument-anim", runs):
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
                f"U5.5 isolation cadence 60 Hz (stride {STRIDE_EXPECTED}, >= {FRAMES_EXPECTED} "
                f"draws/ticks/paints/renders/layer_renders)")

        # T7.3 / U5.5 frame p99 < 16.0 ms.
        frame_p99 = [metric(r, "metrics", "frame_ms", "p99") for r in runs]
        verdict(statistics.median(frame_p99) < TARGET_FRAME_P99_MS,
                f"T7.3/U5.5 isolation frame_ms p99 < {TARGET_FRAME_P99_MS:.1f} ms: {spread(frame_p99)}")

        # Dirty-to-present and missed refreshes.
        dtp = [metric(r, "metrics", "dirty_to_present_ms", "p99") for r in runs]
        refresh = [metric(r, "details", "refresh_interval_ms") for r in runs]
        if any(value is None for value in refresh):
            raise Incomplete(f"{scale} instrument-anim: refresh interval unknown")
        refresh_ok = all(REFRESH_MS_MIN <= float(v) <= REFRESH_MS_MAX for v in refresh)
        verdict(
            refresh_ok,
            f"instrument-anim details.refresh_interval_ms ~ 16.67 ms (60 Hz): {spread(refresh)}",
        )
        limit = max(refresh)
        verdict(statistics.median(dtp) <= limit,
                f"U5.5 isolation dirty-to-present p99 <= {limit:.3f} ms: {spread(dtp)}")

        b4_ok, b4_text, b4_details = b4_attribution_check(scale, "instrument-anim", runs)
        verdict(b4_ok, b4_text)
        if not b4_ok:
            lines.extend(f"INFO  {line}" for line in b4_details)
        missed = [metric(r, "metrics", "missed_refreshes") for r in runs]
        lines.append(f"INFO  {scale} instrument-anim missed refreshes (> 1.5R): max {max(missed)}, "
                     f"total {sum(missed)} across {REPS} reps")

        # B5 worst frame <= 50.0 ms.
        max_frame = [metric(r, "metrics", "max_frame_ms") for r in runs]
        verdict(max(max_frame) <= B5_MAX_MS,
                f"B5 isolation worst frame <= {B5_MAX_MS:.1f} ms: max {max(max_frame):.3f} ms")

        # INV11 / UB3: sheet_paints == 0 and overlay_paints == 0.
        sheet_paints = [metric(r, "metrics", "sheet_paints") for r in runs]
        overlay_paints = [metric(r, "metrics", "overlay_paints") for r in runs]
        verdict(max(sheet_paints) == 0 and max(overlay_paints) == 0,
                f"INV11/UB3 isolation sheet_paints == 0 and overlay_paints == 0: "
                f"max sheet {max(sheet_paints)}, max overlay {max(overlay_paints)}")

        # UG19 / UINV2: 0 sibling chrome renders.
        sibling = [metric(r, "metrics", "sibling_chrome_renders") for r in runs]
        verdict(max(sibling) == 0,
                f"UG19/UINV2 isolation sibling chrome renders == 0: max {max(sibling)}")

        # B10 / Q5: 0 warm `ours` allocations per frame.
        ours = [metric(r, "metrics", "allocs_per_frame", "ours", "max") for r in runs]
        verdict(max(ours) == 0,
                f"B10/Q5 isolation warm allocs_per_frame.ours == 0: max {max(ours):g}")

        # B9: private memory < 300 MB.
        memory = [metric(r, "metrics", "memory_mb") for r in runs]
        verdict(max(memory) < B9_MAX_MB,
                f"B9 isolation private memory < {B9_MAX_MB:.0f} MB: {spread(memory)}")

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

        # Full-shell 10k pan + 60 Hz animated instrument case (T7.3 / U5.5).
        pan_runs = reports[(scale, "pan-10k-inst60")]
        pan_env_issues = env_and_config_problems(
            scale, "pan-10k-inst60", expected_scale, expected_logical, pan_runs
        )
        verdict(
            not pan_env_issues,
            f"pan-10k-inst60 Orion reference environment ({scale}, {expected_logical}, 60 Hz, Mesa HD 620)"
            + (f": {pan_env_issues[0]}" if pan_env_issues else ""),
        )
        for problem in common_problems(scale, "pan-10k-inst60", pan_runs):
            verdict(False, problem)

        pan_cadence_ok = all(
            metric(r, "frames", "drawn") == FRAMES_EXPECTED
            and metric(r, "instrument", "hz") == HZ_EXPECTED
            and metric(r, "instrument", "stride") == STRIDE_EXPECTED
            and metric(r, "instrument", "ticks") >= FRAMES_EXPECTED
            and metric(r, "instrument", "paints") >= FRAMES_EXPECTED
            and metric(r, "instrument", "renders") >= FRAMES_EXPECTED
            and metric(r, "instrument", "layer_renders") >= FRAMES_EXPECTED
            and metric(r, "metrics", "sheet_paints") >= MIN_PAN_SHEET_PAINTS
            and metric(r, "details", "view_renders", "readouts") >= MIN_PAN_READOUT_RENDERS
            for r in pan_runs
        )
        verdict(
            pan_cadence_ok,
            f"U5.5 10k pan+instrument cadence 60 Hz (>= {FRAMES_EXPECTED} draws/ticks/paints/"
            f"renders/layer_renders, >= {MIN_PAN_SHEET_PAINTS} sheet_paints/readouts)",
        )

        pan_frame_p99 = [metric(r, "metrics", "frame_ms", "p99") for r in pan_runs]
        verdict(
            statistics.median(pan_frame_p99) < TARGET_FRAME_P99_MS,
            f"T7.3/U5.5 10k pan+instrument frame_ms p99 < {TARGET_FRAME_P99_MS:.1f} ms: {spread(pan_frame_p99)}",
        )

        pan_b4_ok, pan_b4_text, pan_b4_details = b4_attribution_check(
            scale, "pan-10k-inst60", pan_runs
        )
        verdict(pan_b4_ok, pan_b4_text)
        if not pan_b4_ok:
            lines.extend(f"INFO  {line}" for line in pan_b4_details)
        pan_missed = [metric(r, "metrics", "missed_refreshes") for r in pan_runs]
        lines.append(
            f"INFO  {scale} pan-10k-inst60 missed refreshes (> 1.5R): max {max(pan_missed)}, "
            f"total {sum(pan_missed)} across {REPS} reps"
        )

        pan_max_frame = [metric(r, "metrics", "max_frame_ms") for r in pan_runs]
        verdict(
            max(pan_max_frame) <= B5_MAX_MS,
            f"B5 10k pan+instrument worst frame <= {B5_MAX_MS:.1f} ms: max {max(pan_max_frame):.3f} ms",
        )

        pan_ours = [metric(r, "metrics", "allocs_per_frame", "ours", "max") for r in pan_runs]
        verdict(
            max(pan_ours) == 0,
            f"B10/Q5 10k pan+instrument warm allocs_per_frame.ours == 0: max {max(pan_ours):g}",
        )

        pan_memory = [metric(r, "metrics", "memory_mb") for r in pan_runs]
        verdict(
            max(pan_memory) < B9_MAX_MB,
            f"B9 10k pan+instrument private memory < {B9_MAX_MB:.0f} MB: {spread(pan_memory)}",
        )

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
