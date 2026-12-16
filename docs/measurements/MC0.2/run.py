#!/usr/bin/env python3
"""MC0.2 run script: functional probes, comparison with hand counts, diagnostic timing.

Usage:
  bash build.sh <work-dir>                   # once: builds every harness into <work-dir>
  python3 -I run.py <work-dir> [--no-bench]  # writes traces/, results.csv, bench.csv, conditions

Everything it writes lands next to this script. Timing is diagnostic only (AGENTS.md hard
rule 3): no number here certifies a budget. The bench schedule is fixed before any run:
BENCH_REPS repetitions, candidate order rotated by one each repetition (order.txt).
"""

import csv
import json
import os
import pathlib
import platform
import subprocess
import sys
import time

HERE = pathlib.Path(__file__).resolve().parent
PROBES = HERE / "probes"
TRACES = HERE / "traces"

CANDIDATES = ["avr8js", "simavr", "litz-avr", "avr8rs", "avr-emulator"]
UNSUPPORTED = [
    "u-reserved-0001",
    "u-reserved-ffff",
    "u-eijmp",
    "u-des",
    "u-elpm",
    "u-spm-zplus",
    "u-sts-unmapped",
    "u-clkpr",
]
# probe -> (cycle limit, extra args)
FUNCTIONAL = {
    "mctc3": (100, []),
    "loopback": (12, ["--loopback"]),
    "inject": (12, ["--inject", "3"]),
    "reset": (5, []),
    **{u: (12, []) for u in UNSUPPORTED},
}
# Extra traces: (candidate, trace name, probe, limit, args). AVR8js with its constructor default
# of 8192 bytes SRAM instead of the ATmega328P's 2048, to show the reset-SP dependency.
EXTRA = [("avr8js", "reset-default-sram", "reset", 5, ["--sram", "8192"])]
BENCH_CYCLES = 10_000_000  # MCK2 per-run maximum
BENCH_REPS = 10


def command(work, cand):
    rust = work / "rust-target" / "release"
    return {
        "avr8js": ["node", str(HERE / "harness" / "avr8js" / "probe.mjs")],
        "simavr": [str(work / "simavr-probe")],
        "litz-avr": [str(rust / "litz")],
        "avr8rs": [str(rust / "avr8rs")],
        "avr-emulator": [str(rust / "avremu")],
    }[cand]


def run(work, cand, image, limit, extra):
    cmd = command(work, cand) + [str(image), str(limit), *extra]
    t0 = time.perf_counter_ns()
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=600)
    wall = time.perf_counter_ns() - t0
    return p, wall


def parse(text):
    return [json.loads(line) for line in text.splitlines() if line.startswith("{")]


def end_of(rows):
    return next((r for r in rows if r["kind"] == "end"), {})


def classify_unsupported(rows):
    traps = [r for r in rows if r["kind"] == "trap"]
    if traps:
        return "trap", traps[0]["detail"]
    e = end_of(rows)
    return "silent", f"pc={e.get('pc')} cycle={e.get('cycle')} clkpr={e.get('clkpr')}"


def compare(probe, rows, expected):
    e = end_of(rows)
    regs = e.get("regs", {})
    if probe == "mctc3":
        want = [(r["cycle"], r["state"]) for r in expected["mctc3"]["pb5"]]
        got = [(r["cycle"], r["state"]) for r in rows if r["kind"] == "edge" and r["cycle"] <= 100]
        if got == want:
            return "match", "edges identical to hand count through cycle 100"
        rises = [c for c, s in got if s == "1"]
        falls = [c for c, s in got if s == "0" and c > 2]
        period = rises[1] - rises[0] if len(rises) > 1 else None
        high = falls[0] - rises[0] if rises and falls else None
        first = next((i for i, (a, b) in enumerate(zip(got, want)) if a != b), min(len(got), len(want)))
        return "differs", (
            f"period {period} high {high}; first divergence row {first}: "
            f"got {got[first] if first < len(got) else None} want {want[first] if first < len(want) else None}"
        )
    if probe in ("loopback", "inject", "reset"):
        want = expected[probe]["regs"]
        diff = {k: (regs.get(k), v) for k, v in want.items() if regs.get(k) != v}
        if not diff:
            return "match", "registers equal hand count"
        return "differs", "; ".join(f"{k} got {g} want {w}" for k, (g, w) in diff.items())
    return classify_unsupported(rows)


def conditions(tag):
    lines = [f"# {tag} {time.strftime('%Y-%m-%dT%H:%M:%S%z')}", platform.platform()]
    for cmd in (
        ["sysctl", "-n", "machdep.cpu.brand_string", "hw.ncpu", "hw.memsize"],
        ["sysctl", "-n", "vm.loadavg"],
        ["pmset", "-g", "batt"],
        ["pmset", "-g", "therm"],
        ["node", "--version"],
        ["cc", "--version"],
        ["rustc", "--version"],
    ):
        try:
            lines.append("$ " + " ".join(cmd))
            lines.append(subprocess.run(cmd, capture_output=True, text=True).stdout.strip())
        except OSError as err:
            lines.append(f"unavailable: {err}")
    (HERE / f"conditions-{tag}.txt").write_text("\n".join(lines) + "\n")


def main():
    work = pathlib.Path(sys.argv[1]).resolve()
    bench = "--no-bench" not in sys.argv
    expected = json.loads((PROBES / "expected.json").read_text())
    if bench:
        conditions("before")

    results = []
    for cand in CANDIDATES:
        (TRACES / cand).mkdir(parents=True, exist_ok=True)
        for probe, (limit, extra) in FUNCTIONAL.items():
            p, _ = run(work, cand, PROBES / f"{probe}.bin", limit, extra)
            (TRACES / cand / f"{probe}.jsonl").write_text(p.stdout)
            if p.stderr.strip():
                (TRACES / cand / f"{probe}.stderr.txt").write_text(p.stderr)
            rows = parse(p.stdout)
            verdict, detail = compare(probe, rows, expected)
            results.append(
                {"candidate": cand, "probe": probe, "exit": p.returncode, "verdict": verdict, "detail": detail}
            )
    for cand, name, probe, limit, extra in EXTRA:
        p, _ = run(work, cand, PROBES / f"{probe}.bin", limit, extra)
        (TRACES / cand / f"{name}.jsonl").write_text(p.stdout)
        verdict, detail = compare(probe, parse(p.stdout), expected)
        results.append({"candidate": cand, "probe": name, "exit": p.returncode, "verdict": verdict, "detail": detail})
    with open(HERE / "results.csv", "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=["candidate", "probe", "exit", "verdict", "detail"])
        w.writeheader()
        w.writerows(results)
    for r in results:
        print(f"{r['candidate']:13} {r['probe']:16} {r['verdict']:8} {r['detail']}")

    if bench:
        order, rows = [], []
        for rep in range(BENCH_REPS):
            k = rep % len(CANDIDATES)
            seq = CANDIDATES[k:] + CANDIDATES[:k]
            order.append(f"{rep} " + " ".join(seq))
            for cand in seq:
                # startup: process launch to exit with a zero-cycle budget
                p0, wall0 = run(work, cand, PROBES / "mctc3.bin", 0, ["--bench"])
                p, wall = run(work, cand, PROBES / "mctc3.bin", BENCH_CYCLES, ["--bench"])
                b = parse(p.stdout)[0]
                rows.append(
                    {
                        "rep": rep,
                        "candidate": cand,
                        "startup_wall_ns": wall0,
                        "run_wall_ns": wall,
                        "setup_ns": b["setup_ns"],
                        "run_ns": b["run_ns"],
                        "cycles": b["cycles"],
                        "instructions": b["instructions"],
                        "edges": b["edges"],
                    }
                )
        (HERE / "order.txt").write_text("\n".join(order) + "\n")
        with open(HERE / "bench.csv", "w", newline="") as f:
            w = csv.DictWriter(f, fieldnames=list(rows[0]))
            w.writeheader()
            w.writerows(rows)
        for cand in CANDIDATES:
            mine = sorted(rows, key=lambda r: r["run_ns"])
            mine = [r for r in mine if r["candidate"] == cand]
            runs = sorted(r["run_ns"] for r in mine)
            starts = sorted(r["startup_wall_ns"] for r in mine)
            med = (runs[4] + runs[5]) / 2
            smed = (starts[4] + starts[5]) / 2
            print(
                f"{cand:13} median {BENCH_CYCLES / med * 1e3:8.2f} Mcycle/s "
                f"(range {BENCH_CYCLES / runs[-1] * 1e3:.2f}-{BENCH_CYCLES / runs[0] * 1e3:.2f}); "
                f"startup median {smed / 1e6:.1f} ms (range {starts[0] / 1e6:.1f}-{starts[-1] / 1e6:.1f})"
            )
        conditions("after")


if __name__ == "__main__":
    os.chdir(HERE)
    main()
