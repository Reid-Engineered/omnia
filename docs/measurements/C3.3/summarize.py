"""Summarize and validate a frozen 10-pass C3.3 (`HC4`) campaign archive (`raw.tar.gz`).

Reads an archive path (`raw.tar.gz`) or attempt directory argument, or runs `--self-test`.
Performs explicit runtime validation (never `assert`, so `python3 -O` / `PYTHONOPTIMIZE` cannot
bypass any check):
  - frozen 29-case timed set covering:
      * CB1 standard (<= 0.2 ms) and HC2-amended bulk (<= 3.0 ms) continuity cases on Parts10k,
        20k-chain, and 5k-bridge with Tier 1 findings active,
      * CB1 role-bearing Modelled10k cases (wire add/delete, Tier 1 `output.conflict` toggle,
        and 100-part move apply/undo) and connected role-bearing 10k multi-pin net cases
        (`cb1_connected_roles_10k_wire_add` and `cb1_connected_roles_10k_wire_delete`),
      * CB7 Tier 2 findings full recompute (<= 10.0 ms) and cached repeats across Modelled10k,
        Parts10k, ladder_10k, and cap_power_10k (all four Tier 2 rules active),
  - exact pass coverage (`01` through `10`) with frozen per-case sample counts,
  - `planned-order.txt` matches the frozen 290-invocation 10-pass rotating schedule and
    `order.txt` matches `planned-order.txt` 1-for-1,
  - `machine.txt` and `preserved.txt` exist, are non-empty, record matching `HEAD` and
    `TIMING_BIN` SHA-256 digests, record staged `rustc -Vv`, `cargo -V`, `rust-toolchain.toml`,
    and `Cargo.lock` provenance, and report a clean `git status` on reference runs,
  - before and after condition snapshots exist and are non-empty and well-formed for every
    timed invocation (UTC ISO timestamp, process list, plus AC Mains online, `performance`
    governors, and loadavg on reference runs),
  - `c3_findings_counts.csv` exists and verifies active Tier 1 toggle (`output.conflict`) and
    all four Tier 2 rules (`dc_path.none`, `power.via_capacitor_only`, `ground.fragmented`,
    `source_loop`),
  - `--allow-dev-obs` is refused unless `DEV_MODE` is present in the archive.

Computes nearest-rank p50, p95, p99, max, and mean per pass, reports the median of run p99s
and full run-p99 range across the 10 passes, and compares against `context-plan.md` section 3
budgets (`CB1` standard <= 0.2 ms, `CB1` bulk <= 3.0 ms per HC2 2026-12-08, `CB7` <= 10.0 ms)
without weakening any threshold.

This script never certifies a budget on its own: CB1 and CB7 compliance require a complete
campaign on Orion under canvas-plan section 2.1 and owner review at HC4.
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

EXPECTED_PASSES = {f"{i:02d}" for i in range(1, 11)}
SHA256_RE = re.compile(r"^([0-9a-f]{64})(?:\s+(.+))?$")
HEAD_RE = re.compile(r"^[0-9a-f]{40}$")
UTC_TS_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$")
LOADAVG_RE = re.compile(r"^\d+\.\d+\s+\d+\.\d+\s+\d+\.\d+\s+\d+/\d+\s+\d+$")
PROC_ROW_5_RE = re.compile(r"^\s*(\d+)\s+(\d+)\s+(\S.{0,30}?)\s+(\d+\.\d+)\s+(\S.*)$")
PROC_ROW_4_RE = re.compile(r"^\s*(\d+)\s+(\d+)\s+(.+?)\s+(\d+\.\d+)\s*$")
BAD_GOVERNORS = {"powersave", "ondemand", "conservative", "schedutil", "userspace"}

# Frozen 29-case list: (name, budget_id, expected_samples, budget_limit_ms_or_None, has_apply_ns)
CASES: tuple[tuple[str, str, int, float | None, bool], ...] = (
    # CB1: 8 frozen command-boundary cases paired with Circuit::update + Journal + OutlineCache
    ("cb1_doc_10k_wire_add", "CB1-standard", 1000, 0.2, True),
    ("cb1_doc_10k_wire_delete", "CB1-standard", 1000, 0.2, True),
    ("cb1_doc_10k_move_100", "CB1-bulk", 1000, 3.0, True),
    ("cb1_doc_10k_move_100_connected", "CB1-bulk", 1000, 3.0, True),
    ("cb1_doc_chain_20k_add", "CB1-standard", 1000, 0.2, True),
    ("cb1_doc_chain_20k_delete", "CB1-standard", 1000, 0.2, True),
    ("cb1_doc_label_bridge_add", "CB1-bulk", 1000, 3.0, True),
    ("cb1_doc_label_bridge_delete", "CB1-bulk", 1000, 3.0, True),
    # CB1: C1.7/C1.8 apply/undo comparability cases on Parts10k
    ("cb1_move_100_parts_10k_apply", "CB1-bulk", 100, 3.0, False),
    ("cb1_move_100_parts_10k_undo", "CB1-bulk", 100, 3.0, False),
    ("cb1_move_100_wires_10k_apply", "CB1-standard", 100, 0.2, False),
    ("cb1_move_100_wires_10k_undo", "CB1-standard", 100, 0.2, False),
    ("cb1_move_100_mixed_10k_apply", "CB1-bulk", 100, 3.0, False),
    ("cb1_move_100_mixed_10k_undo", "CB1-standard", 100, 0.2, False),
    # CB1: Role-bearing Modelled10k cases exercising Tier 1 finding maintenance
    ("cb1_modelled_10k_wire_add", "CB1-standard", 1000, 0.2, True),
    ("cb1_modelled_10k_wire_delete", "CB1-standard", 1000, 0.2, True),
    ("cb1_modelled_10k_tier1_toggle", "CB1-standard", 1000, 0.2, True),
    ("cb1_modelled_10k_move_100_parts_apply", "CB1-bulk", 100, 3.0, False),
    ("cb1_modelled_10k_move_100_parts_undo", "CB1-bulk", 100, 3.0, False),
    # CB1: Connected role-bearing 10k cases exercising Tier 1 on multi-pin nets
    ("cb1_connected_roles_10k_wire_add", "CB1-standard", 1000, 0.2, True),
    ("cb1_connected_roles_10k_wire_delete", "CB1-standard", 1000, 0.2, True),
    # CB7: Tier 2 findings full recompute (<= 10.0 ms)
    ("cb7_tier2_full_recompute_modelled_10k", "CB7", 100, 10.0, False),
    ("cb7_tier2_full_recompute_parts_10k", "CB7", 100, 10.0, False),
    ("cb7_tier2_full_recompute_ladder_10k", "CB7", 100, 10.0, False),
    ("cb7_tier2_full_recompute_cap_power_10k", "CB7", 100, 10.0, False),
    # CB7: Tier 2 findings cached repeat (record)
    ("cb7_tier2_cached_modelled_10k", "CB7-cached", 1000, None, False),
    ("cb7_tier2_cached_parts_10k", "CB7-cached", 1000, None, False),
    ("cb7_tier2_cached_ladder_10k", "CB7-cached", 1000, None, False),
    ("cb7_tier2_cached_cap_power_10k", "CB7-cached", 1000, None, False),
)

CASE_META = {name: (budget, obs, limit, has_apply) for name, budget, obs, limit, has_apply in CASES}
EXPECTED_CASE_NAMES = tuple(name for name, *_ in CASES)
EXPECTED_FIXTURES = (
    "parts_10k",
    "modelled_10k",
    "modelled_10k_tier1_toggled",
    "connected_roles_10k",
    "ladder_10k",
    "cap_power_10k",
)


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

    for key in ("HEAD", "TIMING_BIN"):
        check(key in mkv, f"machine.txt missing {key}")
        check(key in pkv, f"preserved.txt missing {key}")

    check(HEAD_RE.match(mkv["HEAD"]) is not None, f"machine.txt invalid HEAD: {mkv['HEAD']!r}")
    check(mkv["HEAD"] == pkv["HEAD"], f"HEAD mismatch between machine.txt and preserved.txt: {mkv['HEAD']} != {pkv['HEAD']}")

    m_timing = _extract_sha_line(mkv["TIMING_BIN"], "machine.txt TIMING_BIN")
    p_timing = _extract_sha_line(pkv["TIMING_BIN"], "preserved.txt TIMING_BIN")
    check(m_timing == p_timing, f"TIMING_BIN sha256 mismatch: {m_timing} != {p_timing}")

    check("rustc " in machine_text, "machine.txt missing staged rustc -Vv")
    check("cargo " in machine_text, "machine.txt missing staged cargo -V")
    check("STAGE_RUST_TOOLCHAIN" in mkv, "machine.txt missing STAGE_RUST_TOOLCHAIN")
    check("STAGE_RUNNER_CARGO_LOCK" in mkv, "machine.txt missing STAGE_RUNNER_CARGO_LOCK")
    _extract_sha_line(mkv["STAGE_RUST_TOOLCHAIN"], "STAGE_RUST_TOOLCHAIN")
    _extract_sha_line(mkv["STAGE_RUNNER_CARGO_LOCK"], "STAGE_RUNNER_CARGO_LOCK")

    if not is_dev_run:
        check(mkv.get("DEV_MODE") == "0", f"reference machine.txt DEV_MODE must be 0, got {mkv.get('DEV_MODE')!r}")
        check("i5-7300U" in machine_text, "reference machine.txt missing Orion CPU i5-7300U")
        check("20HES0Y906" in machine_text, "reference machine.txt missing Orion DMI product 20HES0Y906")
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


def _validate_findings_counts(rows: list[dict[str, str]]) -> dict[str, dict[str, int]]:
    int_fields = (
        "parts",
        "nets",
        "tier0",
        "tier1",
        "tier2",
        "dc_path_none",
        "power_via_capacitor_only",
        "ground_fragmented",
        "source_loop",
        "output_conflict",
        "input_undriven",
        "pin_no_connect_wired",
    )
    parsed: dict[str, dict[str, int]] = {}
    for row in rows:
        fixture = row.get("fixture", "").strip()
        check(fixture in EXPECTED_FIXTURES, f"unexpected fixture in c3_findings_counts.csv: {fixture!r}")
        check(fixture not in parsed, f"duplicate fixture in c3_findings_counts.csv: {fixture!r}")
        vals = {k: int(row[k]) for k in int_fields}
        check(all(v >= 0 for v in vals.values()), f"negative count in c3_findings_counts.csv for {fixture}: {vals}")
        check(vals["parts"] == 10_000, f"{fixture}: expected 10000 parts, got {vals['parts']}")
        check(
            vals["tier2"]
            == vals["dc_path_none"]
            + vals["power_via_capacitor_only"]
            + vals["ground_fragmented"]
            + vals["source_loop"],
            f"{fixture}: tier2 sum mismatch in {vals}",
        )
        parsed[fixture] = vals

    check(
        tuple(parsed.keys()) == EXPECTED_FIXTURES or set(parsed.keys()) == set(EXPECTED_FIXTURES),
        f"c3_findings_counts.csv fixture mismatch: got {sorted(parsed.keys())}",
    )
    check(
        parsed["modelled_10k_tier1_toggled"]["tier1"] == parsed["modelled_10k"]["tier1"] + 1
        and parsed["modelled_10k_tier1_toggled"]["output_conflict"] == 1,
        "c3_findings_counts.csv: modelled_10k_tier1_toggled did not toggle output.conflict",
    )
    check(
        parsed["connected_roles_10k"]["output_conflict"] > 0
        and parsed["connected_roles_10k"]["input_undriven"] > 0,
        "c3_findings_counts.csv: connected_roles_10k must trigger output.conflict and input.undriven",
    )
    check(
        parsed["ladder_10k"]["dc_path_none"] > 0,
        "c3_findings_counts.csv: ladder_10k must trigger dc_path.none",
    )
    cp = parsed["cap_power_10k"]
    check(
        cp["dc_path_none"] > 0
        and cp["power_via_capacitor_only"] > 0
        and cp["ground_fragmented"] > 0
        and cp["source_loop"] > 0,
        f"c3_findings_counts.csv: cap_power_10k must trigger all 4 Tier 2 rules, got {cp}",
    )
    return parsed


def summarize_archive(archive_path: Path, allow_dev_obs: bool = False) -> str:
    check(archive_path.is_file(), f"archive not found: {archive_path}")

    # case -> list of (p50_ms, p95_ms, p99_ms, max_ms, mean_ms)
    groups: dict[str, list[tuple[float, float, float, float, float]]] = {}
    apply_groups: dict[str, list[tuple[float, float, float, float, float]]] = {}
    passes: dict[str, set[str]] = {}
    row_counts: dict[str, int] = {}
    findings_counts: dict[str, dict[str, int]] | None = None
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
                check(not is_dev_run, f"duplicate DEV_MODE member in archive: {member.name}")
                is_dev_run = True
                continue

            if name == "machine.txt":
                check(machine_text is None, f"duplicate machine.txt member in archive: {member.name}")
                machine_text = decode_text(raw_bytes)
                continue

            if name == "preserved.txt":
                check(preserved_text is None, f"duplicate preserved.txt member in archive: {member.name}")
                preserved_text = decode_text(raw_bytes)
                continue

            if name == "planned-order.txt":
                check(planned_lines is None, f"duplicate planned-order.txt member in archive: {member.name}")
                planned_lines = [ln.strip() for ln in decode_text(raw_bytes).splitlines() if ln.strip()]
                continue

            if name == "order.txt":
                check(order_tags is None, f"duplicate order.txt member in archive: {member.name}")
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
                tag = name[: -len(".before.txt")]
                check(tag not in before_snapshots, f"duplicate before snapshot in archive: {member.name}")
                before_snapshots[tag] = decode_text(raw_bytes)
                continue

            if name.endswith(".after.txt"):
                tag = name[: -len(".after.txt")]
                check(tag not in after_snapshots, f"duplicate after snapshot in archive: {member.name}")
                after_snapshots[tag] = decode_text(raw_bytes)
                continue

            if not name.endswith(".csv"):
                continue

            stem = Path(name).stem
            rows = list(csv.DictReader(io.StringIO(decode_text(raw_bytes))))

            if stem == "c3_findings_counts":
                check(findings_counts is None, "duplicate c3_findings_counts.csv")
                findings_counts = _validate_findings_counts(rows)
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

    check(findings_counts is not None, "missing c3_findings_counts.csv")

    lines: list[str] = []
    if is_dev_run:
        lines.append("MODE: NON-REFERENCE DEV RUN (certifies NO budgets; AGENTS.md rule 3)")
    else:
        lines.append("MODE: REFERENCE ARCHIVE SUMMARY (requires Orion section 2.1 human verification at HC4)")

    lines.append("")
    lines.append("C3 Active Findings Verification (Tier 0 / Tier 1 / Tier 2 across 10k fixtures):")
    for fixture in EXPECTED_FIXTURES:
        fc = findings_counts[fixture]
        lines.append(
            f"  {fixture}: parts={fc['parts']} nets={fc['nets']} "
            f"tier0={fc['tier0']} tier1={fc['tier1']} tier2={fc['tier2']} "
            f"(dc_path.none={fc['dc_path_none']} power.via_capacitor_only={fc['power_via_capacitor_only']} "
            f"ground.fragmented={fc['ground_fragmented']} source_loop={fc['source_loop']}; "
            f"output.conflict={fc['output_conflict']} input.undriven={fc['input_undriven']} "
            f"pin.no_connect_wired={fc['pin_no_connect_wired']})"
        )

    lines.append("")
    lines.append("Median of 10 uninstrumented rotating passes (nearest-rank per pass):")
    budgeted_total = 0
    budgeted_pass = 0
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
            budgeted_total += 1
            if med_p99 <= limit_ms:
                budgeted_pass += 1
                cmp = f"PASS median_p99 <= {limit_ms:.3f} ms"
            else:
                cmp = f"OVER median_p99 > {limit_ms:.3f} ms"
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

    verdict = "ALL_WITHIN_BUDGET" if budgeted_pass == budgeted_total else "OVER_BUDGET"
    lines.append("")
    lines.append(f"BUDGET_CHECK: {verdict} ({budgeted_pass}/{budgeted_total} budgeted cases within threshold)")

    return "\n".join(lines)


def _write_synthetic_archive(
    dest: Path,
    drop_case: str | None = None,
    swap_order: bool = False,
    drop_snapshot: bool = False,
    empty_snapshot: bool = False,
    bad_snap_mode: str | None = None,
    drop_counts: bool = False,
    bad_counts_mode: str | None = None,
    drop_machine: bool = False,
    non_orion_machine: bool = False,
    dup_member: str | None = None,
    mismatch_head: bool = False,
    mismatch_bin: bool = False,
    dev_mode: bool = False,
    obs_override: int | None = None,
    over_budget_case: str | None = None,
) -> None:
    head = "a" * 40
    t_sha = "1" * 64
    tc_sha = "3" * 64
    lock_sha = "4" * 64
    snap_ok = (
        "2026-12-16T00:00:00Z\n"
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
        "2026-12-16T00:00:00Z\n"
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
            hw_lines = "" if (dev_mode or non_orion_machine) else "Model name: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz\n20HES0Y906\n"
            machine_body = (
                f"{hw_lines}"
                "rustc 1.98.1 (48a229cea 2026-09-01)\n"
                "cargo 1.98.1 (797e8a9bc 2026-08-05)\n"
                f"STAGE_RUST_TOOLCHAIN={tc_sha}  rust-toolchain.toml\n"
                f"STAGE_RUNNER_CARGO_LOCK={lock_sha}  Cargo.lock\n"
                f"DEV_MODE={1 if dev_mode else 0}\n"
                f"TIMING_BIN={t_sha}  /tmp/timing\n"
                f"HEAD={head}\n"
                "GIT_STATUS_BEFORE<<EOF\n"
                "EOF\n"
            )
            add_text("raw/machine.txt", machine_body)
            if dup_member == "machine.txt":
                add_text("raw/extra/machine.txt", machine_body)
        preserved_body = (
            f"TIMING_BIN={'9' * 64 if mismatch_bin else t_sha}  /tmp/timing\n"
            f"HEAD={'b' * 40 if mismatch_head else head}\n"
            "GIT_STATUS_AFTER<<EOF\n"
            "EOF\n"
        )
        add_text("raw/preserved.txt", preserved_body)
        if dup_member == "preserved.txt":
            add_text("raw/extra/preserved.txt", preserved_body)

        sched = expected_schedule()
        planned_body = "\n".join(sched) + "\n"
        add_text("raw/planned-order.txt", planned_body)
        if dup_member == "planned-order.txt":
            add_text("raw/extra/planned-order.txt", planned_body)
        order = list(sched)
        if swap_order and len(order) >= 2:
            order[0], order[1] = order[1], order[0]
        order_body = "\n".join(f"2026-12-16T00:00:00Z {t}" for t in order) + "\n"
        add_text("raw/order.txt", order_body)
        if dup_member == "order.txt":
            add_text("raw/extra/order.txt", order_body)

        snap_default = snap_dev if dev_mode else snap_ok
        for tag in sched:
            if not (drop_snapshot and tag == sched[0]):
                before_body = snap_default
                if empty_snapshot and tag == sched[0]:
                    before_body = ""
                elif bad_snap_mode is not None and tag == sched[0]:
                    if bad_snap_mode == "bad_ts":
                        before_body = snap_default.replace("2026-12-16T00:00:00Z", "2026-99-99T99:99:99Z", 1)
                    elif bad_snap_mode == "bad_proc":
                        before_body = snap_default + "bogus process row\n"
                    elif bad_snap_mode == "split_mains_blank_line":
                        before_body = (
                            "2026-12-16T00:00:00Z\n"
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
                            "2026-12-16T00:00:00Z\n"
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
            base_ns = 15_000_000 if case == over_budget_case else 1_000
            header = "sample,ns,apply_ns\n" if has_apply else "sample,ns\n"
            rows = [
                f"{i},{base_ns + i},{2000 + i}\n" if has_apply else f"{i},{base_ns + i}\n"
                for i in range(n)
            ]
            add_text(f"raw/{tag}.csv", header + "".join(rows))

        if not drop_counts:
            t1_toggled = 1 if bad_counts_mode != "no_toggle" else 0
            conn_oc = 250 if bad_counts_mode != "no_connected_roles" else 0
            cap_pvc = 20 if bad_counts_mode != "missing_rule" else 0
            cap_t2 = 160 + cap_pvc + 1 + 20
            if bad_counts_mode == "bad_sum":
                cap_t2 += 5
            add_text(
                "raw/c3_findings_counts.csv",
                "fixture,parts,nets,tier0,tier1,tier2,dc_path_none,power_via_capacitor_only,ground_fragmented,source_loop,output_conflict,input_undriven,pin_no_connect_wired\n"
                "parts_10k,10000,24650,100,0,423,423,0,0,0,0,0,0\n"
                "modelled_10k,10000,24650,100,0,0,0,0,0,0,0,0,0\n"
                f"modelled_10k_tier1_toggled,10000,24649,100,{t1_toggled},0,0,0,0,0,{t1_toggled},0,0\n"
                f"connected_roles_10k,10000,2752,0,{conn_oc + 500},0,0,0,0,0,{conn_oc},500,0\n"
                "ladder_10k,10000,10001,10,0,3313,3313,0,0,0,0,0,0\n"
                f"cap_power_10k,10000,7200,0,0,{cap_t2},160,{cap_pvc},1,20,0,0,0\n",
            )


def run_self_test() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        tdir = Path(tmp)
        good = tdir / "good.tar.gz"
        _write_synthetic_archive(good)
        out = summarize_archive(good)
        check("ALL_WITHIN_BUDGET (25/25" in out, f"self-test expected ALL_WITHIN_BUDGET (25/25): {out}")
        check("cb7_tier2_full_recompute_cap_power_10k" in out, "self-test missing CB7 cap_power output")
        check("cb1_modelled_10k_tier1_toggle" in out, "self-test missing CB1 tier1 toggle output")
        check("cb1_connected_roles_10k_wire_add" in out, "self-test missing CB1 connected_roles wire_add output")

        # Over-budget synthetic archive must report OVER_BUDGET (24/25)
        over = tdir / "over-budget.tar.gz"
        _write_synthetic_archive(over, over_budget_case="cb7_tier2_full_recompute_ladder_10k")
        out_over = summarize_archive(over)
        check("OVER_BUDGET (24/25" in out_over, f"self-test expected OVER_BUDGET (24/25): {out_over}")
        check("OVER median_p99 > 10.000 ms" in out_over, "self-test missing CB7 OVER marker")

        # --allow-dev-obs succeeds only with DEV_MODE
        good_dev = tdir / "good-dev.tar.gz"
        _write_synthetic_archive(good_dev, dev_mode=True, obs_override=5)
        out_dev = summarize_archive(good_dev, allow_dev_obs=True)
        check("NON-REFERENCE DEV RUN" in out_dev, "self-test missing dev mode banner")

        neg_cases: tuple[tuple[str, dict[str, object], bool], ...] = (
            ("missing pass", {"drop_case": "cb7_tier2_full_recompute_modelled_10k"}, False),
            ("swapped order", {"swap_order": True}, False),
            ("missing before snapshot", {"drop_snapshot": True}, False),
            ("empty before snapshot", {"empty_snapshot": True}, False),
            ("bad snapshot calendar timestamp", {"bad_snap_mode": "bad_ts"}, False),
            ("bogus snapshot process row", {"bad_snap_mode": "bad_proc"}, False),
            ("split mains across blank line", {"bad_snap_mode": "split_mains_blank_line"}, False),
            ("invalid reference ps header", {"bad_snap_mode": "bad_ps_header"}, False),
            ("offline mains with online usb", {"bad_snap_mode": "offline_mains_online_usb"}, False),
            ("missing findings counts", {"drop_counts": True}, False),
            ("tier1 toggle did not fire", {"bad_counts_mode": "no_toggle"}, False),
            ("connected_roles missing output_conflict", {"bad_counts_mode": "no_connected_roles"}, False),
            ("cap_power missing rule", {"bad_counts_mode": "missing_rule"}, False),
            ("tier2 sum mismatch", {"bad_counts_mode": "bad_sum"}, False),
            ("missing machine.txt", {"drop_machine": True}, False),
            ("non-orion machine in reference archive", {"non_orion_machine": True}, False),
            ("duplicate machine.txt", {"dup_member": "machine.txt"}, False),
            ("duplicate preserved.txt", {"dup_member": "preserved.txt"}, False),
            ("duplicate planned-order.txt", {"dup_member": "planned-order.txt"}, False),
            ("duplicate order.txt", {"dup_member": "order.txt"}, False),
            ("mismatched HEAD", {"mismatch_head": True}, False),
            ("mismatched TIMING_BIN", {"mismatch_bin": True}, False),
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
    print(f"SELF-TEST PASSED: valid/over-budget/dev archives verified and all {len(neg_cases)} negative checks rejected.")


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
