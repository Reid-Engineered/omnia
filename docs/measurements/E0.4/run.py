#!/usr/bin/env python3
"""Run the frozen E0.4 (ES2) Level 2 sidecar surface campaign and retain reports and conditions."""

import argparse
from collections import defaultdict
from datetime import datetime, timezone
import gzip
import hashlib
import json
import os
from pathlib import Path
import platform
import signal
from statistics import median
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "bench-baseline"))
from compare_orion import FRAMES, REPETITIONS, SCALES, check_conditions
from reference import command, dump, set_scale, snapshot

sys.path.insert(0, str(ROOT / "docs/measurements/T1.6"))
from attribute import attribute


def schedule(reference):
    scales = SCALES if reference else {"windows": (None, [1536, 864])}
    order = []
    for tag, (scale, viewport) in scales.items():
        for repetition in range(1, REPETITIONS + 1):
            modes = ("baseline", "stream") if repetition % 2 else ("stream", "baseline")
            for mode in modes:
                order.append(dict(
                    kind="framed",
                    scale_tag=tag,
                    scale=scale,
                    size=viewport,
                    repetition=repetition,
                    mode=mode,
                    atlas_mode="recreate",
                    frames=FRAMES,
                    warmup=FRAMES if reference else 60,
                    surface=[1280, 800],
                ))
        order.append(dict(
            kind="soak",
            scale_tag=tag,
            scale=scale,
            size=viewport,
            repetition=1,
            mode="soak",
            atlas_mode="recreate",
            hz=60,
            seconds=60.0,
            warmup=60,
            surface=[1280, 800],
        ))
        order.append(dict(
            kind="idle",
            scale_tag=tag,
            scale=scale,
            size=viewport,
            repetition=1,
            mode="idle",
            atlas_mode="recreate",
            seconds=10.0,
            settle_ms=1000,
            surface=[1280, 800],
        ))
    return order


def capture(reference, scale=None):
    if reference:
        state = snapshot()
        state["dpms"] = command("kscreen-doctor", "--dpms", "show")
        if set(state["governor"].values()) != {"performance"} or len(state["governor"]) != 4:
            raise ValueError(f"Orion requires four performance governors: {state['governor']}")
        if "dpms mode for screen edp-1: on" not in state["dpms"].lower().splitlines():
            raise ValueError(f"Orion's eDP-1 panel must remain awake: {state['dpms']}")
        check_conditions(state, state["panel"]["scale"] if scale is None else scale)
    else:
        state = json.loads(command(
            "powershell.exe", "-NoProfile", "-File", Path(__file__).with_name("windows-conditions.ps1")
        ))
    state["captured_utc"] = datetime.now(timezone.utc).isoformat()
    return state


def fingerprint(binary):
    with binary.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    bench = ROOT / "crates/omnia-bench/src"
    return {
        "sha256": digest,
        "source_head": command("git", "-C", ROOT, "rev-parse", "HEAD"),
        "source_sha256": {
            name: hashlib.sha256((bench / name).read_bytes()).hexdigest()
            for name in ("main.rs", "spike/mod.rs", "spike/plugin_surface.rs")
        },
    }


def validate_report(report, case, reference):
    env = report["environment"]
    cfg = report["config"]
    if env["os"] != ("linux" if reference else "windows"):
        raise ValueError(f"unexpected OS: {env['os']}")
    if cfg["surface_px"] != case["surface"] or cfg["window_logical"] != case["size"]:
        raise ValueError("report dimensions do not match frozen workload")
    if case["kind"] == "idle":
        if report["kind"] != "spike-plugin-surface-idle" or cfg["mode"] != "idle":
            raise ValueError("unexpected idle report kind")
    elif case["kind"] == "soak":
        if report["kind"] != "spike-plugin-surface" or cfg["mode"] != "soak":
            raise ValueError("unexpected soak report kind")
        if report["frames"]["wall_s"] < case["seconds"] * 0.95:
            raise ValueError(f"soak wall time too short: {report['frames']['wall_s']}")
    else:
        frames = report["frames"]
        if (
            report["kind"] != "spike-plugin-surface"
            or cfg["mode"] != case["mode"]
            or cfg["frames"] != case["frames"]
            or cfg["warmup"] != case["warmup"]
            or frames["drawn"] != case["frames"]
            or frames["presents"] != case["frames"]
        ):
            raise ValueError("framed report does not match frozen workload")
    if reference:
        gpu = env["gpu"] or {}
        names = " ".join(str(gpu.get(k, "")) for k in ("device_name", "driver_name")).lower()
        if (
            not env["fullscreen"]
            or env["scale_factor"] != case["scale"]
            or env["viewport_logical"] != case["size"]
            or env["viewport_device"] != [1920, 1080]
            or not 59.9 <= (env["refresh_hz"] or 0) <= 60.1
            or gpu.get("is_software_emulated") is not False
            or not all(word in names for word in ("intel", "620", "mesa"))
        ):
            raise ValueError(f"unexpected Orion display or Vulkan adapter: {env}")


def summarize(framed_runs, soak_runs, idle_runs):
    framed_rows = []
    by_scale_mode = {}
    for (tag, mode), results in framed_runs.items():
        p99 = [r["metrics"]["frame_ms"]["p99"] for r, _ in results]
        draw_p99 = [r["metrics"]["draw_ms"]["p99"] for r, _ in results]
        metrics = [r["metrics"] for r, _ in results]
        checks = [check for _, check in results]
        row = {
            "scale_tag": tag,
            "mode": mode,
            "runs": len(results),
            "frame_p99_median_ms": median(p99),
            "frame_p99_range_ms": [min(p99), max(p99)],
            "draw_p99_median_ms": median(draw_p99),
            "max_frame_ms": max(m["frame_ms"]["max"] for m in metrics),
            "total_raw_misses": sum(m["missed_refreshes"] for m in metrics),
            "b3_counted_misses": sum(c["counted"] for c in checks)
            if all(c["usable"] for c in checks) else None,
            "unusable_traces": [c["error"] for c in checks if not c["usable"]],
            "max_sheet_paints": max(m["sheet_paints"] for m in metrics),
            "max_sheet_paints_pointer_phase": max(m["sheet_paints_pointer_phase"] for m in metrics),
            "max_sheet_paints_key_phase": max(m["sheet_paints_key_phase"] for m in metrics),
            "max_ours_allocs_per_frame": max(m["allocs_per_frame"]["ours"]["max"] for m in metrics),
            "median_total_allocs_per_frame": median(m["allocs_per_frame"]["total"]["mean"] for m in metrics),
            "max_memory_mib": max(m["memory_mb"] for m in metrics),
            "max_working_set_mib": max(m["working_set_mb"] for m in metrics),
        }
        if mode == "stream":
            paint_p99 = [m["surface_paint_ms"]["p99"] for m in metrics]
            sidecars = [r["sidecar"] for r, _ in results]
            inputs = [r["input"] for r, _ in results]
            row.update({
                "surface_paint_p99_median_ms": median(paint_p99),
                "surface_paint_p99_range_ms": [min(paint_p99), max(paint_p99)],
                "stream_hz_range": [
                    min(s["measured_stream_hz"] for s in sidecars),
                    max(s["measured_stream_hz"] for s in sidecars),
                ],
                "total_empty_mailbox_ticks": sum(s["empty_mailbox_ticks"] for s in sidecars),
                "mean_shm_copy_median_ms": median(s["mean_shm_to_image_copy_ms"] for s in sidecars),
                "pointer_ipc_rtt_p99_median_ms": median(
                    i["pointer_ipc_rtt_ms"]["p99"] for i in inputs if i["pointer_ipc_rtt_ms"]
                ),
                "key_ipc_rtt_p99_median_ms": median(
                    i["key_ipc_rtt_ms"]["p99"] for i in inputs if i["key_ipc_rtt_ms"]
                ),
                "combined_input_to_present_p50_median_ms": median(
                    i["combined_to_present_ms"]["p50"] for i in inputs if i["combined_to_present_ms"]
                ),
                "combined_input_to_present_p99_median_ms": median(
                    i["combined_to_present_ms"]["p99"] for i in inputs if i["combined_to_present_ms"]
                ),
                "max_input_to_present_frames": max(
                    i["max_to_present_frames"] for i in inputs if i["max_to_present_frames"] is not None
                ),
            })
        framed_rows.append(row)
        by_scale_mode[(tag, mode)] = row

    deltas = []
    for tag in sorted({t for t, _ in by_scale_mode}):
        base = by_scale_mode.get((tag, "baseline"))
        stream = by_scale_mode.get((tag, "stream"))
        if base and stream:
            deltas.append({
                "scale_tag": tag,
                "baseline_frame_p99_median_ms": base["frame_p99_median_ms"],
                "stream_frame_p99_median_ms": stream["frame_p99_median_ms"],
                "eb6_compositing_delta_p99_ms": round(
                    stream["frame_p99_median_ms"] - base["frame_p99_median_ms"], 4
                ),
                "surface_paint_p99_median_ms": stream["surface_paint_p99_median_ms"],
            })

    soak_rows = []
    for tag, report in soak_runs.items():
        soak_rows.append({
            "scale_tag": tag,
            "wall_s": report["frames"]["wall_s"],
            "surface_paints": report["metrics"]["surface_paints"],
            "measured_stream_hz": report["sidecar"]["measured_stream_hz"],
            "sheet_paints": report["metrics"]["sheet_paints"],
            "frame_p99_ms": report["metrics"]["frame_ms"]["p99"],
            "surface_paint_p99_ms": report["metrics"]["surface_paint_ms"]["p99"],
            "rss_stability": report["rss_stability"],
        })

    idle_rows = []
    for tag, report in idle_runs.items():
        idle_rows.append({
            "scale_tag": tag,
            "wall_s": report["idle"]["wall_s"],
            "frames_drawn": report["metrics"]["frames_drawn"],
            "surface_paints": report["metrics"]["surface_paints"],
            "sheet_paints": report["metrics"]["sheet_paints"],
            "cpu_percent": report["metrics"]["cpu_percent"],
            "sidecar_frames_during_idle": report["idle"]["sidecar_frames_during_idle"],
            "sidecar_heartbeats_received": report["idle"]["sidecar_heartbeats_received"],
        })

    return {
        "framed": framed_rows,
        "eb6_deltas": deltas,
        "soak": soak_rows,
        "idle": idle_rows,
    }


def build_cmd(binary, case):
    args = [
        str(binary),
        "spike",
        "plugin-surface",
        "--mode",
        case["mode"],
        "--atlas-mode",
        case["atlas_mode"],
        "--surface",
        "x".join(map(str, case["surface"])),
        "--size",
        "x".join(map(str, case["size"])),
    ]
    if case["kind"] == "framed":
        args += ["--frames", str(case["frames"]), "--warmup", str(case["warmup"])]
    elif case["kind"] == "soak":
        args += [
            "--hz",
            str(case["hz"]),
            "--seconds",
            str(case["seconds"]),
            "--warmup",
            str(case["warmup"]),
        ]
    elif case["kind"] == "idle":
        args += ["--seconds", str(case["seconds"]), "--settle-ms", str(case["settle_ms"])]
    return args


def collect(binary, output, reference):
    output.mkdir(parents=True)
    status = output / "status.txt"
    status.write_text("incomplete\n", encoding="utf-8")
    order = schedule(reference)
    dump(output / "order.json", order)
    binary_before = fingerprint(binary)
    dump(output / "binary-before.json", binary_before)
    before = capture(reference)
    if reference:
        before["cpu"] = next(
            line.split(":", 1)[1].strip()
            for line in Path("/proc/cpuinfo").read_text().splitlines()
            if line.startswith("model name")
        )
        before["os"] = command("uname", "-srm")
        before["session"] = os.environ["XDG_SESSION_TYPE"]
    dump(output / "conditions-before.json", before)
    original_scale = before["panel"]["scale"] if reference else None
    env = {**os.environ, "OMNIA_BENCH_TRACE": "1"}
    if reference:
        env["OMNIA_BENCH_FULLSCREEN"] = "1"
        env.pop("WAYLAND_DEBUG", None)
    framed_runs = defaultdict(list)
    soak_runs = {}
    idle_runs = {}
    scale = original_scale
    try:
        for case in order:
            tag, mode, rep = case["scale_tag"], case["mode"], case["repetition"]
            stem = output / (
                f"{tag}-{rep:02d}-{mode}" if case["kind"] == "framed" else f"{tag}-{mode}"
            )
            if reference:
                if case["scale"] != scale:
                    scale = case["scale"]
                    set_scale(scale)
                dump(stem.with_suffix(".before.json"), capture(True, scale))
            args = build_cmd(binary, case)
            print(stem.name, flush=True)
            timeout = 180 if case["kind"] != "soak" else 240
            run_env = env if case["kind"] == "framed" else {k: v for k, v in env.items() if k != "OMNIA_BENCH_TRACE"}
            with stem.with_suffix(".json").open("xb") as raw, stem.with_suffix(".log").open("xb") as log:
                subprocess.run(args, stdout=raw, stderr=log, env=run_env, check=True, timeout=timeout)
            if reference:
                dump(stem.with_suffix(".after.json"), capture(True, scale))
            raw = stem.with_suffix(".json")
            payload = raw.read_bytes()
            report = json.loads(payload)
            validate_report(report, case, reference)
            if case["kind"] == "framed":
                attribution = attribute(report, 1.5)
                framed_runs[(tag, mode)].append((
                    {key: report[key] for key in ("metrics", "sidecar", "input")},
                    {key: attribution[key] for key in ("counted", "usable", "error")},
                ))
                if reference:
                    dump(stem.with_suffix(".b3.json"), attribution)
            elif case["kind"] == "soak":
                soak_runs[tag] = report
            elif case["kind"] == "idle":
                idle_runs[tag] = report
            raw.with_suffix(".json.gz").write_bytes(gzip.compress(payload, mtime=0))
            raw.unlink()
            log_path = stem.with_suffix(".log")
            if log_path.stat().st_size == 0:
                log_path.unlink()
    finally:
        try:
            dump(output / "conditions-after.json", capture(reference, scale))
        finally:
            try:
                if reference and scale != original_scale:
                    set_scale(original_scale)
            finally:
                binary_after = fingerprint(binary)
                dump(output / "binary-after.json", binary_after)
    if binary_before != binary_after:
        raise ValueError("the binary or source head changed during the campaign")
    summary = summarize(framed_runs, soak_runs, idle_runs)
    dump(output / "summary.json", summary)
    print(json.dumps(summary, indent=2), flush=True)
    status.write_text("complete\n" if reference else "complete (Windows diagnostic)\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("orion", "windows"))
    parser.add_argument("output", type=Path, help="new directory for raw reports")
    parser.add_argument("--binary", type=Path, help="use a prebuilt Windows diagnostic binary")
    args = parser.parse_args()
    reference = args.mode == "orion"
    if reference:
        if (
            platform.system() != "Linux"
            or os.environ.get("XDG_SESSION_TYPE") != "wayland"
            or os.environ.get("SSH_CONNECTION")
            or "i5-7300U" not in Path("/proc/cpuinfo").read_text()
        ):
            parser.error("run at Orion's desk in its local Wayland session")
        if args.binary or command("git", "-C", ROOT, "status", "--porcelain"):
            parser.error("the Orion campaign builds from a clean checkout")
        capture(True)
        signal.signal(signal.SIGTERM, signal.default_int_handler)
    elif platform.system() != "Windows":
        parser.error("Windows diagnostics require a Windows desktop session")
    if args.output.exists():
        parser.error("choose a new output directory to preserve prior runs")
    binary = args.binary
    if binary is None:
        subprocess.run(
            ["cargo", "build", "--locked", "--release", "-p", "omnia-bench"],
            cwd=ROOT,
            check=True,
        )
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
            cwd=ROOT,
        ))
        name = "omnia-bench" if reference else "omnia-bench.exe"
        binary = Path(metadata["target_directory"]) / "release" / name
    collect(binary.resolve(strict=True), args.output.resolve(), reference)


if __name__ == "__main__":
    main()
