#!/usr/bin/env python3
"""Unit tests for summarize.py: python3 -B docs/measurements/U5.5/test_summarize.py"""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize  # noqa: E402

APP_OK = "running 2 tests\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured\n"
BENCH_OK = "running 7 tests\ntest result: ok. 7 passed; 0 failed; 0 ignored; 0 measured\n"

REFRESH_NS = 16_664_445


def make_trace(
    startup_draws=4,
    warmup=60,
    frames=600,
    late_measured_index=None,
    busy_before_signal=False,
    long_work=False,
    local_signal=False,
    journal_lost=0,
    drop_foreground=False,
    drop_last_present=False,
):
    total = startup_draws + warmup + frames
    events = []
    foreground = []
    t = 0
    for idx in range(total):
        measured_idx = idx - startup_draws - warmup
        is_late = late_measured_index is not None and measured_idx == late_measured_index
        prev_end = t
        if idx == 0:
            signal_ns = 10_000
            draw_start = 100_000
            draw_end = 500_000
            present_start = 600_000
            present_end = 1_000_000
            interval = None
            source = "native"
        elif is_late:
            if long_work:
                signal_ns = prev_end + 17_000_000
                draw_start = signal_ns + 500_000
                draw_end = prev_end + 48_000_000
                present_start = prev_end + 49_000_000
            else:
                signal_ns = prev_end + 49_000_000
                draw_start = signal_ns + 200_000
                draw_end = signal_ns + 600_000
                present_start = signal_ns + 700_000
            present_end = prev_end + 50_000_000
            interval = present_end - prev_end
            source = "local" if local_signal else "native"
            if busy_before_signal:
                foreground.append(
                    {
                        "kind": "task_poll",
                        "start_ns": prev_end + 40_000_000,
                        "end_ns": signal_ns - 1_000_000,
                    }
                )
        else:
            signal_ns = prev_end + REFRESH_NS - 1_000_000
            draw_start = signal_ns + 100_000
            draw_end = signal_ns + 400_000
            present_start = signal_ns + 500_000
            present_end = prev_end + REFRESH_NS
            interval = present_end - prev_end
            source = "native"
        events.append(
            {
                "event": "draw",
                "window": "WindowId(1)",
                "signal_ns": signal_ns,
                "dirty_ns": signal_ns + 50_000,
                "signal_source": source,
                "start_ns": draw_start,
                "end_ns": draw_end,
            }
        )
        if not (drop_last_present and idx == total - 1):
            events.append(
                {
                    "event": "present",
                    "window": "WindowId(1)",
                    "start_ns": present_start,
                    "end_ns": present_end,
                    "animation_interval_ns": interval,
                }
            )
        t = present_end

    trace = {
        "units": "nanoseconds since trace creation",
        "scope": "includes warmup; ends before reporting draw; diagnostic overhead enabled",
        "events": events,
        "journal_lost": journal_lost,
    }
    if not drop_foreground:
        trace["foreground"] = foreground
    return trace


def orion_env(scale: str):
    factor, logical = summarize.SCALE_SPECS[scale]
    return {
        "os": "linux",
        "arch": "x86_64",
        "fullscreen": True,
        "scale_factor": factor,
        "viewport_device": [1920.0, 1080.0],
        "viewport_logical": list(logical),
        "refresh_hz": 60.008,
        "gpu": {
            "device_name": "Intel(R) HD Graphics 620 (KBL GT2)",
            "driver_name": "Intel open-source Mesa driver",
            "is_software_emulated": False,
        },
    }


def make_instrument_anim_report(scale: str):
    _, logical = summarize.SCALE_SPECS[scale]
    return {
        "schema": 1,
        "kind": "ui",
        "config": {
            "sheet": "1k",
            "script": "instrument-anim",
            "docs": 1,
            "iterations": 600,
            "frames": 600,
            "warmup": 60,
            "window_logical": list(logical),
            "instrument_hz": 60,
            "ours_scope": "overlay+stub",
            "diagnostic_trace": True,
        },
        "environment": orion_env(scale),
        "warnings": [],
        "frames": {"startup_draws": 4, "drawn": 600, "unmeasured": 0},
        "details": {"refresh_interval_ms": 16.664, "modality_switches": 0},
        "instrument": {
            "kind": "FourChannelScope",
            "hz": 60,
            "stride": 1,
            "ticks": 600,
            "paints": 600,
            "renders": 600,
            "layer_renders": 600,
        },
        "metrics": {
            "frame_ms": {"p99": 3.5},
            "dirty_to_present_ms": {"p99": 5.2},
            "max_frame_ms": 6.8,
            "missed_refreshes": 0,
            "present_intervals_over_2_5_refreshes": 0,
            "sheet_paints": 0,
            "overlay_paints": 0,
            "sibling_chrome_renders": 0,
            "allocs_per_frame": {"ours": {"max": 0.0}, "total": {"max": 12.0}},
            "memory_mb": 162.5,
            "post_close_frames": 0,
            "post_close_renders": 0,
        },
        "post_close": {
            "frames": 0,
            "renders": 0,
            "layer_renders": 0,
            "open_count": 0,
            "frame_open": False,
            "stub_alive": False,
        },
        "diagnostic_trace": make_trace(),
    }


def make_pan_report(scale: str):
    _, logical = summarize.SCALE_SPECS[scale]
    return {
        "schema": 1,
        "kind": "run",
        "config": {
            "sheet": "10k",
            "script": "pan",
            "shell": True,
            "frames": 600,
            "warmup": 60,
            "window_logical": list(logical),
            "instrument": True,
            "instrument_hz": 60,
            "ours_scope": "overlay+stub",
            "diagnostic_trace": True,
        },
        "environment": orion_env(scale),
        "warnings": [],
        "frames": {"startup_draws": 4, "drawn": 600, "unmeasured": 0},
        "details": {
            "refresh_interval_ms": 16.664,
            "view_renders": {"readouts": 600, "instrument_layer": 600},
        },
        "instrument": {
            "kind": "FourChannelScope",
            "hz": 60,
            "stride": 1,
            "ticks": 600,
            "paints": 600,
            "renders": 600,
            "layer_renders": 600,
        },
        "metrics": {
            "frame_ms": {"p99": 9.8},
            "dirty_to_present_ms": {"p99": 11.4},
            "max_frame_ms": 14.2,
            "missed_refreshes": 0,
            "present_intervals_over_2_5_refreshes": 0,
            "sheet_paints": 600,
            "allocs_per_frame": {"ours": {"max": 0.0}, "total": {"max": 18.0}},
            "memory_mb": 215.0,
        },
        "diagnostic_trace": make_trace(),
    }


def write_attempt(root: Path, overrides=None, logs=None, pan_overrides=None):
    texts = {"u55-app-tests.txt": APP_OK, "u55-bench-tests.txt": BENCH_OK}
    texts.update(logs or {})
    for name, text in texts.items():
        if text is not None:
            (root / name).write_text(text)
    for scale in summarize.SCALES:
        (root / scale).mkdir(parents=True)
        for rep in range(1, summarize.REPS + 1):
            iso = make_instrument_anim_report(scale)
            if overrides:
                overrides(scale, rep, iso)
            (root / scale / f"rep{rep:02d}-instrument-anim.json").write_text(json.dumps(iso))

            pan = make_pan_report(scale)
            if pan_overrides:
                pan_overrides(scale, rep, pan)
            (root / scale / f"rep{rep:02d}-pan-10k-inst60.json").write_text(json.dumps(pan))


class Summarize(unittest.TestCase):
    def run_with(self, overrides=None, logs=None, pan_overrides=None):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp), overrides, logs, pan_overrides=pan_overrides)
            return summarize.evaluate(summarize.load(Path(tmp)), Path(tmp))

    def test_all_checks_pass(self):
        lines, passed = self.run_with()
        self.assertTrue(passed, "\n".join(lines))

    def test_frame_p99_at_or_above_16ms_fails(self):
        def slow(scale, rep, report):
            if scale == "s125":
                report["metrics"]["frame_ms"]["p99"] = 16.0
        _, passed = self.run_with(slow)
        self.assertFalse(passed)

    def test_frame_p99_reads_median_of_run_p99s(self):
        def one_spike(scale, rep, report):
            if scale == "s100" and rep == 1:
                report["metrics"]["frame_ms"]["p99"] = 22.0
        _, passed = self.run_with(one_spike)
        self.assertTrue(passed, "one slow rep should not move the median")

    def test_dirty_to_present_over_refresh_fails(self):
        def slow(scale, rep, report):
            if scale == "s100":
                report["metrics"]["dirty_to_present_ms"]["p99"] = 17.0
        _, passed = self.run_with(slow)
        self.assertFalse(passed)

    def test_sheet_paint_fails(self):
        def paint(scale, rep, report):
            if rep == 4:
                report["metrics"]["sheet_paints"] = 1
        _, passed = self.run_with(paint)
        self.assertFalse(passed)

    def test_sibling_chrome_render_fails(self):
        def sibling(scale, rep, report):
            if rep == 7:
                report["metrics"]["sibling_chrome_renders"] = 1
        _, passed = self.run_with(sibling)
        self.assertFalse(passed)

    def test_warm_ours_alloc_fails(self):
        def alloc(scale, rep, report):
            if rep == 3:
                report["metrics"]["allocs_per_frame"]["ours"]["max"] = 1.0
        _, passed = self.run_with(alloc)
        self.assertFalse(passed)

    def test_post_close_frame_or_live_stub_fails(self):
        def leaky(scale, rep, report):
            if rep == 9:
                report["post_close"]["frames"] = 1
        _, passed = self.run_with(leaky)
        self.assertFalse(passed)

        def alive(scale, rep, report):
            if rep == 9:
                report["post_close"]["stub_alive"] = True
        _, passed = self.run_with(alive)
        self.assertFalse(passed)

    def test_b4_over_2_5_refreshes_fails(self):
        def miss(scale, rep, report):
            if rep == 2:
                report["metrics"]["present_intervals_over_2_5_refreshes"] = 1
        _, passed = self.run_with(miss)
        self.assertFalse(passed)

    def test_b5_over_50ms_fails(self):
        def stall(scale, rep, report):
            if rep == 6:
                report["metrics"]["max_frame_ms"] = 50.1
        _, passed = self.run_with(stall)
        self.assertFalse(passed)

    def test_b9_over_300mb_fails(self):
        def mem(scale, rep, report):
            if rep == 5:
                report["metrics"]["memory_mb"] = 300.0
        _, passed = self.run_with(mem)
        self.assertFalse(passed)

    def test_short_cadence_fails(self):
        def short(scale, rep, report):
            if rep == 1:
                report["instrument"]["ticks"] = 599
        _, passed = self.run_with(short)
        self.assertFalse(passed)

    def test_warning_or_unmeasured_fails(self):
        def warn(scale, rep, report):
            if rep == 1:
                report["warnings"] = ["window was not active"]
        _, passed = self.run_with(warn)
        self.assertFalse(passed)

        def unmeasured(scale, rep, report):
            if rep == 1:
                report["frames"]["unmeasured"] = 1
        _, passed = self.run_with(unmeasured)
        self.assertFalse(passed)

    def test_failed_or_filtered_test_logs_fail(self):
        _, passed = self.run_with(
            logs={"u55-app-tests.txt": "test result: FAILED. 1 passed; 1 failed; 0 ignored\n"}
        )
        self.assertFalse(passed)

        _, passed = self.run_with(
            logs={"u55-bench-tests.txt": "test result: ok. 2 passed; 0 failed; 0 ignored\n"}
        )
        self.assertFalse(passed)

    def test_missing_report_or_refresh_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp))
            (Path(tmp) / "s125" / "rep10-instrument-anim.json").unlink()
            with self.assertRaises(summarize.Incomplete):
                summarize.load(Path(tmp))

        with tempfile.TemporaryDirectory() as tmp:
            write_attempt(Path(tmp))
            (Path(tmp) / "s100" / "rep03-pan-10k-inst60.json").unlink()
            with self.assertRaises(summarize.Incomplete):
                summarize.load(Path(tmp))
            self.assertEqual(summarize.main(["summarize.py", tmp]), 2)

        def no_refresh(scale, rep, report):
            if rep == 1:
                report["details"]["refresh_interval_ms"] = None
        with self.assertRaises(summarize.Incomplete):
            self.run_with(no_refresh)

    def test_pan_10k_inst60_frame_p99_at_or_above_16ms_fails(self):
        def slow_pan(scale, rep, report):
            if scale == "s125":
                report["metrics"]["frame_ms"]["p99"] = 16.0
        _, passed = self.run_with(pan_overrides=slow_pan)
        self.assertFalse(passed)

    def test_pan_10k_inst60_without_sheet_paints_fails(self):
        def stationary(scale, rep, report):
            if rep == 2:
                report["metrics"]["sheet_paints"] = 0
        _, passed = self.run_with(pan_overrides=stationary)
        self.assertFalse(passed)

    def test_non_reference_gpu_fails(self):
        def llvmpipe(scale, rep, report):
            if rep == 1:
                report["environment"]["gpu"] = {
                    "device_name": "llvmpipe (LLVM 19.1.0, 256 bits)",
                    "driver_name": "llvmpipe",
                    "is_software_emulated": True,
                }
        _, passed = self.run_with(pan_overrides=llvmpipe)
        self.assertFalse(passed)

    def test_windowed_run_fails(self):
        def not_fullscreen(scale, rep, report):
            if rep == 1:
                report["environment"]["fullscreen"] = False
        _, passed = self.run_with(overrides=not_fullscreen)
        self.assertFalse(passed)

    def test_wrong_viewport_or_mismatched_scale_fails(self):
        def wrong_viewport(scale, rep, report):
            if scale == "s125" and rep == 1:
                report["environment"]["viewport_logical"] = [1440.0, 900.0]
        _, passed = self.run_with(pan_overrides=wrong_viewport)
        self.assertFalse(passed)

        def wrong_scale(scale, rep, report):
            if scale == "s125" and rep == 1:
                report["environment"]["scale_factor"] = 1.0
        _, passed = self.run_with(overrides=wrong_scale)
        self.assertFalse(passed)

    def test_non_60hz_refresh_fails(self):
        def refresh_30hz(scale, rep, report):
            if rep == 1:
                report["environment"]["refresh_hz"] = 30.0
                report["details"]["refresh_interval_ms"] = 33.333
        _, passed = self.run_with(overrides=refresh_30hz)
        self.assertFalse(passed)

        def pan_30hz(scale, rep, report):
            if rep == 1:
                report["environment"]["refresh_hz"] = 30.0
        _, passed = self.run_with(pan_overrides=pan_30hz)
        self.assertFalse(passed)

    def test_b4_attribution_allows_compositor_side_and_rejects_counted_or_unusable(self):
        for target in ("overrides", "pan_overrides"):
            def compositor_side(scale, rep, report):
                if scale == "s100" and rep == 1:
                    report["metrics"]["present_intervals_over_2_5_refreshes"] = 1
                    report["diagnostic_trace"] = make_trace(late_measured_index=10)
            lines, passed = self.run_with(**{target: compositor_side})
            self.assertTrue(passed, f"{target} compositor-side should pass:\n" + "\n".join(lines))

            for bad_kwargs in (
                {"late_measured_index": 10, "busy_before_signal": True},
                {"late_measured_index": 10, "long_work": True},
                {"late_measured_index": 10, "local_signal": True},
            ):
                def counted_miss(scale, rep, report, kw=bad_kwargs):
                    if rep == 1:
                        report["metrics"]["present_intervals_over_2_5_refreshes"] = 1
                        report["diagnostic_trace"] = make_trace(**kw)
                _, passed = self.run_with(**{target: counted_miss})
                self.assertFalse(passed, f"{target} should reject counted miss {bad_kwargs}")

            def aggregate_below_traced(scale, rep, report):
                if rep == 1:
                    report["metrics"]["present_intervals_over_2_5_refreshes"] = 0
                    report["diagnostic_trace"] = make_trace(late_measured_index=10)
            _, passed = self.run_with(**{target: aggregate_below_traced})
            self.assertFalse(passed, f"{target} should fail when bench count < traced")

            def missing_trace(scale, rep, report):
                if rep == 1:
                    report.pop("diagnostic_trace", None)
            _, passed = self.run_with(**{target: missing_trace})
            self.assertFalse(passed, f"{target} should fail on missing diagnostic_trace")

            def missing_fg(scale, rep, report):
                if rep == 1:
                    report["diagnostic_trace"] = make_trace(drop_foreground=True)
            _, passed = self.run_with(**{target: missing_fg})
            self.assertFalse(passed, f"{target} should fail on missing foreground journal")

            def lost_journal(scale, rep, report):
                if rep == 1:
                    report["diagnostic_trace"] = make_trace(journal_lost=2)
            _, passed = self.run_with(**{target: lost_journal})
            self.assertFalse(passed, f"{target} should fail on journal_lost > 0")

            def truncated_trace(scale, rep, report):
                if rep == 1:
                    report["diagnostic_trace"] = make_trace(drop_last_present=True)
            _, passed = self.run_with(**{target: truncated_trace})
            self.assertFalse(passed, f"{target} should fail on truncated trace")


if __name__ == "__main__":
    unittest.main()
