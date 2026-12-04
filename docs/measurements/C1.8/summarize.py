"""Summarize and validate a frozen 10-pass C1.8 (`HC2`) campaign archive (`raw.tar.gz`).

Reads an archive path (`raw.tar.gz`) or attempt directory argument, or runs `--self-test`.
Performs explicit runtime validation (never `assert`, so `python3 -O` / `PYTHONOPTIMIZE` cannot
bypass any check):
  - frozen 40-case timed set covering CB1 (8 command-boundary at 1,000 samples + 6 C1.7),
    CB2, CB3, CB4, CB5, CB6, XD9, and CQ7 split-tail cases,
  - exact pass coverage (`01` through `10`) with frozen per-case sample counts,
  - `planned-order.txt` matches the frozen 400-invocation 10-pass rotating schedule and
    `order.txt` matches `planned-order.txt` 1-for-1,
  - `machine.txt` and `preserved.txt` exist, are non-empty, record matching `HEAD`, `TIMING_BIN`,
    and `MEM_PROBE_BIN` SHA-256 digests, record staged `rustc -Vv`, `cargo -V`, `rust-toolchain.toml`,
    and `Cargo.lock` provenance, and report a clean `git status` on reference runs,
  - before and after condition snapshots exist and are non-empty and well-formed for every
    timed invocation (UTC ISO timestamp, process list, plus AC Mains online, `performance`
    governors, and loadavg on reference runs),
  - `cq1_key_churn_10k.csv` and `memory-cb10_circuit_10k.csv` exist and validate internal
    consistency (`circuit_bytes > 0`, `journal_bytes > 0`, `outline_cache_bytes > 0`, and
    `total_resident_bytes == circuit_bytes + journal_bytes + outline_cache_bytes`),
  - `--allow-dev-obs` is refused unless `DEV_MODE` is present in the archive.

Computes nearest-rank p50, p95, p99, max, and mean per pass, reports the median of run p99s
and full run-p99 range across the 10 passes, and compares against `context-plan.md` section 3
budgets without weakening any threshold.

This script never certifies a budget on its own: CB1-CB6, CB9, and CB10 compliance require a
complete campaign on Orion under canvas-plan section 2.1 and owner review at HC2.
"""

from __future__ import annotations

import csv
from datetime import datetime
import io
import re
import statistics
import sys
import tarfile
import tempfile
from pathlib import Path

MIB = 1024 * 1024
CB10_LIMIT_BYTES = 40 * MIB

EXPECTED_PASSES = {f"{i:02d}" for i in range(1, 11)}
SHA256_RE = re.compile(r"^([0-9a-f]{64})(?:\s+(.+))?$")
HEAD_RE = re.compile(r"^[0-9a-f]{40}$")
UTC_TS_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$")
LOADAVG_RE = re.compile(r"^\d+\.\d+\s+\d+\.\d+\s+\d+\.\d+\s+\d+/\d+\s+\d+$")
PROC_ROW_5_RE = re.compile(r"^\s*(\d+)\s+(\d+)\s+(\S.{0,30}?)\s+(\d+\.\d+)\s+(\S.*)$")
PROC_ROW_4_RE = re.compile(r"^\s*(\d+)\s+(\d+)\s+(.+?)\s+(\d+\.\d+)\s*$")
BAD_GOVERNORS = {"powersave", "ondemand", "conservative", "schedutil", "userspace"}

# Frozen case list: (name, budget_id, expected_samples, budget_limit_ms_or_None, has_apply_ns)
CASES: tuple[tuple[str, str, int, float | None, bool], ...] = (
    # CB1: 8 frozen command-boundary cases paired with Circuit::update + Journal + OutlineCache
    ("cb1_doc_10k_wire_add", "CB1", 1000, 0.2, True),
    ("cb1_doc_10k_wire_delete", "CB1", 1000, 0.2, True),
    ("cb1_doc_10k_move_100", "CB1", 1000, 0.2, True),
    ("cb1_doc_10k_move_100_connected", "CB1", 1000, 0.2, True),
    ("cb1_doc_chain_20k_add", "CB1", 1000, 0.2, True),
    ("cb1_doc_chain_20k_delete", "CB1", 1000, 0.2, True),
    ("cb1_doc_label_bridge_add", "CB1", 1000, 0.2, True),
    ("cb1_doc_label_bridge_delete", "CB1", 1000, 0.2, True),
    # CB1: C1.7 apply/undo comparability cases
    ("cb1_move_100_parts_10k_apply", "CB1", 100, 0.2, False),
    ("cb1_move_100_parts_10k_undo", "CB1", 100, 0.2, False),
    ("cb1_move_100_wires_10k_apply", "CB1", 100, 0.2, False),
    ("cb1_move_100_wires_10k_undo", "CB1", 100, 0.2, False),
    ("cb1_move_100_mixed_10k_apply", "CB1", 100, 0.2, False),
    ("cb1_move_100_mixed_10k_undo", "CB1", 100, 0.2, False),
    # CB2
    ("cb2_circuit_build_10k", "CB2", 20, 20.0, False),
    ("cb2_circuit_journal_outline_open_10k", "CB2", 20, None, False),
    # CB3
    ("cb3_net_of_pin_10k", "CB3", 1000, 0.050, False),
    ("cb3_net_by_key_10k", "CB3", 1000, 0.050, False),
    ("cb3_nets_by_name_10k", "CB3", 1000, 0.050, False),
    ("cb3_resolve_handle_10k", "CB3", 1000, 0.050, False),
    ("cb3_is_pin_on_net_10k", "CB3", 1000, 0.050, False),
    # CB4
    ("cb4_outline_page_lines_10k", "CB4", 200, 0.5, False),
    ("cb4_outline_page_json_10k", "CB4", 200, 0.5, False),
    ("cb4_focus_depth2_lines_10k", "CB4", 200, 0.5, False),
    ("cb4_focus_depth2_json_10k", "CB4", 200, 0.5, False),
    ("cb4_net_page_lines_10k", "CB4", 200, 0.5, False),
    ("cb4_net_page_json_10k", "CB4", 200, 0.5, False),
    ("cb4_since_lines_10k", "CB4", 200, 0.5, False),
    ("cb4_since_json_10k", "CB4", 200, 0.5, False),
    ("cb4_findings_page_lines_10k", "CB4", 200, 0.5, False),
    ("cb4_findings_page_json_10k", "CB4", 200, 0.5, False),
    # CB5
    ("cb5_context_4views_lines_10k", "CB5", 200, 2.0, False),
    ("cb5_context_4views_json_10k", "CB5", 200, 2.0, False),
    # CB6
    ("cb6_outline_unlimited_lines_10k", "CB6", 100, 5.0, False),
    ("cb6_outline_unlimited_json_10k", "CB6", 100, 5.0, False),
    # XD9
    ("xd9_bindings_cold_10k", "XD9", 100, None, False),
    ("xd9_bindings_incremental_10k", "XD9", 100, None, False),
    # CQ7 split tails
    ("cq7_largest_net_10k_split", "CQ7", 100, None, True),
    ("cq7_large_hub_split_10k", "CQ7", 100, None, True),
    ("cq7_wire_only_20k_split", "CQ7", 100, None, True),
)

CASE_META = {name: (budget, obs, limit, has_apply) for name, budget, obs, limit, has_apply in CASES}
EXPECTED_CASE_NAMES = tuple(name for name, *_ in CASES)


def check(condition: bool, message: str) -> None:
    if not condition:
        raise SystemExit(f"VALIDATION ERROR: {message}")


def decode_text(raw_bytes: bytes) -> str:
    encoding = "utf-16" if raw_bytes.startswith((b"\xff\xfe", b"\xfe\xff")) else "utf-8-sig"
    return raw_bytes.decode(encoding, errors="replace")


def nearest_rank(sorted_vals: list[int], pct: int) -> int:
    idx = (len(sorted_vals) * pct + 99) // 100 - 1
    return sorted_vals[idx]


def expected_schedule() -> list[str]:
    schedule: list[str] = []
    n = len(EXPECTED_CASE_NAMES)
    for p in range(1, 11):
        for offset in range(n):
            case = EXPECTED_CASE_NAMES[(p - 1 + offset) % n]
            schedule.append(f"{p:02d}-{case}")
    return schedule


def _extract_sha_line(raw_val: str, label: str) -> str:
    m = SHA256_RE.match(raw_val.strip())
    check(m is not None, f"malformed SHA-256 value for {label}: {raw_val!r}")
    return m.group(1)


def _extract_heredoc(text: str, marker: str) -> str | None:
    lines = text.splitlines()
    start_tag = f"{marker}<<EOF"
    for i, ln in enumerate(lines):
        if ln.strip() == start_tag:
            buf: list[str] = []
            for j in range(i + 1, len(lines)):
                if lines[j].strip() == "EOF":
                    return "\n".join(buf)
                buf.append(lines[j])
            check(False, f"unterminated {start_tag} block")
    return None


def _parse_kv(text: str) -> dict[str, str]:
    kv: dict[str, str] = {}
    for ln in text.splitlines():
        if "=" in ln and not ln.startswith((" ", "\t")):
            k, v = ln.split("=", 1)
            if k.isidentifier() or k.replace("_", "").isalnum():
                kv[k] = v.strip()
    return kv


def _validate_provenance(machine_text: str | None, preserved_text: str | None, is_dev_run: bool) -> None:
    check(machine_text is not None and bool(machine_text.strip()), "missing or empty machine.txt in archive")
    check(preserved_text is not None and bool(preserved_text.strip()), "missing or empty preserved.txt in archive")

    mkv = _parse_kv(machine_text)
    pkv = _parse_kv(preserved_text)

    for key in ("HEAD", "TIMING_BIN", "MEM_PROBE_BIN"):
        check(key in mkv, f"machine.txt missing {key}")
        check(key in pkv, f"preserved.txt missing {key}")

    check(HEAD_RE.match(mkv["HEAD"]) is not None, f"machine.txt invalid HEAD: {mkv['HEAD']!r}")
    check(mkv["HEAD"] == pkv["HEAD"], f"HEAD mismatch between machine.txt and preserved.txt: {mkv['HEAD']} != {pkv['HEAD']}")

    m_timing = _extract_sha_line(mkv["TIMING_BIN"], "machine.txt TIMING_BIN")
    p_timing = _extract_sha_line(pkv["TIMING_BIN"], "preserved.txt TIMING_BIN")
    check(m_timing == p_timing, f"TIMING_BIN sha256 mismatch: {m_timing} != {p_timing}")

    m_mem = _extract_sha_line(mkv["MEM_PROBE_BIN"], "machine.txt MEM_PROBE_BIN")
    p_mem = _extract_sha_line(pkv["MEM_PROBE_BIN"], "preserved.txt MEM_PROBE_BIN")
    check(m_mem == p_mem, f"MEM_PROBE_BIN sha256 mismatch: {m_mem} != {p_mem}")

    check("rustc " in machine_text, "machine.txt missing staged rustc -Vv")
    check("cargo " in machine_text, "machine.txt missing staged cargo -V")
    check("STAGE_RUST_TOOLCHAIN" in mkv, "machine.txt missing STAGE_RUST_TOOLCHAIN")
    check("STAGE_RUNNER_CARGO_LOCK" in mkv, "machine.txt missing STAGE_RUNNER_CARGO_LOCK")
    _extract_sha_line(mkv["STAGE_RUST_TOOLCHAIN"], "STAGE_RUST_TOOLCHAIN")
    _extract_sha_line(mkv["STAGE_RUNNER_CARGO_LOCK"], "STAGE_RUNNER_CARGO_LOCK")

    if not is_dev_run:
        check(mkv.get("DEV_MODE") == "0", f"reference machine.txt DEV_MODE must be 0, got {mkv.get('DEV_MODE')!r}")
        before_status = _extract_heredoc(machine_text, "GIT_STATUS_BEFORE")
        after_status = _extract_heredoc(preserved_text, "GIT_STATUS_AFTER")
        check(before_status is not None, "machine.txt missing GIT_STATUS_BEFORE<<EOF block")
        check(after_status is not None, "preserved.txt missing GIT_STATUS_AFTER<<EOF block")
        check(before_status.strip() == "", f"reference machine.txt git status not clean: {before_status!r}")
        check(after_status.strip() == "", f"reference preserved.txt git status not clean: {after_status!r}")


def _validate_utc_ts(ts: str, label: str) -> None:
    check(UTC_TS_RE.match(ts) is not None, f"{label}: invalid UTC ISO timestamp format: {ts!r}")
    try:
        datetime.strptime(ts, "%Y-%m-%dT%H:%M:%SZ")
    except ValueError as exc:
        check(False, f"{label}: invalid UTC calendar timestamp {ts!r}: {exc}")


def _parse_power_supply_records(pre_ps: list[str], label: str) -> list[dict[str, str]]:
    records: list[dict[str, str]] = []
    cur: dict[str, str] | None = None
    for raw in pre_ps:
        ln = raw.strip()
        if not ln.startswith("POWER_SUPPLY_") and ln != "DEVTYPE=power_supply":
            if cur is not None:
                records.append(cur)
                cur = None
            continue
        if ln == "DEVTYPE=power_supply":
            if cur is not None:
                records.append(cur)
            cur = {"DEVTYPE": "power_supply"}
            continue
        if "=" not in ln:
            continue
        k, v = ln.split("=", 1)
        if cur is None:
            cur = {}
        elif (
            (k == "POWER_SUPPLY_NAME" and "POWER_SUPPLY_NAME" in cur)
            or (k == "POWER_SUPPLY_TYPE" and "POWER_SUPPLY_TYPE" in cur and cur["POWER_SUPPLY_TYPE"] != v)
        ):
            records.append(cur)
            cur = {}
        if k == "POWER_SUPPLY_ONLINE" and "POWER_SUPPLY_ONLINE" in cur and cur["POWER_SUPPLY_ONLINE"] != v:
            check(False, f"{label}: conflicting POWER_SUPPLY_ONLINE values in one supply record: {cur}")
        cur[k] = v
    if cur is not None:
        records.append(cur)
    return records


def _is_valid_ps_header(tokens: list[str], is_dev_run: bool) -> bool:
    is_5col = (
        len(tokens) == 5
        and tokens[0] == "PID"
        and tokens[1] == "PPID"
        and tokens[2] in {"COMMAND", "COMM"}
        and tokens[3] == "%CPU"
        and tokens[4] in {"COMMAND", "ARGS", "CMD"}
    )
    if not is_dev_run:
        return is_5col
    is_4col = (
        len(tokens) == 4
        and tokens[0] == "PID"
        and tokens[1] == "PPID"
        and tokens[2] in {"COMM", "COMMAND"}
        and tokens[3] == "%CPU"
    )
    return is_5col or is_4col


def _validate_snapshot(tag: str, kind: str, text: str, is_dev_run: bool) -> None:
    raw_lines = [ln.rstrip("\r\n") for ln in text.splitlines()]
    label = f"{tag}.{kind}.txt"
    check(bool(raw_lines) and bool(raw_lines[0].strip()), f"empty {kind} condition snapshot for {tag}")
    _validate_utc_ts(raw_lines[0].strip(), label)

    pid_idx: int | None = None
    for idx, ln in enumerate(raw_lines):
        tokens = ln.split()
        if _is_valid_ps_header(tokens, is_dev_run):
            pid_idx = idx
            break
    check(pid_idx is not None, f"{label}: missing or invalid process list header")
    header_tokens = raw_lines[pid_idx].split()
    proc_lines = [ln for ln in raw_lines[pid_idx + 1 :] if ln.strip()]
    check(bool(proc_lines), f"{label}: process list has no rows")

    proc_re = PROC_ROW_5_RE if len(header_tokens) == 5 else PROC_ROW_4_RE
    for row in proc_lines:
        m = proc_re.match(row)
        check(m is not None, f"{label}: malformed process row: {row!r}")
        pid = int(m.group(1))
        ppid = int(m.group(2))
        comm = m.group(3).strip()
        pcpu = float(m.group(4))
        check(pid >= 1 and ppid >= 0 and bool(comm) and pcpu >= 0.0, f"{label}: invalid process row values: {row!r}")

    if not is_dev_run:
        pre_ps = raw_lines[1:pid_idx]
        supply_records = _parse_power_supply_records(pre_ps, label)
        has_mains_online = any(
            bool(rec.get("POWER_SUPPLY_NAME", "").strip())
            and rec.get("POWER_SUPPLY_TYPE") == "Mains"
            and rec.get("POWER_SUPPLY_ONLINE") == "1"
            for rec in supply_records
        )
        check(has_mains_online, f"{label}: identified AC Mains supply with POWER_SUPPLY_ONLINE=1 not verified")
        perf_count = sum(1 for ln in pre_ps if ln.strip() == "performance")
        bad_gov = [ln.strip() for ln in pre_ps if ln.strip() in BAD_GOVERNORS]
        check(perf_count >= 1 and not bad_gov, f"{label}: non-performance governor detected: {bad_gov}")
        has_loadavg = any(LOADAVG_RE.match(ln.strip()) is not None for ln in pre_ps)
        check(has_loadavg, f"{label}: missing /proc/loadavg line")


def summarize_archive(archive_path: Path, allow_dev_obs: bool = False) -> str:
    check(archive_path.is_file(), f"archive not found: {archive_path}")

    # case -> list of (p50_ms, p95_ms, p99_ms, max_ms, mean_ms)
    groups: dict[str, list[tuple[float, float, float, float, float]]] = {}
    apply_groups: dict[str, list[tuple[float, float, float, float, float]]] = {}
    passes: dict[str, set[str]] = {}
    row_counts: dict[str, int] = {}
    mem_probe: dict[str, int] | None = None
    cq1_churn: dict[str, int] | None = None
    planned_lines: list[str] | None = None
    order_tags: list[str] | None = None
    before_snapshots: dict[str, str] = {}
    after_snapshots: dict[str, str] = {}
    machine_text: str | None = None
    preserved_text: str | None = None
    is_dev_run = False

    with tarfile.open(archive_path) as archive:
        for member in sorted(archive.getmembers(), key=lambda m: m.name):
            if not member.isfile():
                continue
            name = Path(member.name).name
            extracted = archive.extractfile(member)
            check(extracted is not None, f"failed to read member: {member.name}")
            raw_bytes = extracted.read()

            if name == "DEV_MODE":
                is_dev_run = True
                continue

            if name == "machine.txt":
                machine_text = decode_text(raw_bytes)
                continue

            if name == "preserved.txt":
                preserved_text = decode_text(raw_bytes)
                continue

            if name == "planned-order.txt":
                planned_lines = [ln.strip() for ln in decode_text(raw_bytes).splitlines() if ln.strip()]
                continue

            if name == "order.txt":
                lines = [ln.strip() for ln in decode_text(raw_bytes).splitlines() if ln.strip()]
                tags: list[str] = []
                for ln in lines:
                    parts = ln.split()
                    check(len(parts) >= 2, f"malformed order.txt line: {ln!r}")
                    _validate_utc_ts(parts[0], "order.txt")
                    tags.append(parts[-1])
                order_tags = tags
                continue

            if name.endswith(".before.txt"):
                before_snapshots[name[: -len(".before.txt")]] = decode_text(raw_bytes)
                continue

            if name.endswith(".after.txt"):
                after_snapshots[name[: -len(".after.txt")]] = decode_text(raw_bytes)
                continue

            if not name.endswith(".csv"):
                continue

            stem = Path(name).stem
            rows = list(csv.DictReader(io.StringIO(decode_text(raw_bytes))))

            if stem == "memory-cb10_circuit_10k":
                check(mem_probe is None, "duplicate memory-cb10_circuit_10k.csv")
                check(len(rows) == 1, f"{member.name}: expected 1 row, got {len(rows)}")
                row = rows[0]
                check(row.get("case") == "cb10_circuit_10k", f"{member.name}: bad case {row.get('case')!r}")
                fields = (
                    "parts",
                    "wires",
                    "nets",
                    "pins",
                    "circuit_bytes",
                    "journal_bytes",
                    "outline_cache_bytes",
                    "total_resident_bytes",
                    "build_peak_extra_bytes",
                    "limit_bytes",
                )
                parsed = {k: int(row[k]) for k in fields}
                check(all(v >= 0 for v in parsed.values()), f"{member.name}: negative value in {parsed}")
                check(parsed["parts"] == 10_000, f"{member.name}: expected 10000 parts, got {parsed['parts']}")
                check(parsed["wires"] == 20_000, f"{member.name}: expected 20000 wires, got {parsed['wires']}")
                check(parsed["circuit_bytes"] > 0, f"{member.name}: circuit_bytes must be > 0")
                check(parsed["journal_bytes"] > 0, f"{member.name}: journal_bytes must be > 0")
                check(parsed["outline_cache_bytes"] > 0, f"{member.name}: outline_cache_bytes must be > 0")
                expected_total = (
                    parsed["circuit_bytes"] + parsed["journal_bytes"] + parsed["outline_cache_bytes"]
                )
                check(
                    parsed["total_resident_bytes"] == expected_total,
                    f"{member.name}: total_resident_bytes {parsed['total_resident_bytes']} != sum {expected_total}",
                )
                check(
                    parsed["limit_bytes"] == CB10_LIMIT_BYTES,
                    f"{member.name}: limit_bytes {parsed['limit_bytes']} != {CB10_LIMIT_BYTES}",
                )
                mem_probe = parsed
                continue

            if stem == "cq1_key_churn_10k":
                check(cq1_churn is None, "duplicate cq1_key_churn_10k.csv")
                check(len(rows) == 1, f"{member.name}: expected 1 row, got {len(rows)}")
                row = rows[0]
                check(row.get("case") == "cq1_key_churn_10k", f"{member.name}: bad case {row.get('case')!r}")
                fields = (
                    "revisions_recorded",
                    "total_facts_recorded",
                    "unlabelled_net_rekeys",
                    "unlabelled_pin_fact_churn",
                    "labelled_net_rekeys",
                    "wire_net_rekeys",
                    "evicted_entries",
                    "oversized_entries",
                )
                parsed = {k: int(row[k]) for k in fields}
                check(all(v >= 0 for v in parsed.values()), f"{member.name}: negative CQ1 value {parsed}")
                check(parsed["revisions_recorded"] > 0, f"{member.name}: revisions_recorded must be > 0")
                cq1_churn = parsed
                continue

            check("-" in stem, f"invalid latency CSV name: {stem}")
            pass_id, case = stem.split("-", 1)
            check(pass_id in EXPECTED_PASSES, f"invalid pass in {stem}")
            check(case in CASE_META, f"unexpected case in {stem}")
            _, _, _, has_apply = CASE_META[case]
            check(len(rows) > 0, f"{member.name}: expected >0 rows")
            row_counts[f"{member.name}|{case}"] = len(rows)

            samples = [int(row["sample"]) for row in rows]
            check(
                samples == list(range(len(rows))),
                f"{member.name}: expected contiguous sample indices 0..{len(rows) - 1}",
            )
            seen = passes.setdefault(case, set())
            check(pass_id not in seen, f"duplicate pass: {stem}")
            seen.add(pass_id)

            values = sorted(int(row["ns"]) for row in rows)
            check(values[0] >= 0, f"{member.name}: negative observation {values[0]}")
            groups.setdefault(case, []).append(
                (
                    nearest_rank(values, 50) / 1e6,
                    nearest_rank(values, 95) / 1e6,
                    nearest_rank(values, 99) / 1e6,
                    values[-1] / 1e6,
                    statistics.mean(values) / 1e6,
                )
            )
            if has_apply:
                check("apply_ns" in rows[0], f"{member.name}: missing apply_ns column")
                a_vals = sorted(int(row["apply_ns"]) for row in rows)
                check(a_vals[0] >= 0, f"{member.name}: negative apply_ns {a_vals[0]}")
                apply_groups.setdefault(case, []).append(
                    (
                        nearest_rank(a_vals, 50) / 1e6,
                        nearest_rank(a_vals, 95) / 1e6,
                        nearest_rank(a_vals, 99) / 1e6,
                        a_vals[-1] / 1e6,
                        statistics.mean(a_vals) / 1e6,
                    )
                )

    if allow_dev_obs:
        check(is_dev_run, "--allow-dev-obs requires DEV_MODE marker in archive")
    else:
        for key, count in row_counts.items():
            member_name, case = key.rsplit("|", 1)
            expected_obs = CASE_META[case][1]
            check(
                count == expected_obs,
                f"{member_name}: expected {expected_obs} rows, got {count}",
            )

    _validate_provenance(machine_text, preserved_text, is_dev_run)

    expected_order = expected_schedule()
    check(planned_lines is not None, "missing planned-order.txt in archive")
    check(order_tags is not None, "missing order.txt in archive")
    check(
        planned_lines == expected_order,
        f"planned-order.txt mismatch: expected {len(expected_order)} tags, got {len(planned_lines)}",
    )
    check(
        order_tags == expected_order,
        "order.txt mismatch against planned-order.txt",
    )

    expected_tag_set = set(expected_order)
    missing_before = sorted(expected_tag_set - set(before_snapshots))
    missing_after = sorted(expected_tag_set - set(after_snapshots))
    check(not missing_before, f"missing before condition snapshots: {missing_before[:5]}")
    check(not missing_after, f"missing after condition snapshots: {missing_after[:5]}")
    for tag in expected_order:
        _validate_snapshot(tag, "before", before_snapshots[tag], is_dev_run)
        _validate_snapshot(tag, "after", after_snapshots[tag], is_dev_run)

    check(
        set(groups) == set(EXPECTED_CASE_NAMES),
        f"frozen case set mismatch: missing={sorted(set(EXPECTED_CASE_NAMES) - set(groups))} "
        f"extra={sorted(set(groups) - set(EXPECTED_CASE_NAMES))}",
    )
    for case in EXPECTED_CASE_NAMES:
        check(
            passes.get(case) == EXPECTED_PASSES,
            f"case {case}: passes must be 01-10, got {sorted(passes.get(case, set()))}",
        )

    check(mem_probe is not None, "missing memory-cb10_circuit_10k.csv")
    check(cq1_churn is not None, "missing cq1_key_churn_10k.csv")

    lines: list[str] = []
    if is_dev_run:
        lines.append("MODE: NON-REFERENCE DEV RUN (certifies NO budgets; AGENTS.md rule 3)")
    else:
        lines.append("MODE: REFERENCE ARCHIVE SUMMARY (requires Orion section 2.1 human verification at HC2)")

    lines.append("")
    lines.append("CB10 Resident Memory (mem-probe binary; allocator-tracked heap bytes, 1 MiB = 1,048,576 B):")
    total_b = mem_probe["total_resident_bytes"]
    total_mib = total_b / MIB
    cb10_status = (
        "within <= 40.000 MiB"
        if total_b <= CB10_LIMIT_BYTES
        else f"OVER > 40.000 MiB (+{(total_b - CB10_LIMIT_BYTES) / MIB:.3f} MiB)"
    )
    lines.append(
        f"  cb10_circuit_10k: parts={mem_probe['parts']} wires={mem_probe['wires']} "
        f"nets={mem_probe['nets']} pins={mem_probe['pins']} "
        f"circuit_bytes={mem_probe['circuit_bytes']} ({mem_probe['circuit_bytes'] / MIB:.3f} MiB) "
        f"journal_bytes={mem_probe['journal_bytes']} ({mem_probe['journal_bytes'] / MIB:.3f} MiB) "
        f"outline_cache_bytes={mem_probe['outline_cache_bytes']} ({mem_probe['outline_cache_bytes'] / MIB:.3f} MiB) "
        f"total_resident_bytes={total_b} ({total_mib:.3f} MiB) "
        f"build_peak_extra_bytes={mem_probe['build_peak_extra_bytes']} "
        f"cb10_status=[{cb10_status}]"
    )

    lines.append("")
    lines.append("CQ1 Key Churn (Journal::churn across deterministic 10k edit sequence):")
    revs = cq1_churn["revisions_recorded"]
    facts = cq1_churn["total_facts_recorded"]
    lines.append(
        f"  cq1_key_churn_10k: revisions_recorded={revs} total_facts_recorded={facts} "
        f"unlabelled_net_rekeys={cq1_churn['unlabelled_net_rekeys']} "
        f"unlabelled_pin_fact_churn={cq1_churn['unlabelled_pin_fact_churn']} "
        f"labelled_net_rekeys={cq1_churn['labelled_net_rekeys']} "
        f"wire_net_rekeys={cq1_churn['wire_net_rekeys']} "
        f"evicted_entries={cq1_churn['evicted_entries']} "
        f"oversized_entries={cq1_churn['oversized_entries']} "
        f"unlabelled_rekeys_per_rev={cq1_churn['unlabelled_net_rekeys'] / revs:.4f} "
        f"unlabelled_pin_churn_share={(cq1_churn['unlabelled_pin_fact_churn'] / facts) if facts else 0.0:.4f}"
    )

    lines.append("")
    lines.append("Median of 10 uninstrumented rotating passes (nearest-rank per pass):")
    for case in EXPECTED_CASE_NAMES:
        budget, _, limit_ms, has_apply = CASE_META[case]
        runs = groups[case]
        p50s = [r[0] for r in runs]
        p95s = [r[1] for r in runs]
        p99s = [r[2] for r in runs]
        maxs = [r[3] for r in runs]
        means = [r[4] for r in runs]
        med_p50 = statistics.median(p50s)
        med_p95 = statistics.median(p95s)
        med_p99 = statistics.median(p99s)
        max_all = max(maxs)
        mean_all = statistics.mean(means)

        if limit_ms is not None:
            if case == "cb2_circuit_build_10k":
                cmp = f"median_p99 < {limit_ms:.1f} ms" if med_p99 < limit_ms else f"OVER median_p99 >= {limit_ms:.1f} ms"
            else:
                cmp = f"median_p99 <= {limit_ms:.3f} ms" if med_p99 <= limit_ms else f"OVER median_p99 > {limit_ms:.3f} ms"
            budget_note = f" [{budget}: {cmp}]"
        else:
            budget_note = f" [{budget}: record]"

        line = (
            f"  {case}: median_p50_ms={med_p50:.6f} median_p95_ms={med_p95:.6f} "
            f"median_p99_ms={med_p99:.6f} p99_range_ms={min(p99s):.6f}..{max(p99s):.6f} "
            f"mean_ms={mean_all:.6f} max_ms={max_all:.6f}{budget_note}"
        )
        if has_apply:
            aruns = apply_groups[case]
            ap50 = statistics.median(r[0] for r in aruns)
            ap99 = statistics.median(r[2] for r in aruns)
            ap99s = [r[2] for r in aruns]
            acmp = "apply_p99 < 1.0 ms" if ap99 < 1.0 else "OVER apply_p99 >= 1.0 ms"
            line += (
                f" | doc_apply: median_p50_ms={ap50:.6f} median_p99_ms={ap99:.6f} "
                f"p99_range_ms={min(ap99s):.6f}..{max(ap99s):.6f} [{acmp}]"
            )
        lines.append(line)

    return "\n".join(lines)


def _write_synthetic_archive(
    dest: Path,
    drop_case: str | None = None,
    swap_order: bool = False,
    drop_snapshot: bool = False,
    empty_snapshot: bool = False,
    bad_snap_mode: str | None = None,
    drop_mem: bool = False,
    bad_mem_mode: str | None = None,
    drop_machine: bool = False,
    mismatch_head: bool = False,
    dev_mode: bool = False,
    obs_override: int | None = None,
) -> None:
    head = "a" * 40
    t_sha = "1" * 64
    m_sha = "2" * 64
    tc_sha = "3" * 64
    lock_sha = "4" * 64
    snap_ok = (
        "2026-12-04T00:00:00Z\n"
        "DEVTYPE=power_supply\n"
        "POWER_SUPPLY_NAME=AC\n"
        "POWER_SUPPLY_TYPE=Mains\n"
        "POWER_SUPPLY_ONLINE=1\n"
        "performance\n"
        "performance\n"
        "power profile: performance\n"
        "0.12 0.10 0.08 1/200 1234\n"
        "  PID  PPID COMMAND         %CPU COMMAND\n"
        "    1     0 systemd          0.0 /sbin/init\n"
    )
    snap_dev = (
        "2026-12-04T00:00:00Z\n"
        "Darwin arm64\n"
        "  PID  PPID COMM              %CPU\n"
        "    1     0 /sbin/launchd      1.2\n"
    )
    with tarfile.open(dest, "w:gz") as tar:
        def add_text(rel: str, text: str) -> None:
            data = text.encode("utf-8")
            info = tarfile.TarInfo(name=rel)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))

        if dev_mode:
            add_text("raw/DEV_MODE", "NON-REFERENCE DEV RUN\n")

        if not drop_machine:
            add_text(
                "raw/machine.txt",
                "rustc 1.98.1 (48a229cea 2026-09-01)\n"
                "cargo 1.98.1 (797e8a9bc 2026-08-05)\n"
                f"STAGE_RUST_TOOLCHAIN={tc_sha}  rust-toolchain.toml\n"
                f"STAGE_RUNNER_CARGO_LOCK={lock_sha}  Cargo.lock\n"
                f"DEV_MODE={1 if dev_mode else 0}\n"
                f"TIMING_BIN={t_sha}  /tmp/timing\n"
                f"MEM_PROBE_BIN={m_sha}  /tmp/mem\n"
                f"HEAD={head}\n"
                "GIT_STATUS_BEFORE<<EOF\n"
                "EOF\n",
            )
        add_text(
            "raw/preserved.txt",
            f"TIMING_BIN={t_sha}  /tmp/timing\n"
            f"MEM_PROBE_BIN={m_sha}  /tmp/mem\n"
            f"HEAD={'b' * 40 if mismatch_head else head}\n"
            "GIT_STATUS_AFTER<<EOF\n"
            "EOF\n",
        )

        sched = expected_schedule()
        add_text("raw/planned-order.txt", "\n".join(sched) + "\n")
        order = list(sched)
        if swap_order and len(order) >= 2:
            order[0], order[1] = order[1], order[0]
        add_text("raw/order.txt", "\n".join(f"2026-12-04T00:00:00Z {t}" for t in order) + "\n")

        snap_default = snap_dev if dev_mode else snap_ok
        for tag in sched:
            if not (drop_snapshot and tag == sched[0]):
                before_body = snap_default
                if empty_snapshot and tag == sched[0]:
                    before_body = ""
                elif bad_snap_mode is not None and tag == sched[0]:
                    if bad_snap_mode == "bad_ts":
                        before_body = snap_default.replace("2026-12-04T00:00:00Z", "2026-99-99T99:99:99Z", 1)
                    elif bad_snap_mode == "bad_proc":
                        before_body = snap_default + "bogus process row\n"
                    elif bad_snap_mode == "split_mains_blank_line":
                        before_body = (
                            "2026-12-04T00:00:00Z\n"
                            "DEVTYPE=power_supply\n"
                            "POWER_SUPPLY_NAME=AC\n"
                            "POWER_SUPPLY_TYPE=Mains\n"
                            "\n"
                            "POWER_SUPPLY_ONLINE=1\n"
                            "performance\n"
                            "performance\n"
                            "power profile: performance\n"
                            "0.12 0.10 0.08 1/200 1234\n"
                            "  PID  PPID COMMAND         %CPU COMMAND\n"
                            "    1     0 systemd          0.0 /sbin/init\n"
                        )
                    elif bad_snap_mode == "bad_ps_header":
                        before_body = snap_default.replace(
                            "  PID  PPID COMMAND         %CPU COMMAND",
                            "  PID  PPID NOT_A_COMMAND NOT_CPU %CPU",
                            1,
                        )
                    elif bad_snap_mode == "offline_mains_online_usb":
                        before_body = (
                            "2026-12-04T00:00:00Z\n"
                            "DEVTYPE=power_supply\n"
                            "POWER_SUPPLY_NAME=AC\n"
                            "POWER_SUPPLY_TYPE=Mains\n"
                            "POWER_SUPPLY_ONLINE=0\n"
                            "DEVTYPE=power_supply\n"
                            "POWER_SUPPLY_NAME=ucsi-source-psy-USBC000:001\n"
                            "POWER_SUPPLY_TYPE=USB\n"
                            "POWER_SUPPLY_ONLINE=1\n"
                            "performance\n"
                            "performance\n"
                            "power profile: performance\n"
                            "0.12 0.10 0.08 1/200 1234\n"
                            "  PID  PPID COMMAND         %CPU COMMAND\n"
                            "    1     0 systemd          0.0 /sbin/init\n"
                        )
                add_text(f"raw/{tag}.before.txt", before_body)
            add_text(f"raw/{tag}.after.txt", snap_default)
            pass_id, case = tag.split("-", 1)
            if drop_case == case and pass_id == "10":
                continue
            _, obs, _, has_apply = CASE_META[case]
            n = obs_override if obs_override is not None else obs
            header = "sample,ns,apply_ns\n" if has_apply else "sample,ns\n"
            rows = [
                f"{i},{1000 + i},{2000 + i}\n" if has_apply else f"{i},{1000 + i}\n"
                for i in range(n)
            ]
            add_text(f"raw/{tag}.csv", header + "".join(rows))

        if not drop_mem:
            c_b, j_b, o_b = 22440895, 32704128, 1668856
            tot_b = c_b + j_b + o_b
            if bad_mem_mode == "zero_circuit":
                c_b = 0
                tot_b = c_b + j_b + o_b
            elif bad_mem_mode == "mismatch_total":
                tot_b += 1
            add_text(
                "raw/memory-cb10_circuit_10k.csv",
                "case,parts,wires,nets,pins,circuit_bytes,journal_bytes,outline_cache_bytes,total_resident_bytes,build_peak_extra_bytes,limit_bytes\n"
                f"cb10_circuit_10k,10000,20000,24650,25130,{c_b},{j_b},{o_b},{tot_b},{tot_b},{CB10_LIMIT_BYTES}\n",
            )
        add_text(
            "raw/cq1_key_churn_10k.csv",
            "case,revisions_recorded,total_facts_recorded,unlabelled_net_rekeys,unlabelled_pin_fact_churn,labelled_net_rekeys,wire_net_rekeys,evicted_entries,oversized_entries\n"
            "cq1_key_churn_10k,140,5658,144,204,2,0,0,0\n",
        )


def run_self_test() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        tdir = Path(tmp)
        good = tdir / "good.tar.gz"
        _write_synthetic_archive(good)
        out = summarize_archive(good)
        check("cb10_circuit_10k" in out, "self-test missing CB10 output")
        check("cq1_key_churn_10k" in out, "self-test missing CQ1 output")
        check("cq7_largest_net_10k_split" in out, "self-test missing CQ7 output")

        # --allow-dev-obs succeeds only with DEV_MODE
        good_dev = tdir / "good-dev.tar.gz"
        _write_synthetic_archive(good_dev, dev_mode=True, obs_override=5)
        out_dev = summarize_archive(good_dev, allow_dev_obs=True)
        check("NON-REFERENCE DEV RUN" in out_dev, "self-test missing dev mode banner")

        neg_cases: tuple[tuple[str, dict[str, object], bool], ...] = (
            ("missing pass", {"drop_case": "cb2_circuit_build_10k"}, False),
            ("swapped order", {"swap_order": True}, False),
            ("missing before snapshot", {"drop_snapshot": True}, False),
            ("empty before snapshot", {"empty_snapshot": True}, False),
            ("bad snapshot calendar timestamp", {"bad_snap_mode": "bad_ts"}, False),
            ("bogus snapshot process row", {"bad_snap_mode": "bad_proc"}, False),
            ("split mains across blank line", {"bad_snap_mode": "split_mains_blank_line"}, False),
            ("invalid reference ps header", {"bad_snap_mode": "bad_ps_header"}, False),
            ("offline mains with online usb", {"bad_snap_mode": "offline_mains_online_usb"}, False),
            ("missing mem probe", {"drop_mem": True}, False),
            ("cb10 zero circuit_bytes", {"bad_mem_mode": "zero_circuit"}, False),
            ("cb10 mismatched total_resident_bytes", {"bad_mem_mode": "mismatch_total"}, False),
            ("missing machine.txt", {"drop_machine": True}, False),
            ("mismatched HEAD", {"mismatch_head": True}, False),
            ("allow-dev-obs without DEV_MODE", {"dev_mode": False}, True),
        )
        for label, kwargs, allow_dev in neg_cases:
            bad = tdir / f"bad-{label.replace(' ', '_')}.tar.gz"
            _write_synthetic_archive(bad, **kwargs)  # type: ignore[arg-type]
            failed = False
            try:
                summarize_archive(bad, allow_dev_obs=allow_dev)
            except SystemExit:
                failed = True
            check(failed, f"self-test negative check did not reject {label}")
    print(f"SELF-TEST PASSED: valid archive summarized and all {len(neg_cases)} negative checks rejected.")


def main() -> None:
    args = sys.argv[1:]
    if "--self-test" in args:
        run_self_test()
        return

    allow_dev_obs = "--allow-dev-obs" in args
    pos = [a for a in args if not a.startswith("--")]
    target = Path(pos[0]) if pos else Path(__file__).parent / "raw.tar.gz"
    if target.is_dir():
        target = target / "raw.tar.gz"
    print(summarize_archive(target, allow_dev_obs=allow_dev_obs))


if __name__ == "__main__":
    main()
