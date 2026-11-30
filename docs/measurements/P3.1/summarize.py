"""Summarize and validate a P3.1 campaign attempt directory.

Usage: python3 summarize.py <attempt-dir>

Validates the frozen schedule (11 timed cases x 10 rotating repetitions,
planned-order.txt == order.txt), per-case sample counts, the AB2 memory
probe, and (when present) the B1 start report and the pan/zoom sheet reports
(B9 memory_mb, INV7 allocs_per_frame.ours.max). Prints the median of run
p99s and the run-p99 range per case (canvas-plan.md section 2.1) and a
threshold comparison per budget.

This script never certifies a budget: PB1-PB5, B1, B9, UB10, AB2 and INV7
hold only when a complete attempt on the Orion reference machine under
section 2.1 conditions is accepted by the owner at HP1.
"""
import csv
import json
import math
import statistics
import sys
from pathlib import Path

CASES = [
    ("pb1_builtin_init", 100),
    ("pb2_opart_opamp", 100),
    ("pb2_opart_1mib", 100),
    ("pb3_olib_500_index", 100),
    ("pb3_dir_500_index", 100),
    ("pb4_save_embedded_10k", 100),
    ("pb4_save_unmodelled_10k", 100),
    ("pb4_load_embedded_10k", 100),
    ("pb4_load_unmodelled_10k", 100),
    ("pb5_set_param_embedded_10k", 1000),
    ("preview_move_100_10k", 100),
]
REPS = 10


def check(cond, msg):
    if not cond:
        raise SystemExit(f"VALIDATION ERROR: {msg}")


def nearest_rank(sorted_vals, pct):
    return sorted_vals[(len(sorted_vals) * pct + 99) // 100 - 1]


def expected_schedule():
    names = [c for c, _ in CASES]
    out = []
    for rep in range(1, REPS + 1):
        for slot in range(len(names)):
            out.append(f"rep{rep:02d}-{names[(rep - 1 + slot) % len(names)]}")
    return out


def number(value, label):
    check(type(value) in (int, float) and math.isfinite(value) and value >= 0,
          f"{label}: expected finite nonnegative number")
    return value


def gui_schedule():
    return [f"s{scale}/rep{rep:02d}-{('start', 'pan', 'zoom')[(rep - 1 + slot) % 3]}"
            for scale in (100, 125) for rep in range(1, 11) for slot in range(3)]


def reference_gui(attempt):
    expected = gui_schedule()
    for name in ("gui-planned-order.txt", "gui-order.txt"):
        check((attempt / name).read_text().splitlines() == expected, f"{name}: wrong GUI schedule")
    before = (attempt / "binaries-before.sha256").read_text().splitlines()
    after = (attempt / "binaries-after.sha256").read_text().splitlines()
    check(len(before) == 5 and before == after, "five binary hashes must be preserved")
    check((attempt / "raw/memory-preview_move_100_10k.csv").is_file(), "missing AB2 memory probe")
    lines = []
    for scale, logical in ((100, [1920, 1080]), (125, [1536, 864])):
        values = {key: [] for key in ("start", "pan", "zoom")}
        for rep in range(1, 11):
            for script in values:
                tag = f"s{scale}/rep{rep:02d}-{script}"
                report = json.loads((attempt / f"{tag}.json").read_text())
                cfg = report["config"]
                check(report["schema"] == 1, f"{tag}: wrong schema")
                check(cfg["window_logical"] == logical, f"{tag}: wrong window size")
                for phase in ("before", "after"):
                    check((attempt / f"{tag}.{phase}.txt").is_file(), f"{tag}: missing conditions {phase}")
                if script == "start":
                    check(report["kind"] == "start" and cfg["sheet"] == "empty" and cfg["runs"] == 10,
                          f"{tag}: wrong start workload")
                    samples = report["samples_ms"]
                    check(len(samples) == 10, f"{tag}: expected 10 starts")
                    for sample in samples:
                        number(sample, tag)
                    median = number(report["metrics"]["start_ms"]["median"], tag)
                    check(abs(median - statistics.median(samples)) <= 0.001, f"{tag}: inconsistent start median")
                    values[script].append(median)
                    continue
                env = report["environment"]
                check(report["kind"] == "run" and cfg["sheet"] == "embedded-10k" and cfg["script"] == script
                      and cfg["frames"] == 120 and cfg["warmup"] == 20, f"{tag}: wrong workload")
                check(env["os"] == "linux" and env["fullscreen"] is True
                      and env["scale_factor"] == scale / 100 and env["viewport_device"] == [1920, 1080]
                      and env["viewport_logical"] == logical and 59 <= number(env["refresh_hz"], tag) <= 61,
                      f"{tag}: wrong reference viewport")
                gpu = env["gpu"]
                check(gpu["is_software_emulated"] is False and "HD Graphics 620" in gpu["device_name"]
                      and "Mesa" in gpu["driver_name"], f"{tag}: wrong reference adapter")
                metrics = report["metrics"]
                allocs = number(metrics["allocs_per_frame"]["ours"]["max"], tag)
                memory = number(metrics["memory_mb"], tag)
                values[script].append((allocs, memory))
        starts = values["start"]
        lines.append(f"B1 s{scale}: {'PASS' if max(starts) < 400 else 'FAIL'} "
                     f"(start medians range {min(starts):.3f}..{max(starts):.3f} ms)")
        for script in ("pan", "zoom"):
            allocs = max(v[0] for v in values[script])
            memory = max(v[1] for v in values[script])
            lines.append(f"INV7/B9 s{scale} {script}: {'PASS' if allocs == 0 and memory < 300 else 'FAIL'} "
                         f"(worst allocs={allocs}, memory_mb={memory})")
    return lines


def main():
    check(len(sys.argv) in (2, 3) and (len(sys.argv) == 2 or sys.argv[2] == "--reference"),
          "usage: summarize.py <attempt-dir> [--reference]")
    reference = len(sys.argv) == 3
    attempt = Path(sys.argv[1])
    raw = attempt / "raw"
    check(raw.is_dir(), f"missing raw/ in {attempt}")

    planned_file = attempt / "planned-order.txt"
    order_file = attempt / "order.txt"
    check(planned_file.is_file(), "missing planned-order.txt")
    check(order_file.is_file(), "missing order.txt")
    planned = [ln.strip() for ln in planned_file.read_text(encoding="utf-8-sig").splitlines() if ln.strip() and not ln.startswith("#")]
    order_tags = []
    for ln in order_file.read_text(encoding="utf-8-sig").splitlines():
        if ln.strip() and not ln.startswith("#"):
            order_tags.append(ln.split()[-1])
    expected = expected_schedule()
    check(planned == expected, "planned-order.txt does not match the frozen rotating schedule")
    check(order_tags == expected, "order.txt does not match planned-order.txt 1-for-1")

    stats = {}
    for case, want_rows in CASES:
        runs = []
        for rep in range(1, REPS + 1):
            path = raw / f"rep{rep:02d}-{case}.csv"
            check(path.is_file(), f"missing {path.name}")
            rows = list(csv.DictReader(path.open(newline="", encoding="utf-8-sig")))
            check(len(rows) == want_rows, f"{path.name}: expected {want_rows} rows, got {len(rows)}")
            check([int(r["sample"]) for r in rows] == list(range(want_rows)), f"{path.name}: sample indices not 0..{want_rows - 1}")
            vals = sorted(int(r["ns"]) for r in rows)
            check(vals[0] >= 0, f"{path.name}: negative observation")
            runs.append((nearest_rank(vals, 50) / 1e6, nearest_rank(vals, 99) / 1e6, vals[-1] / 1e6))
        p99s = [r[1] for r in runs]
        stats[case] = {
            "median_p99": statistics.median(p99s),
            "min_p99": min(p99s),
            "max_p99": max(p99s),
            "median_p50": statistics.median([r[0] for r in runs]),
        }

    def cmp_line(label, ok, detail):
        return f"{label}: {'PASS' if ok else 'FAIL'} ({detail})"

    lines = ["P3.1 campaign summary (threshold comparisons only; HP1 certifies)", ""]
    for case, _ in CASES:
        s = stats[case]
        lines.append(
            f"{case}: median_p99_ms={s['median_p99']:.6f} range_ms={s['min_p99']:.6f}..{s['max_p99']:.6f} median_p50_ms={s['median_p50']:.6f}"
        )
    lines.append("")
    lines.append(cmp_line("PB1 pb1_builtin_init < 1 ms", stats["pb1_builtin_init"]["median_p99"] < 1.0, f"median_p99={stats['pb1_builtin_init']['median_p99']:.6f} ms"))
    for case in ("pb2_opart_opamp", "pb2_opart_1mib"):
        lines.append(cmp_line(f"PB2 {case} < 5 ms", stats[case]["median_p99"] < 5.0, f"median_p99={stats[case]['median_p99']:.6f} ms"))
    for case in ("pb3_olib_500_index", "pb3_dir_500_index"):
        lines.append(cmp_line(f"PB3 {case} < 50 ms", stats[case]["median_p99"] < 50.0, f"median_p99={stats[case]['median_p99']:.6f} ms"))
    save = stats["pb4_save_embedded_10k"]["median_p99"]
    lines.append(cmp_line("PB4/UB10 pb4_save_embedded_10k < 33.3 ms", save < 33.3, f"median_p99={save:.6f} ms"))
    emb = stats["pb4_load_embedded_10k"]["median_p99"]
    base = stats["pb4_load_unmodelled_10k"]["median_p99"]
    check(base > 0, "PB4 load baseline must be positive")
    delta = (emb - base) / base * 100.0
    lines.append(cmp_line("PB4 load embedded < +5% over unmodelled", delta < 5.0, f"embedded={emb:.6f} ms baseline={base:.6f} ms delta={delta:+.2f}%"))
    lines.append(cmp_line("PB5 pb5_set_param_embedded_10k < 0.05 ms", stats["pb5_set_param_embedded_10k"]["median_p99"] < 0.05, f"median_p99={stats['pb5_set_param_embedded_10k']['median_p99']:.6f} ms"))
    ab2 = stats["preview_move_100_10k"]["median_p99"]
    lines.append(cmp_line("AB2 preview_move_100_10k < 25 ms", ab2 < 25.0, f"median_p99={ab2:.6f} ms"))

    mem_file = raw / "memory-preview_move_100_10k.csv"
    if mem_file.is_file():
        rows = list(csv.DictReader(mem_file.open(newline="", encoding="utf-8-sig")))
        check(len(rows) == 1, "memory probe CSV must have exactly 1 row")
        peak = int(rows[0]["peak_extra_heap_bytes"])
        check(peak >= 0, "negative peak extra heap")
        lines.append(f"AB2 peak extra heap: {peak} B ({peak / 1048576:.2f} MiB), recorded against B9 (< 300 MiB sheet total)")
    else:
        lines.append("AB2 peak extra heap: NOT MEASURED (memory probe CSV missing)")

    if reference:
        lines.extend(reference_gui(attempt))
        print("\n".join(lines))
        return

    b1_file = attempt / "b1-start.json"
    if b1_file.is_file():
        b1 = json.loads(b1_file.read_text(encoding="utf-8-sig"))
        median = number(b1["metrics"]["start_ms"]["median"], "start median")
        lines.append(cmp_line("B1 cold start median < 400 ms", median < 400.0, f"median={median:.3f} ms max={float(b1['metrics']['start_ms']['max']):.3f} ms sheet={b1['config']['sheet']}"))
    else:
        lines.append("B1 cold start: NOT MEASURED (b1-start.json missing; GUI bench start not run)")

    for script in ("pan", "zoom"):
        f = attempt / f"inv7-{script}.json"
        if not f.is_file():
            lines.append(f"INV7/B9 {script}: NOT MEASURED (inv7-{script}.json missing)")
            continue
        rep = json.loads(f.read_text(encoding="utf-8-sig"))
        ours_max = number(rep["metrics"]["allocs_per_frame"]["ours"]["max"], "allocs max")
        mem = rep["metrics"].get("memory_mb")
        mem_s = f" memory_mb={mem}" if mem is not None else " memory_mb=not-reported (headless)"
        b9_ok = (mem is not None and number(mem, "memory_mb") < 300.0)
        lines.append(cmp_line(f"INV7 {script} allocs_per_frame.ours.max == 0", ours_max == 0.0, f"max={ours_max}{mem_s}"))
        if mem is not None:
            lines.append(cmp_line(f"B9 {script} memory_mb < 300", b9_ok, f"memory_mb={mem}"))

    print("\n".join(lines))


if __name__ == "__main__":
    main()
