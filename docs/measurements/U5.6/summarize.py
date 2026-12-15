#!/usr/bin/env python3
"""Validate and summarise a U5.6 Orion reference campaign (Final UI report, UB1-UB10 + UINV1-UINV14).

Usage:
    python3 -B docs/measurements/U5.6/summarize.py ATTEMPT_DIR [--markdown OUT.md]

Reads ATTEMPT_DIR/{app-lib,uinv-app,focus,scale,doc-undo,bench-ui}-tests.txt and
ATTEMPT_DIR/s{100,125}/repNN-<case>.json written by docs/measurements/U5.6/run.sh and evaluates
every Orion-certifiable UI budget (UB1-UB7, UB9, UB10) plus shell-hosted B1/B3/B4/B5/B9/B10 (with
T1.6 compositor-side missed-refresh attribution) and automated UINV/UTC/scale checks under
canvas-plan.md section 2.1 (median over 10 interleaved repetitions + range). UB8 Windows golden
baselines (1.0, 1.25, 1.5) and live DirectX/DirectWrite window scale parity are reported as
PENDING (Windows RC3) until merged with docs/measurements/U5.6/windows-goldens.ps1 evidence.

Exit codes:
    0  every Orion-certifiable check passes at both 100% and 125% (Windows UB8 remains pending RC3)
    1  campaign is valid and complete, but at least one budget or test missed
    2  campaign is incomplete or a report/environment/schedule check failed validation
"""

from __future__ import annotations

import importlib.util
import json
import math
import re
import statistics
import sys
from pathlib import Path

CASES = (
    "start",
    "start-shell",
    "start-home",
    "menus-1k",
    "panels-1k",
    "popovers-1k",
    "dialogs-1k",
    "chrome-hover-1k",
    "instrument-drag-1k",
    "resize-1k",
    "tabs-1k",
    "tabs-10k",
    "idle-shell",
    "pan-1k-shell",
    "zoom-1k-shell",
    "hover-1k-shell",
    "pan-10k-shell",
    "zoom-10k-shell",
    "theme-1k",
    "theme-10k",
    "open-10k",
    "save-10k",
    "autosave-10k",
)

SCALES = (
    (100, [1920.0, 1080.0]),
    (125, [1536.0, 864.0]),
)
REPS = 10

# Frozen budgets (ui-plan.md §2 and canvas-plan.md §2.1). Never loosen (AGENTS.md Hard Rule 2).
UB1_START_MS = 400.0
UB1_SHELL_SHARE_MS = 80.0
UB1_HOME_MS = 400.0
UB1_HOME_RECENT = 20

B3_FRAME_P99_MS = 16.7
B4_FRAME_P99_MS = 33.3
B5_1K_MAX_MS = 33.3
B5_10K_MAX_MS = 50.0

UB3_DRAG_PX = 200.0
UB5_MIN_READOUTS = 300    # ShellRunDriver requires >= frames/2 (600/2) readout updates per run
UB6_TABS_10K_MS = 50.0
UB7_SWITCHES = 20
UB7_1K_REFRESHES = 2.0
UB7_10K_REFRESHES = 2.5
UB9_ONE_10K_MB = 300.0
UB9_TWO_10K_MB = 450.0
UB10_OPEN_10K_MS = 50.0
UB10_SAVE_10K_MS = 33.3

# Tight minimum passing test counts matching origin/main (prevents silently dropped tests).
MIN_APP_LIB_TESTS = 400   # Full omnia-app --lib suite (covers every UINV1-UINV14 and UTC-* test)
MIN_UINV_APP_TESTS = 42   # UINV1..UINV14 named lib tests in omnia-app
MIN_FOCUS_TESTS = 11      # UINV12 & UINV3 keyboard reach in tests/focus.rs
MIN_SCALE_TESTS = 3       # UB8 / UTC-scale headless checks in tests/scale.rs (window half Windows-only)
MIN_DOC_UNDO_TESTS = 5    # U2.1 history cursor, UTC-saved-point, UTC-branch in omnia-doc
MIN_BENCH_UI_TESTS = 37   # Headless omnia-bench ui:: driver tests (incl. UB5 pan/zoom/hover)


class ValidationError(Exception):
    """Campaign is incomplete, malformed, or outside Orion reference conditions."""


def load_attribute_module():
    attr_path = Path(__file__).resolve().parent.parent / "T1.6" / "attribute.py"
    if not attr_path.is_file():
        raise ValidationError(f"missing T1.6 attribution module at {attr_path}")
    spec = importlib.util.spec_from_file_location("omnia_t16_attribute", attr_path)
    if spec is None or spec.loader is None:
        raise ValidationError(f"failed to load attribution module spec from {attr_path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def require(cond: bool, msg: str) -> None:
    if not cond:
        raise ValidationError(msg)


def get_path(obj, *keys, label: str):
    cur = obj
    for key in keys:
        require(isinstance(cur, dict) and key in cur, f"{label}: missing key `{key}`")
        cur = cur[key]
    return cur


def num(value, label: str) -> float:
    require(
        type(value) in (int, float) and math.isfinite(value) and value >= 0.0,
        f"{label}: expected finite nonnegative number, got {value!r}",
    )
    return float(value)


def num_path(obj, *keys, label: str) -> float:
    return num(get_path(obj, *keys, label=label), label)


def expected_schedule() -> list[str]:
    out = []
    for scale, _ in SCALES:
        for rep in range(1, REPS + 1):
            for slot in range(len(CASES)):
                name = CASES[(rep - 1 + slot) % len(CASES)]
                out.append(f"s{scale}/rep{rep:02d}-{name}")
    return out


def fmt_med_range(vals: list[float], unit: str = "") -> str:
    suffix = f" {unit}" if unit else ""
    return f"{statistics.median(vals):.3f} [{min(vals):.3f}, {max(vals):.3f}]{suffix}"


def verify_env(report: dict, case: str, scale: int, logical: list[float], tag: str) -> float | None:
    env = get_path(report, "environment", label=tag)
    require(isinstance(env, dict), f"{tag}: missing environment")
    require(env.get("os") == "linux", f"{tag}: expected linux os, got {env.get('os')!r}")
    if case in ("start", "start-shell", "start-home"):
        return None
    require(env.get("fullscreen") is True, f"{tag}: expected fullscreen=true")
    require(
        abs(num_path(env, "scale_factor", label=f"{tag}.scale_factor") - (scale / 100.0)) < 1e-4,
        f"{tag}: wrong scale_factor {env.get('scale_factor')}",
    )
    require(
        env.get("viewport_device") == [1920.0, 1080.0],
        f"{tag}: expected viewport_device [1920, 1080], got {env.get('viewport_device')}",
    )
    require(
        env.get("viewport_logical") == logical,
        f"{tag}: expected viewport_logical {logical}, got {env.get('viewport_logical')}",
    )
    refresh = num_path(env, "refresh_hz", label=f"{tag}.refresh_hz")
    require(59.0 <= refresh <= 61.0, f"{tag}: unexpected refresh_hz {refresh}")
    gpu = get_path(env, "gpu", label=f"{tag}.gpu")
    require(isinstance(gpu, dict), f"{tag}: missing gpu specs")
    require(gpu.get("is_software_emulated") is False, f"{tag}: software emulated GPU")
    require(
        "HD Graphics 620" in str(gpu.get("device_name", ""))
        and "Mesa" in str(gpu.get("driver_name", "")),
        f"{tag}: non-Orion GPU {gpu}",
    )
    return refresh


def verify_workload(report: dict, case: str, logical: list[float], tag: str) -> None:
    require(report.get("schema") == 1, f"{tag}: wrong schema {report.get('schema')!r}")
    cfg = get_path(report, "config", label=tag)
    require(isinstance(cfg, dict), f"{tag}: missing config")

    # Warnings (such as window-not-active, warm-up draw mismatch, or hover mismatch) make a
    # timed run unusable for a budget verdict under canvas-plan.md §2.1, so fail validation (exit 2).
    warnings = report.get("warnings", [])
    require(isinstance(warnings, list) and len(warnings) == 0, f"{tag}: non-empty warnings: {warnings}")

    if case in ("start", "start-shell", "start-home"):
        require(report.get("kind") == "start", f"{tag}: expected kind=start")
        require(cfg.get("runs") == 10, f"{tag}: expected runs=10")
        require(cfg.get("window_logical") == logical, f"{tag}: wrong config.window_logical")
        if case == "start":
            require(cfg.get("shell") is False and not cfg.get("home"), f"{tag}: expected bare start")
        elif case == "start-shell":
            require(cfg.get("shell") is True and not cfg.get("home"), f"{tag}: expected shell start")
        else:
            require(cfg.get("home") is True, f"{tag}: expected home=true")
            require(cfg.get("recent") == UB1_HOME_RECENT, f"{tag}: expected recent={UB1_HOME_RECENT}")
            require(
                num_path(cfg, "preview_primitives", label=f"{tag}.preview_primitives") > 0,
                f"{tag}: preview_primitives must be > 0",
            )
        return

    require(cfg.get("window_logical") == logical, f"{tag}: wrong config.window_logical")
    if case == "idle-shell":
        require(report.get("kind") == "idle", f"{tag}: expected kind=idle")
        require(cfg.get("shell") is True, f"{tag}: expected config.shell=true")
        require(cfg.get("docs") == 2, f"{tag}: expected config.docs=2")
        require(cfg.get("modified") is True, f"{tag}: expected config.modified=true")
        require(num_path(cfg, "seconds", label=f"{tag}.seconds") >= 10.0, f"{tag}: seconds < 10")
        return

    frames = get_path(report, "frames", label=tag)
    require(isinstance(frames, dict), f"{tag}: missing frames")
    unmeasured = num_path(frames, "unmeasured", label=f"{tag}.frames.unmeasured")
    require(unmeasured == 0.0, f"{tag}: frames.unmeasured={unmeasured} (must be 0)")
    drawn = num_path(frames, "drawn", label=f"{tag}.frames.drawn")
    require(drawn > 0.0, f"{tag}: frames.drawn must be > 0")

    if case.endswith("-shell"):
        # pan-1k-shell, zoom-1k-shell, hover-1k-shell, pan-10k-shell, zoom-10k-shell
        script_name, sheet_name, _ = case.split("-", 2)
        require(report.get("kind") == "run", f"{tag}: expected kind=run")
        require(cfg.get("shell") is True, f"{tag}: expected config.shell=true")
        require(cfg.get("script") == script_name, f"{tag}: expected script={script_name}")
        require(cfg.get("sheet") == sheet_name, f"{tag}: expected sheet={sheet_name}")
        require(cfg.get("frames") == 600 and cfg.get("warmup") == 60, f"{tag}: wrong frames/warmup")
        require(cfg.get("diagnostic_trace") is True, f"{tag}: diagnostic_trace missing")
        require(drawn == 600.0, f"{tag}: expected frames.drawn == 600, got {drawn}")
        return

    require(report.get("kind") == "ui", f"{tag}: expected kind=ui")
    expected_ui = {
        "menus-1k": ("menus", "1k", 240, 20, None),
        "panels-1k": ("panels", "1k", 180, 20, None),
        "popovers-1k": ("popovers", "1k", 240, 20, None),
        "dialogs-1k": ("dialogs", "1k", 120, 20, None),
        "chrome-hover-1k": ("chrome-hover", "1k", 600, 60, None),
        "instrument-drag-1k": ("instrument-drag", "1k", 600, 60, None),
        "resize-1k": ("resize", "1k", 600, 60, None),
        "tabs-1k": ("tabs", "1k", 60, 10, 2),
        "tabs-10k": ("tabs", "10k", 60, 10, 2),
        "theme-1k": ("theme", "1k", 600, 60, None),
        "theme-10k": ("theme", "10k", 600, 60, None),
        "open-10k": ("open", "10k", 5, 1, None),
        "save-10k": ("save", "10k", 20, 2, None),
        "autosave-10k": ("autosave", "10k", 20, 2, None),
    }
    script_name, sheet_name, iters, warmup, docs = expected_ui[case]
    require(cfg.get("script") == script_name, f"{tag}: expected script={script_name}")
    require(cfg.get("sheet") == sheet_name, f"{tag}: expected sheet={sheet_name}")
    require(
        cfg.get("iterations") == iters and cfg.get("warmup") == warmup,
        f"{tag}: expected iterations={iters}, warmup={warmup}",
    )
    if docs is not None:
        require(cfg.get("docs") == docs, f"{tag}: expected docs={docs}")
        require(drawn == float(iters), f"{tag}: expected frames.drawn == {iters}, got {drawn}")


def read_log(attempt: Path, name: str) -> str:
    path = attempt / name
    require(path.is_file(), f"missing test log {name}")
    return path.read_text(encoding="utf-8")


def parse_libtest(attempt: Path, name: str, label: str, minimum: int) -> tuple[bool, str, tuple[int, int]]:
    text = read_log(attempt, name)
    matches = re.findall(r"test result: (\w+)\. (\d+) passed; (\d+) failed", text)
    require(len(matches) > 0, f"{name}: no libtest result line found")
    total_passed = sum(int(m[1]) for m in matches)
    total_failed = sum(int(m[2]) for m in matches)
    all_ok = all(m[0] == "ok" for m in matches)
    ok = all_ok and total_failed == 0 and total_passed >= minimum
    detail = f"{total_passed} passed, {total_failed} failed (need >= {minimum} passed, 0 failed)"
    return ok, f"{label}: {detail}", (total_passed, total_failed)


def parse_scale_log(attempt: Path) -> tuple[bool, str, tuple[int, int, int]]:
    text = read_log(attempt, "scale-tests.txt")
    oks = re.findall(r"^test (\S+) \.\.\. ok", text, re.MULTILINE)
    bad = re.findall(r"^test (\S+) \.\.\. (?!ok|skipped)", text, re.MULTILINE)
    skipped = re.findall(r"^test (\S+) \.\.\. skipped", text, re.MULTILINE)
    require(bool(oks or bad), "scale-tests.txt: no test lines found")
    ok = len(oks) >= MIN_SCALE_TESTS and len(bad) == 0
    detail = (
        f"UB8/UTC-scale (tests/scale.rs): {len(oks)} ok, {len(bad)} failed, {len(skipped)} skipped "
        f"(need >= {MIN_SCALE_TESTS} ok, 0 failed)"
    )
    return ok, detail, (len(oks), len(bad), len(skipped))


def evaluate(attempt: Path) -> tuple[list[str], bool, str]:
    attr = load_attribute_module()

    expected = expected_schedule()
    for name in ("planned-order.txt", "order.txt"):
        path = attempt / name
        require(path.is_file(), f"missing {name}")
        actual = path.read_text(encoding="utf-8").splitlines()
        require(actual == expected, f"{name}: schedule does not match frozen 23x10x2 rotation")

    for name in ("binary-before.sha256", "binary-after.sha256"):
        require((attempt / name).is_file(), f"missing {name}")
    before_sha = (attempt / "binary-before.sha256").read_text(encoding="utf-8").splitlines()
    after_sha = (attempt / "binary-after.sha256").read_text(encoding="utf-8").splitlines()
    require(len(before_sha) == 1 and before_sha == after_sha, "binary SHA-256 mismatch")

    lines = [
        f"U5.6 Orion Reference Summary ({attempt.name})",
        f"Binary SHA-256: {before_sha[0]}",
        "",
        "Automated invariant and scenario suites:",
    ]
    all_passed = True

    def record(label: str, ok: bool, detail: str) -> bool:
        nonlocal all_passed
        if not ok:
            all_passed = False
        lines.append(f"{'PASS' if ok else 'FAIL':6s} {label}: {detail}")
        return ok

    test_summaries: dict[str, tuple[bool, str]] = {}
    for key, filename, label, minimum in (
        ("app_lib", "app-lib-tests.txt", "Full omnia-app lib tests (UINV1-UINV14 + UTC-*)", MIN_APP_LIB_TESTS),
        ("uinv", "uinv-app-tests.txt", "UINV1-UINV14 named app lib tests", MIN_UINV_APP_TESTS),
        ("focus", "focus-tests.txt", "UINV12/UINV3 focus tests (tests/focus.rs)", MIN_FOCUS_TESTS),
        ("undo", "doc-undo-tests.txt", "U2.1 doc history cursor & undo tests", MIN_DOC_UNDO_TESTS),
        ("bench", "bench-ui-tests.txt", "Headless omnia-bench ui:: driver tests", MIN_BENCH_UI_TESTS),
    ):
        ok, _, counts = parse_libtest(attempt, filename, label, minimum)
        record(label, ok, f"{counts[0]} passed, {counts[1]} failed (need >= {minimum})")
        test_summaries[key] = (ok, f"{counts[0]} passed, {counts[1]} failed")

    scale_ok, scale_desc, scale_counts = parse_scale_log(attempt)
    record("UB8/UTC-scale headless (Linux)", scale_ok, scale_desc.split(": ", 1)[1])
    lines.append("INFO   UB8 Windows goldens (1.0, 1.25, 1.5) & live window parity: PENDING (run windows-goldens.ps1 / RC3)")
    test_summaries["scale"] = (
        scale_ok,
        f"{scale_counts[0]} ok, {scale_counts[1]} failed, {scale_counts[2]} skipped (Linux)",
    )

    # Per-budget markdown summary accumulators across both scales.
    md_cells: dict[str, dict[int, str]] = {f"UB{i}": {} for i in range(1, 11)}
    md_pass: dict[str, bool] = {f"UB{i}": True for i in range(1, 11)}

    def mark_budget(bid: str, ok: bool) -> None:
        if not ok:
            md_pass[bid] = False

    for scale, logical in SCALES:
        lines.append("")
        lines.append(f"s{scale} ({int(logical[0])}x{int(logical[1])} logical, {scale}% scale):")
        scale_ok_all = True
        bucket: dict[str, list[dict]] = {case: [] for case in CASES}
        refreshes: list[float] = []

        for rep in range(1, REPS + 1):
            for case in CASES:
                tag = f"s{scale}/rep{rep:02d}-{case}"
                for suffix in (".json", ".before.txt", ".after.txt"):
                    require((attempt / f"{tag}{suffix}").is_file(), f"missing {tag}{suffix}")
                try:
                    report = json.loads((attempt / f"{tag}.json").read_text(encoding="utf-8"))
                except json.JSONDecodeError as err:
                    raise ValidationError(f"{tag}.json: invalid JSON: {err}") from err
                refresh = verify_env(report, case, scale, logical, tag)
                verify_workload(report, case, logical, tag)
                if refresh is not None:
                    refreshes.append(refresh)
                bucket[case].append(report)

        require(len(refreshes) > 0, f"s{scale}: no windowed reports found for refresh_hz")
        # Use the highest observed refresh rate (smallest refresh interval) for the strictest limit.
        strict_refresh_interval_ms = 1000.0 / max(refreshes)

        def record_scale(bid: str, label: str, ok: bool, detail: str) -> bool:
            nonlocal scale_ok_all
            if not ok:
                scale_ok_all = False
            mark_budget(bid, ok)
            return record(label, ok, detail)

        # ---- UB1: Cold start & Home startup ----
        plain = [num_path(r, "metrics", "start_ms", "median", label=f"s{scale}.start") for r in bucket["start"]]
        shell = [num_path(r, "metrics", "start_ms", "median", label=f"s{scale}.start-shell") for r in bucket["start-shell"]]
        home = [num_path(r, "metrics", "start_ms", "median", label=f"s{scale}.start-home") for r in bucket["start-home"]]
        plain_med = statistics.median(plain)
        shell_med = statistics.median(shell)
        home_med = statistics.median(home)
        share = shell_med - plain_med

        record_scale("UB1", "UB1 start < 400 ms", plain_med < UB1_START_MS, fmt_med_range(plain, "ms"))
        record_scale("UB1", "UB1 start --shell < 400 ms", shell_med < UB1_START_MS, fmt_med_range(shell, "ms"))
        record_scale("UB1", "UB1 shell share <= 80 ms", share <= UB1_SHELL_SHARE_MS, f"{share:.3f} ms")
        record_scale("UB1", "UB1 start --home --recent 20 < 400 ms", home_med < UB1_HOME_MS, fmt_med_range(home, "ms"))
        md_cells["UB1"][scale] = (
            f"shell `{shell_med:.1f} ms` (share `{share:.1f} ms`), "
            f"home `{home_med:.1f} ms`"
        )

        # ---- UB2: Responsiveness (menus, panels, popovers, dialogs, tabs at 1k) ----
        ub2_parts = []
        for case in ("menus-1k", "panels-1k", "popovers-1k", "dialogs-1k", "tabs-1k"):
            runs = bucket[case]
            dtp = [num_path(r, "metrics", "dirty_to_present_ms", "p99", label=f"s{scale}.{case}.d2p") for r in runs]
            frm = [num_path(r, "metrics", "frame_ms", "p99", label=f"s{scale}.{case}.frame") for r in runs]
            case_refreshes = [
                1000.0 / num_path(r, "environment", "refresh_hz", label=f"s{scale}.{case}.refresh")
                for r in runs
            ]
            case_limit_ms = min(case_refreshes)
            dtp_med = statistics.median(dtp)
            frm_med = statistics.median(frm)
            record_scale(
                "UB2",
                f"UB2 {case} d2p p99 <= {case_limit_ms:.3f} ms",
                dtp_med <= case_limit_ms,
                fmt_med_range(dtp, "ms"),
            )
            record_scale(
                "UB2",
                f"UB2/B3 {case} frame p99 < {B3_FRAME_P99_MS} ms",
                frm_med < B3_FRAME_P99_MS,
                fmt_med_range(frm, "ms"),
            )
            short = case.removesuffix("-1k")
            ub2_parts.append(f"{short} `{dtp_med:.2f}`")
        tabs_1k_uinv8 = all(
            get_path(r, "details", "uinv8_preserved", label=f"s{scale}.tabs-1k.uinv8") is True
            for r in bucket["tabs-1k"]
        )
        record_scale(
            "UB2",
            "UB2/UINV8 tabs-1k state preserved",
            tabs_1k_uinv8,
            f"{sum(1 for r in bucket['tabs-1k'] if r['details']['uinv8_preserved'])}/10",
        )
        md_cells["UB2"][scale] = f"d2p p99 (ms, limit `{strict_refresh_interval_ms:.2f}`): " + ", ".join(ub2_parts)

        # ---- UB3: Isolation ----
        for case in ("menus-1k", "chrome-hover-1k", "instrument-drag-1k"):
            runs = bucket[case]
            sp = [num_path(r, "metrics", "shell_sheet_paints", label=f"s{scale}.{case}.shell_sheet_paints") for r in runs]
            mod_ok = all(
                num_path(r, "metrics", "modality_paints", label=f"s{scale}.{case}.mod_paints")
                <= num_path(r, "details", "modality_switches", label=f"s{scale}.{case}.mod_switches")
                for r in runs
            )
            record_scale("UB3", f"UB3 {case} shell_sheet_paints == 0", max(sp) == 0.0, f"max={int(max(sp))}")
            record_scale("UB3", f"UB3 {case} modality_paints <= switches (UQ15)", mod_ok, "ok" if mod_ok else "exceeded")
        drag_travel = [
            num_path(r, "details", "frame_x", "travel", label=f"s{scale}.instrument-drag-1k.travel")
            for r in bucket["instrument-drag-1k"]
        ]
        record_scale(
            "UB3",
            f"UB3/UTC-instrument drag travel >= {UB3_DRAG_PX:.0f} px",
            min(drag_travel) >= UB3_DRAG_PX - 1.0,
            f"min={min(drag_travel):.1f} px",
        )
        resize_pf = [
            num_path(r, "metrics", "max_sheet_paints_per_frame", label=f"s{scale}.resize-1k.max_pf")
            for r in bucket["resize-1k"]
        ]
        record_scale(
            "UB3",
            "UB3 resize-1k sheet paints/frame <= 1",
            max(resize_pf) <= 1.0,
            f"max={int(max(resize_pf))}",
        )
        hover_sp = [
            num_path(r, "metrics", "sheet_paints", label=f"s{scale}.hover-1k-shell.sheet_paints")
            for r in bucket["hover-1k-shell"]
        ]
        record_scale(
            "UB3",
            "UB3/INV11 hover-1k-shell sheet_paints == 0",
            max(hover_sp) == 0.0,
            f"max={int(max(hover_sp))}",
        )
        max_iso = int(
            max(
                max(r["metrics"]["shell_sheet_paints"] for r in bucket["menus-1k"]),
                max(r["metrics"]["shell_sheet_paints"] for r in bucket["chrome-hover-1k"]),
                max(r["metrics"]["shell_sheet_paints"] for r in bucket["instrument-drag-1k"]),
                max(hover_sp),
            )
        )
        md_cells["UB3"][scale] = f"shell/hover sheet paints `{max_iso}`, resize max `{int(max(resize_pf))}`/frame"

        # ---- UB4: Idle (bench idle --shell writes shell.* fields, not details.*) ----
        idle_runs = bucket["idle-shell"]
        idle_frames = [num_path(r, "metrics", "frames", label=f"s{scale}.idle.frames") for r in idle_runs]
        idle_renders = [num_path(r, "metrics", "renders", label=f"s{scale}.idle.renders") for r in idle_runs]
        idle_state_ok = all(
            get_path(r, "shell", "modified_docs", label=f"s{scale}.idle.shell.modified_docs") == 1
            and get_path(r, "shell", "toasts", label=f"s{scale}.idle.shell.toasts") == 0
            and get_path(r, "shell", "toast_timer_armed", label=f"s{scale}.idle.shell.toast_timer_armed") is False
            and get_path(r, "shell", "autosave_timer_armed", label=f"s{scale}.idle.shell.autosave_timer_armed") is True
            for r in idle_runs
        )
        record_scale(
            "UB4",
            "UB4 idle-shell 0 frames, 0 renders, autosave armed",
            max(idle_frames) == 0.0 and max(idle_renders) == 0.0 and idle_state_ok,
            f"max_frames={int(max(idle_frames))}, max_renders={int(max(idle_renders))}, state={'ok' if idle_state_ok else 'bad'}",
        )
        md_cells["UB4"][scale] = f"`{int(max(idle_frames))}` frames, `{int(max(idle_renders))}` renders"

        # ---- UB5 + shell-hosted B3 / B4 / B5 / B10 ----
        max_ours_all = 0
        motion_notes = []
        for case, frame_limit, max_limit, refresh_limit, budget_tag in (
            ("pan-1k-shell", B3_FRAME_P99_MS, B5_1K_MAX_MS, 1.5, "B3"),
            ("zoom-1k-shell", B3_FRAME_P99_MS, B5_1K_MAX_MS, 1.5, "B3"),
            ("hover-1k-shell", B3_FRAME_P99_MS, B5_1K_MAX_MS, 1.5, "B3"),
            ("pan-10k-shell", B4_FRAME_P99_MS, B5_10K_MAX_MS, 2.5, "B4"),
            ("zoom-10k-shell", B4_FRAME_P99_MS, B5_10K_MAX_MS, 2.5, "B4"),
        ):
            runs = bucket[case]
            ours = [num_path(r, "metrics", "allocs_per_frame", "ours", "max", label=f"s{scale}.{case}.ours") for r in runs]
            frm = [num_path(r, "metrics", "frame_ms", "p99", label=f"s{scale}.{case}.frame_p99") for r in runs]
            worst_f = [num_path(r, "metrics", "max_frame_ms", label=f"s{scale}.{case}.max_frame") for r in runs]
            readouts = [num_path(r, "details", "view_renders", "readouts", label=f"s{scale}.{case}.readouts") for r in runs]
            max_ours_all = max(max_ours_all, int(max(ours)))

            attrs = [attr.attribute(r, limit=refresh_limit) for r in runs]
            usable = sum(1 for a in attrs if a["usable"])
            counted = sum(a["counted"] for a in attrs if a["usable"])
            compositor = sum(a["compositor"] for a in attrs if a["usable"])
            attr_ok = usable == REPS and counted == 0

            record_scale(
                "UB5",
                f"UB5/B10 {case} allocs_per_frame.ours == 0 (readouts >= {UB5_MIN_READOUTS})",
                max(ours) == 0.0 and min(readouts) >= UB5_MIN_READOUTS,
                f"max={int(max(ours))}, min_readouts={int(min(readouts))}",
            )
            record_scale("UB5", f"UB5/{budget_tag} {case} frame p99 < {frame_limit} ms", statistics.median(frm) < frame_limit, fmt_med_range(frm, "ms"))
            record_scale("UB5", f"UB5/B5 {case} max_frame_ms <= {max_limit} ms", max(worst_f) <= max_limit, f"worst={max(worst_f):.3f} ms")
            record_scale(
                "UB5",
                f"UB5/{budget_tag} {case} 0 counted intervals > {refresh_limit}R",
                attr_ok,
                f"usable={usable}/{REPS}, counted={counted}, compositor={compositor}",
            )
            if case == "hover-1k-shell":
                mismatches = [num_path(r, "details", "hover_mismatches", label=f"s{scale}.hover.mismatches") for r in runs]
                nets = [num_path(r, "details", "net_highlight_frames", label=f"s{scale}.hover.nets") for r in runs]
                record_scale(
                    "UB5",
                    "UB5 hover-1k-shell target accuracy & NetHighlight",
                    max(mismatches) == 0.0 and min(nets) > 0.0,
                    f"max_mismatches={int(max(mismatches))}, min_net_frames={int(min(nets))}",
                )
            motion_notes.append(f"{case.removesuffix('-shell')} `{statistics.median(frm):.2f} ms`")
        md_cells["UB5"][scale] = f"ours max `{max_ours_all}`; p99: " + ", ".join(motion_notes)

        # ---- UB6: Tab switching between two 10k sheets ----
        # Deviation documented for UH4 (carried from U2.8.md:48): TabsDriver invokes ws.next_tab at
        # frame boundaries inside on_next_frame and records dirty_to_present_ms (invalidation to
        # present) plus synchronous dispatch_ms; mid-frame input arrival wait is not measured.
        tabs10 = bucket["tabs-10k"]
        t10_dtp = [num_path(r, "metrics", "dirty_to_present_ms", "p99", label=f"s{scale}.tabs-10k.d2p") for r in tabs10]
        t10_disp = [num_path(r, "metrics", "dispatch_ms", "p99", label=f"s{scale}.tabs-10k.dispatch") for r in tabs10]
        t10_uinv8 = all(
            get_path(r, "details", "uinv8_preserved", label=f"s{scale}.tabs-10k.uinv8") is True
            for r in tabs10
        )
        record_scale(
            "UB6",
            f"UB6 tabs-10k dirty_to_present_ms p99 < {UB6_TABS_10K_MS:.0f} ms (frame-boundary dispatch; UH4 note)",
            statistics.median(t10_dtp) < UB6_TABS_10K_MS,
            f"d2p {fmt_med_range(t10_dtp, 'ms')} (dispatch p99 {fmt_med_range(t10_disp, 'ms')})",
        )
        record_scale(
            "UB6",
            "UB6/UINV8 tabs-10k state preserved",
            t10_uinv8,
            f"{sum(1 for r in tabs10 if r['details']['uinv8_preserved'])}/10",
        )
        md_cells["UB6"][scale] = (
            f"d2p `{statistics.median(t10_dtp):.2f} ms` "
            f"(dispatch `{statistics.median(t10_disp):.2f} ms`), UINV8 `{'10/10' if t10_uinv8 else 'FAIL'}`"
        )

        # ---- UB7: Theme switching (1k and 10k) ----
        ub7_parts = []
        for case, limit_r, key in (
            ("theme-1k", UB7_1K_REFRESHES, "present_intervals_over_2_refreshes"),
            ("theme-10k", UB7_10K_REFRESHES, "present_intervals_over_2_5_refreshes"),
        ):
            runs = bucket[case]
            switches = [num_path(r, "metrics", "theme_switches", label=f"s{scale}.{case}.switches") for r in runs]
            windows = [num_path(r, "metrics", "switch_windows", label=f"s{scale}.{case}.windows") for r in runs]
            over = [num_path(r, "metrics", key, label=f"s{scale}.{case}.{key}") for r in runs]
            worst = [
                num_path(r, "metrics", "switch_max_present_interval_refreshes", label=f"s{scale}.{case}.worst")
                for r in runs
            ]
            mismatches = [num_path(r, "metrics", "theme_mismatches", label=f"s{scale}.{case}.mismatches") for r in runs]
            paints = [get_path(r, "metrics", "sheet_paints_per_switch", label=f"s{scale}.{case}.paints") for r in runs]
            for idx, p in enumerate(paints, start=1):
                require(isinstance(p, dict), f"s{scale}/rep{idx:02d}-{case}.sheet_paints_per_switch must be dict")
            paints_ok = all(p.get("min") == 1 and p.get("max") == 1 for p in paints)

            record_scale(
                "UB7",
                f"UB7 {case} 0 intervals > {limit_r}R ({UB7_SWITCHES} windows/rep)",
                min(switches) == UB7_SWITCHES and min(windows) == UB7_SWITCHES and max(over) == 0.0,
                f"max_over={int(max(over))}, worst={fmt_med_range(worst, 'R')}",
            )
            record_scale(
                "UB7",
                f"UB7/UTC-theme {case} 0 mismatches, exact 1 sheet paint/switch",
                max(mismatches) == 0.0 and paints_ok,
                f"max_mismatches={int(max(mismatches))}, paints_ok={paints_ok}",
            )
            ub7_parts.append(f"{case.removeprefix('theme-')} `{statistics.median(worst):.2f}R` (`{int(max(over))}` over)")
        if not test_summaries["uinv"][0]:
            mark_budget("UB7", False)
        md_cells["UB7"][scale] = ", ".join(ub7_parts)

        # ---- UB9: Memory (1x 10k < 300 MB, 2x 10k < 450 MB) ----
        one_10k_peaks: list[float] = []
        for case in ("pan-10k-shell", "zoom-10k-shell", "theme-10k", "open-10k", "save-10k"):
            one_10k_peaks.extend(
                num_path(r, "metrics", "memory_mb", label=f"s{scale}.{case}.memory_mb")
                for r in bucket[case]
            )
        two_10k_mems = [
            num_path(r, "metrics", "memory_mb", label=f"s{scale}.tabs-10k.memory_mb")
            for r in tabs10
        ]
        record_scale(
            "UB9",
            f"UB9/B9 shell + 1x 10k memory < {UB9_ONE_10K_MB:.0f} MB",
            max(one_10k_peaks) < UB9_ONE_10K_MB,
            f"peak={max(one_10k_peaks):.3f} MB (median {fmt_med_range(one_10k_peaks, 'MB')})",
        )
        record_scale(
            "UB9",
            f"UB9 shell + 2x 10k memory < {UB9_TWO_10K_MB:.0f} MB",
            max(two_10k_mems) < UB9_TWO_10K_MB,
            f"peak={max(two_10k_mems):.3f} MB ({fmt_med_range(two_10k_mems, 'MB')})",
        )
        md_cells["UB9"][scale] = (
            f"1×10k peak `{max(one_10k_peaks):.1f} MB`; "
            f"2×10k peak `{max(two_10k_mems):.1f} MB`"
        )

        # ---- UB10: File work never stalls the UI (open-10k, save-10k, autosave-10k) ----
        open10_worst = []
        for idx, r in enumerate(bucket["open-10k"], start=1):
            tag = f"s{scale}/rep{idx:02d}-open-10k"
            mf = num_path(r, "metrics", "max_frame_ms", label=f"{tag}.max_frame_ms")
            pi = num_path(r, "metrics", "max_present_interval_ms", label=f"{tag}.max_present_interval_ms")
            sg = num_path(r, "metrics", "step_gap_ms", "max", label=f"{tag}.step_gap_ms.max")
            open10_worst.append(max(mf, pi, sg))
        record_scale(
            "UB10",
            f"UB10/B5 open-10k worst UI frame/gap <= {UB10_OPEN_10K_MS:.1f} ms",
            max(open10_worst) <= UB10_OPEN_10K_MS,
            f"worst={max(open10_worst):.3f} ms, median={fmt_med_range(open10_worst, 'ms')}",
        )

        save10 = [
            num_path(r, "metrics", "ui_stall_ms", "p99", label=f"s{scale}.save-10k.ui_stall_ms.p99")
            for r in bucket["save-10k"]
        ]
        record_scale(
            "UB10",
            f"UB10 save-10k ui_stall_ms p99 < {UB10_SAVE_10K_MS:.1f} ms",
            statistics.median(save10) < UB10_SAVE_10K_MS,
            fmt_med_range(save10, "ms"),
        )

        auto10 = [
            num_path(r, "metrics", "ui_stall_ms", "p99", label=f"s{scale}.autosave-10k.ui_stall_ms.p99")
            for r in bucket["autosave-10k"]
        ]
        auto_checks_ok = all(
            get_path(r, "details", "gesture_predicate_active_during_drag", label=f"s{scale}.auto.gesture") is True
            and get_path(r, "details", "autosave_timer_armed_while_dirty", label=f"s{scale}.auto.armed") is True
            and get_path(r, "details", "autosave_timer_cleared_after_clean", label=f"s{scale}.auto.cleared") is True
            for r in bucket["autosave-10k"]
        )
        record_scale(
            "UB10",
            f"UB10/UINV9 autosave-10k ui_stall_ms p99 < {UB10_SAVE_10K_MS:.1f} ms + guards",
            statistics.median(auto10) < UB10_SAVE_10K_MS and auto_checks_ok,
            f"{fmt_med_range(auto10, 'ms')}, guards={'ok' if auto_checks_ok else 'FAIL'}",
        )
        md_cells["UB10"][scale] = (
            f"open worst `{max(open10_worst):.1f} ms`, "
            f"save p99 `{statistics.median(save10):.1f} ms`, "
            f"autosave p99 `{statistics.median(auto10):.1f} ms`"
        )

        # ---- UB8: Scale factors (reflect actual Orion scale result + pending Windows goldens) ----
        if not scale_ok or not scale_ok_all:
            mark_budget("UB8", False)
        orion_status = "pass" if scale_ok_all else "FAIL"
        md_cells["UB8"][scale] = (
            f"Orion `{scale}%` {orion_status}; headless `scale.rs` `{scale_counts[0]}` ok; "
            f"Windows goldens & live window parity pending (`RC3`)"
        )

    lines.append("")
    lines.append(f"U5.6 Orion gate (UB8 Windows goldens pending RC3): {'PASS' if all_passed else 'FAIL'}")

    md_lines = [
        "| Budget | Target (`ui-plan.md` §2) | Orion `100%` (`1920×1080`) | Orion `125%` (`1536×864`) | Result |",
        "| --- | --- | --- | --- | :---: |",
    ]
    targets = {
        "UB1": "Cold start `< 400 ms`; shell share `<= 80 ms`; Home (20 recent) `< 400 ms`",
        "UB2": "Menus/panels/popovers/dialogs/tabs (`1k`): d2p p99 `<= 1R`, frame p99 `< 16.7 ms`",
        "UB3": "Isolation: `0` shell/hover sheet paints (`UQ15`), resize `<= 1`/frame, `200 px` drag",
        "UB4": "Idle (`2` docs, `1` modified, `10 s`): `0` frames, `0` renders, autosave armed",
        "UB5": "Zero warm Omnia allocs (`pan`/`zoom`/`hover` `1k` & `10k`) + `B3`/`B4`/`B5`",
        "UB6": "Tab switch (`2×10k`): `< 50 ms` p99 (`d2p`, frame-boundary dispatch), `UINV8` preserved",
        "UB7": "Theme switch: `0` over `2.0R` (`1k`) / `2.5R` (`10k`), `1` sheet paint, `UINV1`",
        "UB8": "Scale factors (`100%`, `125%`, `150%` & live change; Windows goldens in `RC3`)",
        "UB9": "Memory: `< 300 MB` (shell + `1×10k`), `< 450 MB` (shell + `2×10k`)",
        "UB10": "File I/O (`10k`): open worst `<= 50 ms`, save & autosave p99 `< 33.3 ms` + `UINV9`",
    }
    for i in range(1, 11):
        bid = f"UB{i}"
        if bid == "UB8":
            verdict = "**PENDING (Windows RC3)**" if md_pass[bid] else "**MISS**"
        else:
            verdict = "**PASS**" if md_pass[bid] else "**MISS**"
        md_lines.append(
            f"| **{bid}** | {targets[bid]} | {md_cells[bid][100]} | {md_cells[bid][125]} | {verdict} |"
        )
    return lines, all_passed, "\n".join(md_lines) + "\n"


def main(argv: list[str]) -> int:
    markdown_out: Path | None = None
    args = argv[1:]
    if len(args) == 3 and args[1] == "--markdown":
        attempt = Path(args[0])
        markdown_out = Path(args[2])
    elif len(args) == 1:
        attempt = Path(args[0])
    else:
        print("Usage: python3 -B summarize.py ATTEMPT_DIR [--markdown OUT.md]", file=sys.stderr)
        return 2

    try:
        lines, passed, md = evaluate(attempt)
    except ValidationError as err:
        print(f"VALIDATION ERROR: {err}")
        return 2
    except Exception as err:  # pragma: no cover - defensive guard so crashes never look like FAIL
        print(f"VALIDATION ERROR: unexpected exception: {err}", file=sys.stderr)
        return 2

    if markdown_out is not None:
        markdown_out.write_text(md, encoding="utf-8")
    print("\n".join(lines))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
