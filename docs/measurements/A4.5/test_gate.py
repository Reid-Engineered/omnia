#!/usr/bin/env python3
"""Unit tests for the A4.5 Milestone A4 AB3 Orion gate script."""

from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gate


def make_conditions(scale):
    return {
        "mains_online": {"AC": "1"},
        "panel": {
            "name": "eDP-1",
            "enabled": True,
            "scale": scale,
            "size": {"width": 1920, "height": 1080},
            "refreshRate": 60.008,
        },
        "governor": {f"cpu{i}": "performance" for i in range(4)},
        "power_profile": None,
        "platform_profile": {},
        "processes": ["omnia-bench"],
        "time_utc": "2026-12-08T00:00:00+00:00",
        "dpms": "DPMS mode for screen eDP-1: On",
    }


def make_trace(startup=4, late_measured_index=None, late_interval_refreshes=None):
    refresh = 16_664_444
    events = []
    t = 0
    prev_present_end = None
    total = startup + gate.FRAMES * 2
    for i in range(total):
        measured_idx = i - startup - gate.FRAMES
        if late_measured_index is not None and measured_idx == late_measured_index:
            interval = int(round(late_interval_refreshes * refresh))
            signal_ns = prev_present_end + 100_000
            present_end = prev_present_end + interval
            draw_start = signal_ns + 100_000
            draw_end = present_end - 200_000
            present_start = present_end - 100_000
        else:
            signal_ns = t if prev_present_end is None else prev_present_end + (refresh - 2_200_000)
            draw_start = signal_ns + 100_000
            draw_end = signal_ns + 1_100_000
            present_start = signal_ns + 1_200_000
            present_end = signal_ns + 2_200_000
            interval = None if prev_present_end is None else present_end - prev_present_end
        events.append(
            {
                "event": "draw",
                "window": "WindowId(1)",
                "signal_ns": signal_ns,
                "signal_source": "native",
                "start_ns": draw_start,
                "end_ns": draw_end,
            }
        )
        events.append(
            {
                "event": "present",
                "window": "WindowId(1)",
                "start_ns": present_start,
                "end_ns": present_end,
                "animation_interval_ns": interval,
            }
        )
        prev_present_end = present_end
        t = present_end
    return {
        "units": "nanoseconds since trace creation",
        "events": events,
        "foreground": [],
        "journal_lost": 0,
    }


TRACE_TEMPLATE = make_trace()


def make_motion(
    case,
    scale,
    viewport,
    *,
    p99=4.5,
    maximum=12.0,
    memory=175.0,
    measured_succeeded=10,
    measured_failed=0,
    warmup_failed=0,
    revision_delta=None,
    batch_p99=15.0,
    trace=None,
    missed_refreshes=0,
    warnings=None,
):
    script = gate.case_script(case)
    rev_delta = measured_succeeded if revision_delta is None else revision_delta
    return {
        "schema": 1,
        "kind": "run",
        "config": {
            "sheet": "1k",
            "script": script,
            "frames": gate.FRAMES,
            "warmup": gate.FRAMES,
            "window_logical": viewport,
            "scene_counts": False,
            "diagnostic_trace": True,
            "agent_load": True,
        },
        "scene_details": {"seed": 42, "parts": 1_000, "wires": 2_000},
        "environment": {
            "os": "linux",
            "fullscreen": True,
            "scale_factor": scale,
            "viewport_logical": viewport,
            "viewport_device": [1920, 1080],
            "refresh_hz": 60.008,
            "gpu": {
                "is_software_emulated": False,
                "device_name": "Intel(R) HD Graphics 620 (KBL GT2)",
                "driver_name": "Intel open-source Mesa driver",
            },
        },
        "frames": {
            "drawn": gate.FRAMES,
            "on_time": gate.FRAMES,
            "late": 0,
            "unmeasured": 0,
            "startup_draws": 4,
        },
        "warnings": list(warnings) if warnings is not None else [],
        "agent_load": {
            "interval_ms": 1000,
            "moved_parts": 4,
            "warmup_submitted": 10,
            "warmup_succeeded": 10 - warmup_failed,
            "warmup_failed": warmup_failed,
            "measured_submitted": measured_succeeded + measured_failed,
            "measured_succeeded": measured_succeeded,
            "measured_failed": measured_failed,
            "revision_start": 10,
            "revision_end": 10 + rev_delta,
            "revision_delta": rev_delta,
            "batch_latency_ms": {"p50": batch_p99 * 0.7, "p95": batch_p99 * 0.9, "p99": batch_p99, "max": batch_p99},
            "last_error": None if (measured_failed == 0 and warmup_failed == 0) else "boom",
        },
        "metrics": {
            "paint_sampling": "shell-canvas",
            "paint_samples": gate.FRAMES,
            "frame_ms": {"p99": p99, "max": maximum},
            "allocs_per_frame": {"ours": {"max": 1.0}},
            "missed_refreshes": missed_refreshes,
            "memory_mb": memory,
        },
        "diagnostic_trace": TRACE_TEMPLATE if trace is None else trace,
    }


def write_campaign(root: Path, overrides=None):
    overrides = overrides or {}
    order = gate.schedule()
    for tag in gate.SCALES:
        (root / tag).mkdir(parents=True)
    (root / "order.json").write_text(json.dumps(order), encoding="utf-8")
    (root / "hardware.json").write_text(
        json.dumps(
            {
                "cpu": "Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz",
                "os": "Linux orion 7.2.7-arch1-1",
                "session": "wayland",
                "panel": "eDP-1",
            }
        ),
        encoding="utf-8",
    )
    fp = {"sha256": "deadbeef", "commit": "0a09b95", "tracked_status": ""}
    (root / "binary-before.json").write_text(json.dumps(fp), encoding="utf-8")
    (root / "binary-after.json").write_text(json.dumps(fp), encoding="utf-8")
    with (root / "runs.jsonl").open("w", encoding="utf-8") as journal:
        for tag, rep, case in order:
            scale, viewport = gate.SCALES[tag]
            cond = make_conditions(scale)
            journal.write(
                json.dumps(
                    {"case": [tag, rep, case], "phase": "before", "conditions": cond, "exit": None}
                )
                + "\n"
            )
            journal.write(
                json.dumps(
                    {"case": [tag, rep, case], "phase": "after", "conditions": cond, "exit": 0}
                )
                + "\n"
            )
            stem = root / tag / f"{case}-{rep}"
            kw = overrides.get((tag, case), {})
            report = make_motion(case, scale, viewport, **kw)
            stem.with_suffix(".json").write_text(json.dumps(report), encoding="utf-8")


class GateTest(unittest.TestCase):
    def test_schedule_interleaves_pan_and_zoom_across_both_scales(self):
        order = gate.schedule()
        self.assertEqual(len(order), 40)
        for tag in gate.SCALES:
            for rep in range(1, gate.REPETITIONS + 1):
                cases = [c for t, r, c in order if t == tag and r == rep]
                expected = (
                    ["1k-pan-agent", "1k-zoom-agent"]
                    if rep % 2
                    else ["1k-zoom-agent", "1k-pan-agent"]
                )
                self.assertEqual(cases, expected)

    def test_args_for_builds_agent_load_cli_flags(self):
        self.assertEqual(
            gate.args_for("1k-pan-agent", "1920x1080"),
            (
                [
                    "run",
                    "--sheet",
                    "1k",
                    "--script",
                    "pan",
                    "--agent-load",
                    "--warmup",
                    str(gate.FRAMES),
                    "--frames",
                    str(gate.FRAMES),
                    "--size",
                    "1920x1080",
                ],
                True,
            ),
        )
        self.assertEqual(
            gate.args_for("1k-zoom-agent", "1536x864")[0][:8],
            ["run", "--sheet", "1k", "--script", "zoom", "--agent-load", "--warmup", str(gate.FRAMES)],
        )

    def test_passing_campaign(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_campaign(root)
            out = io.StringIO()
            with redirect_stdout(out):
                ok = gate.summarize(root)
            self.assertTrue(ok, out.getvalue())
            self.assertIn("AB3 pan (B3/B5/B9 under agent load): PASS", out.getvalue())
            self.assertIn("AB3 zoom (B3/B5/B9 under agent load): PASS", out.getvalue())

    def test_b3_p99_miss_fails_campaign(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_campaign(root, {("s100", "1k-pan-agent"): {"p99": 17.2, "maximum": 20.0}})
            out = io.StringIO()
            with redirect_stdout(out):
                ok = gate.summarize(root)
            self.assertFalse(ok)
            self.assertIn("FAIL AB3/B3 1k-pan-agent frame p99", out.getvalue())

    def test_b5_stall_miss_fails_campaign(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_campaign(root, {("s125", "1k-pan-agent"): {"maximum": 34.0}})
            out = io.StringIO()
            with redirect_stdout(out):
                ok = gate.summarize(root)
            self.assertFalse(ok)
            self.assertIn("FAIL AB3/B5 1k-pan-agent worst frame 34.000 ms (<= 33.3)", out.getvalue())

    def test_b9_memory_miss_fails_campaign(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_campaign(root, {("s100", "1k-zoom-agent"): {"memory": 305.0}})
            out = io.StringIO()
            with redirect_stdout(out):
                ok = gate.summarize(root)
            self.assertFalse(ok)
            self.assertIn("FAIL AB3/B9 1k-zoom-agent private memory", out.getvalue())

    def test_counted_missed_refresh_fails_b3_attribution(self):
        late_trace = make_trace(late_measured_index=10, late_interval_refreshes=1.8)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_campaign(
                root,
                {
                    ("s100", "1k-pan-agent"): {
                        "trace": late_trace,
                        "missed_refreshes": 1,
                    }
                },
            )
            out = io.StringIO()
            with redirect_stdout(out):
                ok = gate.summarize(root)
            self.assertFalse(ok)
            self.assertIn("FAIL AB3/B3 1k-pan-agent 1.5R attribution 0/10 passed", out.getvalue())

    def test_insufficient_agent_batches_is_rejected_as_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_campaign(root, {("s100", "1k-pan-agent"): {"measured_succeeded": 3}})
            with self.assertRaisesRegex(ValueError, "incomplete or failed agent-load"):
                gate.summarize(root)

    def test_agent_batch_failure_is_rejected_as_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_campaign(root, {("s100", "1k-pan-agent"): {"measured_failed": 1}})
            with self.assertRaisesRegex(ValueError, "incomplete or failed agent-load"):
                gate.summarize(root)


if __name__ == "__main__":
    unittest.main()
