"""Summarize and validate a frozen 10-pass paired C5.2 campaign archive (`raw.tar.gz`)."""

from __future__ import annotations

import csv
import io
import statistics
import sys
import tarfile
from pathlib import Path

CASES: tuple[tuple[str, str, int], ...] = (
    ("cb1_doc_10k_wire_add", "CB1", 1000),
    ("cb1_doc_10k_wire_delete", "CB1", 1000),
    ("cb1_doc_chain_20k_add", "CB1", 1000),
    ("cb1_doc_chain_20k_delete", "CB1", 1000),
    ("cb1_doc_label_bridge_add", "CB1", 1000),
    ("cb1_doc_label_bridge_delete", "CB1", 1000),
    ("cq7_largest_net_10k_split", "CQ7", 100),
    ("cq7_large_hub_split_10k", "CQ7", 100),
    ("cq7_wire_only_20k_split", "CQ7", 100),
    ("c52_cycle_20k_nontree_delete", "C5.2", 1000),
    ("c52_batch_delete_50_chain_20k", "C5.2", 200),
    ("c52_batch_delete_50_cycle_20k", "C5.2", 200),
)


def nearest_rank(sorted_ns: list[int], pct: int) -> float:
    idx = (len(sorted_ns) * pct + 99) // 100 - 1
    return sorted_ns[idx] / 1e6


def read_members(path: Path) -> dict[str, bytes]:
    members: dict[str, bytes] = {}
    if path.is_dir():
        raw_dir = path / "raw" if (path / "raw").is_dir() else path
        for p in raw_dir.iterdir():
            if p.is_file():
                members[p.name] = p.read_bytes()
        return members
    with tarfile.open(path, "r:gz") as tf:
        for m in tf.getmembers():
            if m.isfile():
                name = Path(m.name).name
                if name in members:
                    raise SystemExit(f"VALIDATION ERROR: duplicate archive member {name}")
                f = tf.extractfile(m)
                if f is not None:
                    members[name] = f.read()
    return members


def parse_csv(raw: bytes, expected_n: int, tag: str) -> tuple[list[int], list[int]]:
    text = raw.decode("utf-8")
    rows = list(csv.DictReader(io.StringIO(text)))
    if len(rows) != expected_n:
        raise SystemExit(f"VALIDATION ERROR: {tag} expected {expected_n} rows, got {len(rows)}")
    circ = [int(r["ns"]) for r in rows]
    apply = [int(r["apply_ns"]) for r in rows]
    return circ, apply


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("Usage: python3 docs/measurements/C5.2/summarize.py <raw.tar.gz|attempt-dir>")
    members = read_members(Path(sys.argv[1]))
    for req in ("machine.txt", "preserved.txt", "planned-order.txt", "order.txt"):
        if req not in members or not members[req].strip():
            raise SystemExit(f"VALIDATION ERROR: missing or empty {req}")

    planned = [line.strip() for line in members["planned-order.txt"].decode().splitlines() if line.strip()]
    executed = [line.strip().split()[-1] for line in members["order.txt"].decode().splitlines() if line.strip()]
    if planned != executed:
        raise SystemExit(f"VALIDATION ERROR: executed order ({len(executed)}) != planned order ({len(planned)})")
    if len(planned) != 10 * 2 * len(CASES):
        raise SystemExit(f"VALIDATION ERROR: expected {20 * len(CASES)} invocations, got {len(planned)}")

    dev_mode = "DEV_MODE" in members
    print(f"C5.2 paired summary ({'NON-REFERENCE DEV' if dev_mode else 'ORION REFERENCE'}) — 10 interleaved rotating passes")
    print()
    print("| Case | Group | Baseline `Doc::apply` med p99 [min..max] (ms) | Candidate `Doc::apply` med p99 [min..max] (ms) | Delta p99 (ms / %) | Base p50 -> Cand p50 (ms) | Base `Circuit` p99 -> Cand `Circuit` p99 (ms) |")
    print("| --- | --- | --- | --- | --- | --- | --- |")

    for name, group, n_obs in CASES:
        base_apply_p99, cand_apply_p99 = [], []
        base_apply_p50, cand_apply_p50 = [], []
        base_circ_p99, cand_circ_p99 = [], []
        for p in range(1, 11):
            for mode in ("baseline", "candidate"):
                tag = f"{p:02d}-{mode}-{name}"
                for suffix in (".csv", ".before.txt", ".after.txt"):
                    if f"{tag}{suffix}" not in members:
                        raise SystemExit(f"VALIDATION ERROR: missing {tag}{suffix}")
                circ, apply = parse_csv(members[f"{tag}.csv"], n_obs, tag)
                circ.sort()
                apply.sort()
                if mode == "baseline":
                    base_apply_p99.append(nearest_rank(apply, 99))
                    base_apply_p50.append(nearest_rank(apply, 50))
                    base_circ_p99.append(nearest_rank(circ, 99))
                else:
                    cand_apply_p99.append(nearest_rank(apply, 99))
                    cand_apply_p50.append(nearest_rank(apply, 50))
                    cand_circ_p99.append(nearest_rank(circ, 99))

        b_p99 = statistics.median(base_apply_p99)
        c_p99 = statistics.median(cand_apply_p99)
        b_p50 = statistics.median(base_apply_p50)
        c_p50 = statistics.median(cand_apply_p50)
        bc_p99 = statistics.median(base_circ_p99)
        cc_p99 = statistics.median(cand_circ_p99)
        delta_ms = c_p99 - b_p99
        delta_pct = (delta_ms / b_p99 * 100.0) if b_p99 > 0 else 0.0
        print(
            f"| `{name}` | `{group}` | `{b_p99:.6f}` [`{min(base_apply_p99):.6f}..{max(base_apply_p99):.6f}`] "
            f"| `{c_p99:.6f}` [`{min(cand_apply_p99):.6f}..{max(cand_apply_p99):.6f}`] "
            f"| `{delta_ms:+.6f}` (`{delta_pct:+.1f}%`) "
            f"| `{b_p50:.6f}` -> `{c_p50:.6f}` "
            f"| `{bc_p99:.6f}` -> `{cc_p99:.6f}` |"
        )


if __name__ == "__main__":
    main()
