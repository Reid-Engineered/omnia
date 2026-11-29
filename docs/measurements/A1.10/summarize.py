"""Summarize a frozen 10-pass A1.10 agent campaign archive (raw.tar.gz).

Reads the archive path argument, defaulting to ``raw.tar.gz`` beside this file.
Verifies the frozen case list (``inspect_summary_10k``, ``preview_move_100_10k``),
exact pass coverage (``01`` through ``10``), and 100 observations per invocation.
Computes nearest-rank p50, p99, max, and mean per pass, then reports the median
and range across the 10 passes, Criterion median estimates parsed from
``*.stdout.txt`` when present, and peak extra heap memory against B9 (300 MB).

This script never certifies a budget on its own: AB1 and AB2 compliance require a
complete campaign on Orion under canvas-plan section 2.1 and separate human review.
"""
import csv
import io
import re
import statistics
import sys
import tarfile
from pathlib import Path

root = Path(__file__).parent
AB1_INSPECT_LIMIT_MS = 5.0
AB2_PREVIEW_LIMIT_MS = 25.0
B9_LIMIT_MB = 300.0
EXPECTED_CASES = ("inspect_summary_10k", "preview_move_100_10k")
EXPECTED_PASSES = {f"{i:02d}" for i in range(1, 11)}
EXPECTED_ROWS = 100

CRITERION_RE = re.compile(
    r"^(inspect_summary_10k|preview_move_100_10k)\s+time:\s+"
    r"\[([0-9.]+)\s+(\S+)\s+([0-9.]+)\s+(\S+)\s+([0-9.]+)\s+(\S+)\]"
)


def to_ms(value: float, unit: str) -> float:
    if unit == "ns":
        return value / 1e6
    if unit in ("\u00b5s", "us"):
        return value / 1e3
    if unit == "ms":
        return value
    if unit == "s":
        return value * 1e3
    raise ValueError(f"unsupported Criterion time unit: {unit}")


def nearest_rank(sorted_vals: list[int], pct: int) -> int:
    idx = (len(sorted_vals) * pct + 99) // 100 - 1
    return sorted_vals[idx]


def fmt_range_int(vals: list[int]) -> str:
    lo, hi = min(vals), max(vals)
    return str(lo) if lo == hi else f"{lo}..{hi}"


def main() -> None:
    archive_path = Path(sys.argv[1]) if len(sys.argv) > 1 else root / "raw.tar.gz"
    groups: dict[str, list[tuple[float, float, float, float]]] = {}
    mem: dict[str, list[tuple[int, int, int, int, int, int]]] = {}
    passes: dict[str, set[str]] = {}
    criterion_est_ms: dict[str, list[float]] = {}

    with tarfile.open(archive_path) as archive:
        for member in sorted(archive.getmembers(), key=lambda m: m.name):
            if member.name.endswith(".stdout.txt"):
                raw_bytes = archive.extractfile(member).read()
                encoding = "utf-16" if raw_bytes.startswith((b"\xff\xfe", b"\xfe\xff")) else "utf-8"
                text = raw_bytes.decode(encoding, errors="replace")
                for line in text.splitlines():
                    m = CRITERION_RE.match(line.strip())
                    if m:
                        case = m.group(1)
                        est = to_ms(float(m.group(4)), m.group(5))
                        criterion_est_ms.setdefault(case, []).append(est)
                continue

            if not member.name.endswith(".csv"):
                continue

            rows = list(csv.DictReader(io.TextIOWrapper(archive.extractfile(member), encoding="utf-8")))
            assert len(rows) == EXPECTED_ROWS, (
                f"{member.name}: expected {EXPECTED_ROWS} rows, got {len(rows)}"
            )
            stem = Path(member.name).stem
            pass_id, case = stem.split("-", 1)
            assert pass_id in EXPECTED_PASSES, f"invalid pass: {stem}"
            assert case in EXPECTED_CASES, f"unexpected case: {stem}"
            seen = passes.setdefault(case, set())
            assert pass_id not in seen, f"duplicate pass: {stem}"
            seen.add(pass_id)

            probe_tuples = {
                (
                    int(r["doc_live_heap_bytes"]),
                    int(r["peak_extra_heap_bytes"]),
                    int(r["response_live_heap_bytes"]),
                    int(r["call_allocs"]),
                    int(r["request_json_bytes"]),
                    int(r["response_json_bytes"]),
                )
                for r in rows
            }
            assert len(probe_tuples) == 1, f"{member.name}: inconsistent probe columns {probe_tuples}"
            probe = next(iter(probe_tuples))
            mem.setdefault(case, []).append(probe)

            values = sorted(int(row["ns"]) for row in rows)
            p50_ms = nearest_rank(values, 50) / 1e6
            p99_ms = nearest_rank(values, 99) / 1e6
            max_ms = values[-1] / 1e6
            mean_ms = statistics.mean(values) / 1e6
            groups.setdefault(case, []).append((p50_ms, p99_ms, max_ms, mean_ms))
            print(
                f"{stem}: p50_ms={p50_ms:.6f} p99_ms={p99_ms:.6f} "
                f"max_ms={max_ms:.6f} mean_ms={mean_ms:.6f} "
                f"peak_extra_bytes={probe[1]} call_allocs={probe[3]}"
            )

    assert set(groups) == set(EXPECTED_CASES), (
        f"frozen case set mismatch: missing={sorted(set(EXPECTED_CASES) - set(groups))} "
        f"extra={sorted(set(groups) - set(EXPECTED_CASES))}"
    )
    assert all(passes.get(case) == EXPECTED_PASSES for case in EXPECTED_CASES), (
        "passes must be exactly 01-10 for every case"
    )

    print("\nMemory and wire sizes (across 10 passes):")
    for case in EXPECTED_CASES:
        probes = mem[case]
        doc_live = [p[0] for p in probes]
        peak_extra = [p[1] for p in probes]
        resp_live = [p[2] for p in probes]
        allocs = [p[3] for p in probes]
        req_bytes = {p[4] for p in probes}
        resp_bytes = {p[5] for p in probes}
        assert len(req_bytes) == 1, f"{case}: inconsistent request_json_bytes {req_bytes}"
        assert len(resp_bytes) == 1, f"{case}: inconsistent response_json_bytes {resp_bytes}"
        max_peak_mib = max(peak_extra) / (1024 * 1024)
        max_peak_mb = max(peak_extra) / 1e6
        print(
            f"  {case}: doc_live_heap_bytes={fmt_range_int(doc_live)} "
            f"peak_extra_heap_bytes={fmt_range_int(peak_extra)} "
            f"({max_peak_mib:.2f} MiB / {max_peak_mb:.2f} MB vs B9 {B9_LIMIT_MB:.0f} MB) "
            f"response_live_heap_bytes={fmt_range_int(resp_live)} "
            f"call_allocs={fmt_range_int(allocs)} "
            f"request_json_bytes={next(iter(req_bytes))} "
            f"response_json_bytes={next(iter(resp_bytes))}"
        )

    print("\nMedian of 10 passes (nearest-rank per pass, n=100 observations/pass):")
    for case in EXPECTED_CASES:
        runs = groups[case]
        assert len(runs) == 10
        p50s = [r[0] for r in runs]
        p99s = [r[1] for r in runs]
        med_p50 = statistics.median(p50s)
        med_p99 = statistics.median(p99s)
        crit = criterion_est_ms.get(case, [])
        crit_str = (
            f" criterion_median_est_ms={statistics.median(crit):.6f} "
            f"({min(crit):.6f}..{max(crit):.6f})"
            if len(crit) == 10
            else ""
        )
        line = (
            f"{case}: median_p50_ms={med_p50:.6f} "
            f"p50_range_ms={min(p50s):.6f}..{max(p50s):.6f} "
            f"median_p99_ms={med_p99:.6f} p99_range_ms={min(p99s):.6f}..{max(p99s):.6f} "
            f"mean_ms={statistics.mean(r[3] for r in runs):.6f} max_ms={max(r[2] for r in runs):.6f}"
            f"{crit_str}"
        )
        if case == "inspect_summary_10k":
            cmp = (
                f"median_p99 < {AB1_INSPECT_LIMIT_MS:.1f} ms"
                if med_p99 < AB1_INSPECT_LIMIT_MS
                else f"median_p99 >= {AB1_INSPECT_LIMIT_MS:.1f} ms"
            )
            line += f" ab1_comparison={cmp} (not a gate verdict until Orion section 2.1 conditions verified)"
        elif case == "preview_move_100_10k":
            cmp = (
                f"median_p99 < {AB2_PREVIEW_LIMIT_MS:.1f} ms"
                if med_p99 < AB2_PREVIEW_LIMIT_MS
                else f"median_p99 >= {AB2_PREVIEW_LIMIT_MS:.1f} ms"
            )
            line += f" ab2_comparison={cmp} (not a gate verdict until Orion section 2.1 conditions verified)"
        print(line)


if __name__ == "__main__":
    main()
