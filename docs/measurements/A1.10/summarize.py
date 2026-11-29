"""Summarize and validate a frozen 10-pass A1.10 agent campaign archive (raw.tar.gz).

Reads the archive path argument, defaulting to ``raw.tar.gz`` beside this file.
Performs explicit runtime validation (never ``assert``, so ``python -O`` /
``PYTHONOPTIMIZE`` cannot bypass any check):
  - frozen case set (``inspect_summary_10k``, ``preview_move_100_10k``),
  - exact pass coverage (``01`` through ``10``) with 100 observations per pass,
  - ``planned-order.txt`` matches the frozen 20-invocation rotating schedule and
    ``order.txt`` matches ``planned-order.txt`` 1-for-1,
  - before and after condition snapshots exist for every invocation,
  - separate uninstrumented-latency CSVs and ``agent-mem-probe`` CSVs agree on
    ``request_json_bytes`` and ``response_json_bytes``.

Computes nearest-rank p50, p99, max, and mean per pass, then reports the median
and range across the 10 passes, Criterion median estimates parsed from
``*.stdout.txt`` when present, and allocator-tracked heap probe figures in bytes
and MiB (1 MiB = 1,048,576 bytes, matching ``omnia-bench``'s ``memory_mb``).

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
MIB = 1024 * 1024
EXPECTED_CASES = ("inspect_summary_10k", "preview_move_100_10k")
EXPECTED_PASSES = {f"{i:02d}" for i in range(1, 11)}
EXPECTED_ROWS = 100

CRITERION_RE = re.compile(
    r"^(inspect_summary_10k|preview_move_100_10k)\s+time:\s+"
    r"\[([0-9.]+)\s+(\S+)\s+([0-9.]+)\s+(\S+)\s+([0-9.]+)\s+(\S+)\]"
)


def check(condition: bool, message: str) -> None:
    if not condition:
        raise SystemExit(f"VALIDATION ERROR: {message}")


def decode_text(raw_bytes: bytes) -> str:
    encoding = "utf-16" if raw_bytes.startswith((b"\xff\xfe", b"\xfe\xff")) else "utf-8-sig"
    return raw_bytes.decode(encoding, errors="replace")


def to_ms(value: float, unit: str) -> float:
    if unit == "ns":
        return value / 1e6
    if unit in ("\u00b5s", "us"):
        return value / 1e3
    if unit == "ms":
        return value
    if unit == "s":
        return value * 1e3
    raise SystemExit(f"VALIDATION ERROR: unsupported Criterion time unit: {unit}")


def nearest_rank(sorted_vals: list[int], pct: int) -> int:
    idx = (len(sorted_vals) * pct + 99) // 100 - 1
    return sorted_vals[idx]


def expected_schedule() -> list[str]:
    schedule: list[str] = []
    for p in range(1, 11):
        for offset in range(len(EXPECTED_CASES)):
            case = EXPECTED_CASES[(p - 1 + offset) % len(EXPECTED_CASES)]
            schedule.append(f"{p:02d}-{case}")
    return schedule


def main() -> None:
    archive_path = Path(sys.argv[1]) if len(sys.argv) > 1 else root / "raw.tar.gz"
    check(archive_path.is_file(), f"archive not found: {archive_path}")

    groups: dict[str, list[tuple[float, float, float, float]]] = {}
    latency_wire: dict[str, set[tuple[int, int]]] = {}
    mem_probes: dict[str, tuple[int, int, int, int, int, int]] = {}
    passes: dict[str, set[str]] = {}
    criterion_est_ms: dict[str, list[float]] = {}
    planned_lines: list[str] | None = None
    order_tags: list[str] | None = None
    before_tags: set[str] = set()
    after_tags: set[str] = set()

    with tarfile.open(archive_path) as archive:
        for member in sorted(archive.getmembers(), key=lambda m: m.name):
            if not member.isfile():
                continue
            name = Path(member.name).name
            extracted = archive.extractfile(member)
            check(extracted is not None, f"failed to read member: {member.name}")
            raw_bytes = extracted.read()

            if name == "planned-order.txt":
                planned_lines = [ln.strip() for ln in decode_text(raw_bytes).splitlines() if ln.strip()]
                continue

            if name == "order.txt":
                lines = [ln.strip() for ln in decode_text(raw_bytes).splitlines() if ln.strip()]
                tags: list[str] = []
                for ln in lines:
                    parts = ln.split()
                    check(len(parts) >= 2, f"malformed order.txt line: {ln!r}")
                    tags.append(parts[-1])
                order_tags = tags
                continue

            if name.endswith(".before.json") or name.endswith(".before.txt"):
                before_tags.add(name.rsplit(".before.", 1)[0])
                continue

            if name.endswith(".after.json") or name.endswith(".after.txt"):
                after_tags.add(name.rsplit(".after.", 1)[0])
                continue

            if name.endswith(".stdout.txt"):
                text = decode_text(raw_bytes)
                for line in text.splitlines():
                    m = CRITERION_RE.match(line.strip())
                    if m:
                        case = m.group(1)
                        est = to_ms(float(m.group(4)), m.group(5))
                        criterion_est_ms.setdefault(case, []).append(est)
                continue

            if not name.endswith(".csv"):
                continue

            stem = Path(name).stem
            rows = list(csv.DictReader(io.StringIO(decode_text(raw_bytes))))

            if stem.startswith("memory-"):
                case = stem[len("memory-") :]
                check(case in EXPECTED_CASES, f"unexpected memory probe case: {stem}")
                check(case not in mem_probes, f"duplicate memory probe CSV: {stem}")
                check(len(rows) == 1, f"{member.name}: expected 1 memory probe row, got {len(rows)}")
                row = rows[0]
                check(row.get("case") == case, f"{member.name}: row case {row.get('case')!r} != {case!r}")
                probe = (
                    int(row["doc_live_heap_bytes"]),
                    int(row["peak_extra_heap_bytes"]),
                    int(row["call_artifacts_live_heap_bytes"]),
                    int(row["call_allocs"]),
                    int(row["request_json_bytes"]),
                    int(row["response_json_bytes"]),
                )
                check(all(v >= 0 for v in probe), f"{member.name}: negative value in probe {probe}")
                mem_probes[case] = probe
                continue

            check(len(rows) == EXPECTED_ROWS, f"{member.name}: expected {EXPECTED_ROWS} rows, got {len(rows)}")
            samples = [int(row["sample"]) for row in rows]
            check(
                samples == list(range(EXPECTED_ROWS)),
                f"{member.name}: expected sample indices 0..{EXPECTED_ROWS - 1}, got {samples[:5]}..{samples[-5:]}",
            )
            check("-" in stem, f"invalid latency CSV name: {stem}")
            pass_id, case = stem.split("-", 1)
            check(pass_id in EXPECTED_PASSES, f"invalid pass: {stem}")
            check(case in EXPECTED_CASES, f"unexpected case: {stem}")
            seen = passes.setdefault(case, set())
            check(pass_id not in seen, f"duplicate pass: {stem}")
            seen.add(pass_id)

            wire_pairs = {
                (int(row["request_json_bytes"]), int(row["response_json_bytes"]))
                for row in rows
            }
            check(len(wire_pairs) == 1, f"{member.name}: inconsistent wire byte sizes {wire_pairs}")
            latency_wire.setdefault(case, set()).update(wire_pairs)

            values = sorted(int(row["ns"]) for row in rows)
            check(values[0] >= 0, f"{member.name}: negative observation {values[0]}")
            p50_ms = nearest_rank(values, 50) / 1e6
            p99_ms = nearest_rank(values, 99) / 1e6
            max_ms = values[-1] / 1e6
            mean_ms = statistics.mean(values) / 1e6
            groups.setdefault(case, []).append((p50_ms, p99_ms, max_ms, mean_ms))
            print(
                f"{stem}: p50_ms={p50_ms:.6f} p99_ms={p99_ms:.6f} "
                f"max_ms={max_ms:.6f} mean_ms={mean_ms:.6f}"
            )

    expected_order = expected_schedule()
    check(planned_lines is not None, "missing planned-order.txt in archive")
    check(order_tags is not None, "missing order.txt in archive")
    check(
        planned_lines == expected_order,
        f"planned-order.txt mismatch: expected {expected_order}, got {planned_lines}",
    )
    check(
        order_tags == expected_order,
        f"order.txt mismatch against planned-order.txt: expected {expected_order}, got {order_tags}",
    )

    expected_tag_set = set(expected_order)
    missing_before = sorted(expected_tag_set - before_tags)
    missing_after = sorted(expected_tag_set - after_tags)
    check(not missing_before, f"missing before condition snapshots: {missing_before}")
    check(not missing_after, f"missing after condition snapshots: {missing_after}")

    check(
        set(groups) == set(EXPECTED_CASES),
        f"frozen case set mismatch: missing={sorted(set(EXPECTED_CASES) - set(groups))} "
        f"extra={sorted(set(groups) - set(EXPECTED_CASES))}",
    )
    for case in EXPECTED_CASES:
        check(
            passes.get(case) == EXPECTED_PASSES,
            f"case {case}: passes must be exactly 01-10, got {sorted(passes.get(case, set()))}",
        )
        check(len(latency_wire.get(case, set())) == 1, f"case {case}: inconsistent wire sizes across passes")
        check(case in mem_probes, f"missing separate memory probe CSV for {case}")
        lat_pair = next(iter(latency_wire[case]))
        mem_pair = (mem_probes[case][4], mem_probes[case][5])
        check(
            lat_pair == mem_pair,
            f"case {case}: latency wire bytes {lat_pair} != memory probe wire bytes {mem_pair}",
        )

    print("\nSeparate memory probe (agent-mem-probe binary; allocator-tracked heap bytes, 1 MiB = 1,048,576 B):")
    for case in EXPECTED_CASES:
        doc_live, peak_extra, artifacts_live, allocs, req_b, resp_b = mem_probes[case]
        print(
            f"  {case}: doc_live_heap_bytes={doc_live} ({doc_live / MIB:.2f} MiB) "
            f"peak_extra_heap_bytes={peak_extra} ({peak_extra / MIB:.2f} MiB) "
            f"call_artifacts_live_heap_bytes={artifacts_live} ({artifacts_live / MIB:.4f} MiB) "
            f"call_allocs={allocs} request_json_bytes={req_b} response_json_bytes={resp_b}"
        )

    print("\nMedian of 10 uninstrumented passes (nearest-rank per pass, n=100 observations/pass):")
    for case in EXPECTED_CASES:
        runs = groups[case]
        check(len(runs) == 10, f"case {case}: expected 10 runs, got {len(runs)}")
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
