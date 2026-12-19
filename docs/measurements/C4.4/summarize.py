"""Summarize and validate a frozen 10-pass C4.4 (`HC5`) campaign archive (`raw.tar.gz`).

Reads an archive path (`raw.tar.gz`) or attempt directory argument, or runs `--self-test`.
Performs explicit runtime validation (never `assert`, so `python3 -O` / `PYTHONOPTIMIZE` cannot
bypass any check):
  - frozen 26-case timed set covering:
      * CB1 standard (<= 0.2 ms) and HC2-amended bulk (<= 3.0 ms) cases with recognition active
        (`Circuit::update + Journal::record + OutlineCache::update + Recognition::update`) across
        Parts10k, 20k-chain, 5k-bridge, Modelled10k, and connected_roles_10k, reporting additive
        `circuit_ns` / `rec_ns` / total `elapsed_ns` breakdowns (plus paired `apply_ns`),
      * CB8 incremental rematch (`<= 1.0 ms`, `Recognition::update` only) on
        `recognition_sheet_10k` (10,000 parts, 5,000 structures, 0 truncated), plus recorded full
        `Recognition::build`, `Channels::build`, and `PowerGraph::build`,
  - exact pass coverage (`01` through `10`) with frozen per-case sample counts,
  - `planned-order.txt` matches the frozen 260-invocation 10-pass rotating schedule and
    `order.txt` matches `planned-order.txt` 1-for-1,
  - `machine.txt` and `preserved.txt` exist, are non-empty, record matching `HEAD` and
    `TIMING_BIN` SHA-256 digests, record staged `rustc -Vv`, `cargo -V`, `rust-toolchain.toml`,
    and `Cargo.lock` provenance, and report a clean `git status` on reference runs,
  - before and after condition snapshots exist and are non-empty and well-formed for every
    timed invocation (UTC ISO timestamp, process list, plus AC Mains online, `performance`
    governors, and loadavg on reference runs),
  - `c4_rec10k_counts.csv` verifies 10,000 parts, 5,000 structures (1,250 of each of the 4 kinds),
    0 truncated anchors, 0 skipped channels, and active channel groups / rails,
  - `c4_eval_audit.csv` covers all 27 fixtures (`hb01`–`hb20` + `reg01`–`reg07`) and computes
    deterministic TP / FP / FN, precision, and recall against the independent electrical
    ground-truth tables below, plus explicit `CQ12` evidence rows,
  - duplicate archive metadata members are rejected, and `--allow-dev-obs` is refused unless
    `DEV_MODE` is present in the archive.

This script never certifies a budget on its own: CB1 and CB8 compliance require a complete
campaign on Orion under canvas-plan section 2.1 and owner review at HC5.
"""

from __future__ import annotations

import csv
from collections import defaultdict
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

# Frozen 26-case list:
#   (name, budget_id, expected_samples, budget_limit_ms_or_None, has_breakdown, has_apply_ns)
CASES: tuple[tuple[str, str, int, float | None, bool, bool], ...] = (
    # CB1 (recognition active): 8 frozen command-boundary cases
    ("cb1_doc_10k_wire_add", "CB1-standard", 1000, 0.2, True, True),
    ("cb1_doc_10k_wire_delete", "CB1-standard", 1000, 0.2, True, True),
    ("cb1_doc_10k_move_100", "CB1-bulk", 1000, 3.0, True, True),
    ("cb1_doc_10k_move_100_connected", "CB1-bulk", 1000, 3.0, True, True),
    ("cb1_doc_chain_20k_add", "CB1-standard", 1000, 0.2, True, True),
    ("cb1_doc_chain_20k_delete", "CB1-standard", 1000, 0.2, True, True),
    ("cb1_doc_label_bridge_add", "CB1-bulk", 1000, 3.0, True, True),
    ("cb1_doc_label_bridge_delete", "CB1-bulk", 1000, 3.0, True, True),
    # CB1 (recognition active): C1.7/C1.8/C3.3 apply/undo continuity on Parts10k
    ("cb1_move_100_parts_10k_apply", "CB1-bulk", 100, 3.0, True, False),
    ("cb1_move_100_parts_10k_undo", "CB1-bulk", 100, 3.0, True, False),
    ("cb1_move_100_wires_10k_apply", "CB1-standard", 100, 0.2, True, False),
    ("cb1_move_100_wires_10k_undo", "CB1-standard", 100, 0.2, True, False),
    ("cb1_move_100_mixed_10k_apply", "CB1-bulk", 100, 3.0, True, False),
    ("cb1_move_100_mixed_10k_undo", "CB1-standard", 100, 0.2, True, False),
    # CB1 (recognition active): Modelled10k
    ("cb1_modelled_10k_wire_add", "CB1-standard", 1000, 0.2, True, True),
    ("cb1_modelled_10k_wire_delete", "CB1-standard", 1000, 0.2, True, True),
    ("cb1_modelled_10k_tier1_toggle", "CB1-standard", 1000, 0.2, True, True),
    ("cb1_modelled_10k_move_100_parts_apply", "CB1-bulk", 100, 3.0, True, False),
    ("cb1_modelled_10k_move_100_parts_undo", "CB1-bulk", 100, 3.0, True, False),
    # CB1 (recognition active): connected_roles_10k
    ("cb1_connected_roles_10k_wire_add", "CB1-standard", 1000, 0.2, True, True),
    ("cb1_connected_roles_10k_wire_delete", "CB1-standard", 1000, 0.2, True, True),
    # CB8: recognition_sheet_10k
    ("cb8_rematch_one_part_rec10k_apply", "CB8", 200, 1.0, True, True),
    ("cb8_rematch_one_part_rec10k_undo", "CB8", 200, 1.0, True, True),
    ("cb8_full_pass_rec10k", "CB8-record", 20, None, False, False),
    ("cb8_channels_build_rec10k", "C4.2-record", 20, None, False, False),
    ("cb8_power_graph_build_rec10k", "C4.3-record", 20, None, False, False),
)

CASE_META = {
    name: (budget, obs, limit, has_bd, has_apply)
    for name, budget, obs, limit, has_bd, has_apply in CASES
}
EXPECTED_CASE_NAMES = tuple(name for name, *_ in CASES)

EXPECTED_EVAL_FIXTURES = (
    "hb01_voltage_divider",
    "hb02_rc_lowpass",
    "hb03_lc_bandpass",
    "hb04_opamp_inverting",
    "hb05_opamp_noninverting",
    "hb06_opamp_follower_cascade",
    "hb07_channel_array_4ch",
    "hb08_channel_array_8ch_mismatch",
    "hb09_dual_rail_regulator_tree",
    "hb10_decoupling_hub_36pins",
    "hb11_unconnected_pins_audit",
    "hb12_missing_ground_name_only",
    "hb13_zero_label_reference",
    "hb14_duplicate_and_blank_designators",
    "hb15_multiple_and_case_labels",
    "hb16_tier1_role_conflicts",
    "hb17_bjt_common_emitter",
    "hb18_mosfet_hbridge_half",
    "hb19_opto_isolated_stage",
    "hb20_special_names_and_unlabelled",
    "reg01_single_rail_consumer",
    "reg02_two_regulators_series",
    "reg03_two_sources_one_rail",
    "reg04_regulator_cycle",
    "reg05_decoupling_bank_vs_name",
    "reg06_cq12_regulator_non_rail_input",
    "reg07_cq12_ac_pulse_sense_sources",
)

# Independent electrical ground-truth expectations for hb01-hb20 and reg01-reg07,
# derived directly from the schematics in `crates/omnia-circuit/tests/questions/sheets.rs`
# and `crates/omnia-circuit/tests/fixtures/regulator.rs` (NOT from matcher output).
ALL_PATTERN_KINDS = (
    "divider",
    "rc_lowpass",
    "rc_highpass",
    "lc_lowpass",
    "lc_highpass",
    "pull_up",
    "pull_down",
    "decoupling",
    "opamp_inverting",
    "opamp_non_inverting",
    "opamp_follower",
)

GROUND_TRUTH_STRUCTURES: dict[str, dict[str, int]] = {
    "hb01_voltage_divider": {"divider": 1},
    "hb02_rc_lowpass": {"rc_lowpass": 1},  # loaded by R2 (100k) -> 3 passive pins on FILT
    "hb03_lc_bandpass": {"lc_lowpass": 2},  # 2-section ladder -> 3 passive pins on LC_MID, RF_OUT
    "hb04_opamp_inverting": {"opamp_inverting": 1},
    "hb05_opamp_noninverting": {"opamp_non_inverting": 1, "decoupling": 1},
    "hb06_opamp_follower_cascade": {"opamp_follower": 1, "opamp_inverting": 1},  # U2 has R2||C1
    "hb07_channel_array_4ch": {"rc_lowpass": 4},  # each CH*_FILT also has pull-up R5..R8
    "hb08_channel_array_8ch_mismatch": {"rc_lowpass": 8},
    "hb09_dual_rail_regulator_tree": {"decoupling": 2},
    "hb10_decoupling_hub_36pins": {"decoupling": 20},
    "hb11_unconnected_pins_audit": {},
    "hb12_missing_ground_name_only": {"divider": 1},
    "hb13_zero_label_reference": {"pull_up": 1},
    "hb14_duplicate_and_blank_designators": {},
    "hb15_multiple_and_case_labels": {"divider": 1},
    "hb16_tier1_role_conflicts": {},  # intentional output-conflict bus test, not followers
    "hb17_bjt_common_emitter": {"divider": 1},
    "hb18_mosfet_hbridge_half": {},
    "hb19_opto_isolated_stage": {"pull_up": 1},
    "hb20_special_names_and_unlabelled": {},
    "reg01_single_rail_consumer": {},
    "reg02_two_regulators_series": {},
    "reg03_two_sources_one_rail": {},
    "reg04_regulator_cycle": {},
    "reg05_decoupling_bank_vs_name": {},
    "reg06_cq12_regulator_non_rail_input": {},
    "reg07_cq12_ac_pulse_sense_sources": {},
}

GROUND_TRUTH_CHANNELS: dict[str, dict[str, int]] = {
    "hb07_channel_array_4ch": {"rc_lowpass": 1},
    "hb08_channel_array_8ch_mismatch": {"rc_lowpass": 1},
    "hb10_decoupling_hub_36pins": {"decoupling": 1},
}

GROUND_TRUTH_REGULATORS: dict[str, int] = {
    "reg02_two_regulators_series": 2,
    "reg04_regulator_cycle": 2,
    "reg06_cq12_regulator_non_rail_input": 1,
}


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


def _validate_rec10k_counts(rows: list[dict[str, str]]) -> dict[str, int]:
    metrics: dict[str, int] = {}
    for row in rows:
        k = row.get("metric", "").strip()
        check(bool(k), f"empty metric key in c4_rec10k_counts.csv: {row!r}")
        check(k not in metrics, f"duplicate metric in c4_rec10k_counts.csv: {k!r}")
        v = int(row["value"])
        check(v >= 0, f"negative metric value for {k}: {v}")
        metrics[k] = v
    check(metrics.get("parts") == 10_000, f"rec10k parts != 10000: {metrics.get('parts')}")
    check(metrics.get("structures") == 5_000, f"rec10k structures != 5000: {metrics.get('structures')}")
    check(metrics.get("truncated") == 0, f"rec10k truncated != 0: {metrics.get('truncated')}")
    check(metrics.get("channel_skipped") == 0, f"rec10k channel_skipped != 0: {metrics.get('channel_skipped')}")
    for kind in ("divider", "opamp_non_inverting", "rc_lowpass", "decoupling"):
        check(metrics.get(f"kind.{kind}") == 1_250, f"rec10k kind.{kind} != 1250: {metrics.get(f'kind.{kind}')}")
    check(metrics.get("channel_groups", 0) > 0, "rec10k channel_groups must be > 0")
    check(metrics.get("rails", 0) > 0, "rec10k rails must be > 0")
    return metrics


def _pr_tuple(tp: int, fp: int, fn: int) -> tuple[str, str]:
    prec = f"{tp / (tp + fp):.4f}" if (tp + fp) > 0 else "n/a"
    rec = f"{tp / (tp + fn):.4f}" if (tp + fn) > 0 else "n/a"
    return prec, rec


def _validate_eval_audit(rows: list[dict[str, str]]) -> dict[str, object]:
    seen_summary: set[str] = set()
    actual_struct: dict[str, dict[str, int]] = defaultdict(lambda: defaultdict(int))
    actual_chan: dict[str, dict[str, int]] = defaultdict(lambda: defaultdict(int))
    actual_reg: dict[str, int] = defaultdict(int)
    truncated_total = 0
    rails_by_fixture: dict[str, list[dict[str, str]]] = defaultdict(list)
    regs_by_fixture: dict[str, list[dict[str, str]]] = defaultdict(list)
    structs_by_fixture: dict[str, list[dict[str, str]]] = defaultdict(list)
    chans_by_fixture: dict[str, list[dict[str, str]]] = defaultdict(list)

    for row in rows:
        fx = row.get("fixture", "").strip()
        cat = row.get("category", "").strip()
        kind = row.get("kind", "").strip()
        check(fx in EXPECTED_EVAL_FIXTURES, f"unexpected fixture in c4_eval_audit.csv: {fx!r}")
        if cat == "summary":
            check(fx not in seen_summary, f"duplicate summary row for {fx}")
            seen_summary.add(fx)
        elif cat == "structure":
            actual_struct[fx][kind] += 1
            structs_by_fixture[fx].append(row)
        elif cat == "truncated":
            truncated_total += 1
        elif cat == "channel_group":
            actual_chan[fx][kind] += 1
            chans_by_fixture[fx].append(row)
        elif cat == "rail":
            rails_by_fixture[fx].append(row)
        elif cat == "regulator":
            actual_reg[fx] += 1
            regs_by_fixture[fx].append(row)
        else:
            check(False, f"unexpected category {cat!r} in c4_eval_audit.csv")

    missing = set(EXPECTED_EVAL_FIXTURES) - seen_summary
    check(not missing, f"c4_eval_audit.csv missing summary rows for: {sorted(missing)}")

    # Compute per-pattern and overall TP/FP/FN
    by_kind: dict[str, list[int]] = {k: [0, 0, 0] for k in ALL_PATTERN_KINDS}
    mismatches: list[str] = []
    for fx in EXPECTED_EVAL_FIXTURES:
        exp_map = GROUND_TRUTH_STRUCTURES[fx]
        act_map = actual_struct[fx]
        for k in ALL_PATTERN_KINDS:
            e = exp_map.get(k, 0)
            a = act_map.get(k, 0)
            tp = min(e, a)
            fp = max(a - e, 0)
            fn = max(e - a, 0)
            by_kind[k][0] += tp
            by_kind[k][1] += fp
            by_kind[k][2] += fn
            if fp or fn:
                mismatches.append(f"{fx}:{k} exp={e} act={a} (FP={fp}, FN={fn})")

    # Channels TP/FP/FN
    ch_tp = ch_fp = ch_fn = 0
    ch_mismatches: list[str] = []
    for fx in EXPECTED_EVAL_FIXTURES:
        exp_c = GROUND_TRUTH_CHANNELS.get(fx, {})
        act_c = actual_chan[fx]
        for k in set(exp_c.keys()) | set(act_c.keys()):
            e = exp_c.get(k, 0)
            a = act_c.get(k, 0)
            ch_tp += min(e, a)
            ch_fp += max(a - e, 0)
            ch_fn += max(e - a, 0)
            if e != a:
                ch_mismatches.append(f"{fx}:{k} exp={e} act={a}")

    # Regulators TP/FP/FN
    reg_tp = reg_fp = reg_fn = 0
    for fx in EXPECTED_EVAL_FIXTURES:
        e = GROUND_TRUTH_REGULATORS.get(fx, 0)
        a = actual_reg.get(fx, 0)
        reg_tp += min(e, a)
        reg_fp += max(a - e, 0)
        reg_fn += max(e - a, 0)

    return {
        "by_kind": by_kind,
        "mismatches": mismatches,
        "truncated_total": truncated_total,
        "channels": (ch_tp, ch_fp, ch_fn, ch_mismatches),
        "regulators": (reg_tp, reg_fp, reg_fn),
        "rails_by_fixture": rails_by_fixture,
        "regs_by_fixture": regs_by_fixture,
    }


def summarize_archive(archive_path: Path, allow_dev_obs: bool = False) -> str:
    check(archive_path.is_file(), f"archive not found: {archive_path}")

    groups: dict[str, list[tuple[float, float, float, float, float]]] = {}
    circuit_groups: dict[str, list[float]] = {}
    rec_groups: dict[str, list[float]] = {}
    apply_groups: dict[str, list[float]] = {}
    passes: dict[str, set[str]] = {}
    row_counts: dict[str, int] = {}
    rec10k_counts: dict[str, int] | None = None
    eval_audit: dict[str, object] | None = None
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

            if stem == "c4_rec10k_counts":
                check(rec10k_counts is None, "duplicate c4_rec10k_counts.csv")
                rec10k_counts = _validate_rec10k_counts(rows)
                continue
            if stem == "c4_eval_audit":
                check(eval_audit is None, "duplicate c4_eval_audit.csv")
                eval_audit = _validate_eval_audit(rows)
                continue

            check("-" in stem, f"unexpected CSV filename (missing pass prefix): {name}")
            pass_id, case_name = stem.split("-", 1)
            check(pass_id in EXPECTED_PASSES, f"unexpected pass id {pass_id!r} in {name}")
            check(case_name in CASE_META, f"unexpected case {case_name!r} in {name}")
            check(pass_id not in passes.get(case_name, set()), f"duplicate pass {pass_id} for {case_name}")

            budget_id, expected_obs, _, has_bd, has_apply = CASE_META[case_name]
            check(len(rows) > 0, f"empty CSV: {name}")
            if not allow_dev_obs:
                check(len(rows) == expected_obs, f"{name}: expected {expected_obs} rows, got {len(rows)}")

            ns_vals = sorted(int(r["ns"]) for r in rows)
            check(ns_vals[0] >= 1, f"{name}: non-positive ns value {ns_vals[0]}")
            groups.setdefault(case_name, []).append(
                (
                    nearest_rank(ns_vals, 50) / 1e6,
                    nearest_rank(ns_vals, 95) / 1e6,
                    nearest_rank(ns_vals, 99) / 1e6,
                    ns_vals[-1] / 1e6,
                    statistics.fmean(ns_vals) / 1e6,
                )
            )
            if has_bd:
                c_vals = sorted(int(r["circuit_ns"]) for r in rows)
                r_vals = sorted(int(r["rec_ns"]) for r in rows)
                check(c_vals[0] >= 1 and r_vals[0] >= 1, f"{name}: non-positive breakdown ns")
                circuit_groups.setdefault(case_name, []).append(nearest_rank(c_vals, 99) / 1e6)
                rec_groups.setdefault(case_name, []).append(nearest_rank(r_vals, 99) / 1e6)
            if has_apply:
                a_vals = sorted(int(r["apply_ns"]) for r in rows)
                check(a_vals[0] >= 1, f"{name}: non-positive apply_ns")
                apply_groups.setdefault(case_name, []).append(nearest_rank(a_vals, 99) / 1e6)

            passes.setdefault(case_name, set()).add(pass_id)
            row_counts[name] = len(rows)

    check(not (allow_dev_obs and not is_dev_run), "--allow-dev-obs refused without DEV_MODE in archive")
    _validate_provenance(machine_text, preserved_text, is_dev_run)

    exp_sched = expected_schedule()
    check(planned_lines == exp_sched, f"planned-order.txt mismatch (got {0 if planned_lines is None else len(planned_lines)}, expected {len(exp_sched)})")
    check(order_tags == exp_sched, f"order.txt mismatch vs planned-order.txt (got {0 if order_tags is None else len(order_tags)}, expected {len(exp_sched)})")

    for tag in exp_sched:
        check(tag in before_snapshots, f"missing {tag}.before.txt")
        check(tag in after_snapshots, f"missing {tag}.after.txt")
        _validate_snapshot(tag, "before", before_snapshots[tag], is_dev_run)
        _validate_snapshot(tag, "after", after_snapshots[tag], is_dev_run)

    check(set(groups.keys()) == set(EXPECTED_CASE_NAMES), f"case set mismatch: {sorted(set(EXPECTED_CASE_NAMES) ^ set(groups.keys()))}")
    for case_name in EXPECTED_CASE_NAMES:
        check(passes[case_name] == EXPECTED_PASSES, f"{case_name}: incomplete passes {sorted(passes[case_name])}")

    check(rec10k_counts is not None, "missing c4_rec10k_counts.csv in archive")
    check(eval_audit is not None, "missing c4_eval_audit.csv in archive")

    out: list[str] = []
    if is_dev_run:
        out.append("MODE: NON-REFERENCE DEV RUN (certifies NO budgets; AGENTS.md Rule 3)")
    else:
        out.append("MODE: Orion reference campaign archive (conditions/budgets require human review at HC5)")
    out.append(f"PASSES: 10 rotating passes x {len(EXPECTED_CASE_NAMES)} cases = {len(exp_sched)} invocations verified")
    out.append("")
    out.append(
        "case | budget | target_ms | med_p50_ms | med_p95_ms | med_p99_ms | p99_range_ms | max_ms "
        "| circuit_p99_ms | rec_p99_ms | apply_p99_ms | status"
    )
    out.append("-" * 138)
    budgeted_total = 0
    budgeted_pass = 0
    std_apply_total = 0
    std_apply_pass = 0
    for case_name, budget_id, _, limit_ms, has_bd, has_apply in CASES:
        runs = groups[case_name]
        med_p50 = statistics.median(r[0] for r in runs)
        med_p95 = statistics.median(r[1] for r in runs)
        p99s = [r[2] for r in runs]
        med_p99 = statistics.median(p99s)
        rng = f"{min(p99s):.6f}..{max(p99s):.6f}"
        max_ms = max(r[3] for r in runs)
        c_str = f"{statistics.median(circuit_groups[case_name]):.6f}" if has_bd else "-"
        r_str = f"{statistics.median(rec_groups[case_name]):.6f}" if has_bd else "-"
        med_apply_p99 = statistics.median(apply_groups[case_name]) if has_apply else None
        a_str = f"{med_apply_p99:.6f}" if med_apply_p99 is not None else "-"
        target_str = f"<= {limit_ms:.1f}" if limit_ms is not None else "record"
        over_apply = False
        if budget_id == "CB1-standard" and med_apply_p99 is not None:
            std_apply_total += 1
            if med_apply_p99 < 1.0:
                std_apply_pass += 1
            else:
                over_apply = True
        if limit_ms is None:
            status = "RECORDED"
        else:
            budgeted_total += 1
            if med_p99 <= limit_ms:
                budgeted_pass += 1
                status = "WITHIN_TARGET" if is_dev_run else "PASS_NUMERIC"
            else:
                status = "OVER_TARGET" if is_dev_run else "OVER_BUDGET"
            if over_apply:
                status = f"{status} (OVER_APPLY)"
        out.append(
            f"{case_name} | {budget_id} | {target_str} | {med_p50:.6f} | {med_p95:.6f} | "
            f"{med_p99:.6f} | {rng} | {max_ms:.6f} | {c_str} | {r_str} | {a_str} | {status}"
        )

    all_ok = (budgeted_pass == budgeted_total) and (std_apply_pass == std_apply_total)
    if is_dev_run:
        verdict = "ALL_WITHIN_TARGET" if all_ok else "OVER_TARGET"
    else:
        verdict = "ALL_WITHIN_BUDGET" if all_ok else "OVER_BUDGET"
    out.append("")
    out.append(
        f"BUDGET_CHECK: {verdict} ({budgeted_pass}/{budgeted_total} budgeted cases within "
        f"threshold; {std_apply_pass}/{std_apply_total} CB1-standard paired apply_p99 < 1.0 ms)"
    )

    out.append("")
    out.append("rec10k counts:")
    for k in sorted(rec10k_counts.keys()):
        out.append(f"  {k}={rec10k_counts[k]}")

    out.append("")
    out.append("Precision / recall audit on hb01-hb20 + reg01-reg07 (independent ground truth):")
    out.append("  pattern | TP | FP | FN | precision | recall")
    tot_tp = tot_fp = tot_fn = 0
    by_kind = eval_audit["by_kind"]
    for k in ALL_PATTERN_KINDS:
        tp, fp, fn = by_kind[k]
        tot_tp += tp
        tot_fp += fp
        tot_fn += fn
        prec, rec = _pr_tuple(tp, fp, fn)
        out.append(f"  {k} | {tp} | {fp} | {fn} | {prec} | {rec}")
    op, or_ = _pr_tuple(tot_tp, tot_fp, tot_fn)
    out.append(f"  OVERALL_PATTERNS | {tot_tp} | {tot_fp} | {tot_fn} | {op} | {or_}")
    out.append(f"  truncated_total={eval_audit['truncated_total']}")

    ch_tp, ch_fp, ch_fn, ch_mm = eval_audit["channels"]
    cp, cr = _pr_tuple(ch_tp, ch_fp, ch_fn)
    out.append(f"  CHANNELS | {ch_tp} | {ch_fp} | {ch_fn} | {cp} | {cr}")
    rg_tp, rg_fp, rg_fn = eval_audit["regulators"]
    rp, rr = _pr_tuple(rg_tp, rg_fp, rg_fn)
    out.append(f"  REGULATORS | {rg_tp} | {rg_fp} | {rg_fn} | {rp} | {rr}")

    out.append("  structure mismatches:")
    for m in eval_audit["mismatches"]:
        out.append(f"    - {m}")
    if ch_mm:
        out.append("  channel mismatches:")
        for m in ch_mm:
            out.append(f"    - {m}")

    out.append("")
    out.append("CQ12 evidence rows:")
    rails_by_fx = eval_audit["rails_by_fixture"]
    regs_by_fx = eval_audit["regs_by_fixture"]
    for fx in (
        "hb01_voltage_divider",
        "hb02_rc_lowpass",
        "hb03_lc_bandpass",
        "hb04_opamp_inverting",
        "hb12_missing_ground_name_only",
        "reg06_cq12_regulator_non_rail_input",
        "reg07_cq12_ac_pulse_sense_sources",
    ):
        for r in rails_by_fx.get(fx, []):
            if fx == "hb04_opamp_inverting" and r["evidence"] != "heuristic":
                continue
            out.append(f"  RAIL {fx}: {r['nets']} | {r['evidence']} | {r['detail']}")
        for e in regs_by_fx.get(fx, []):
            out.append(f"  REG  {fx}: {e['parts']} {e['nets']} | {e['detail']}")

    return "\n".join(out) + "\n"


def _make_synthetic_archive(
    dest: Path,
    *,
    is_dev: bool = False,
    over_budget: bool = False,
    over_apply: bool = False,
    dup_member: str | None = None,
    drop_snapshot: str | None = None,
    bad_gov: bool = False,
    bad_counts: bool = False,
    drop_eval_fx: str | None = None,
    bad_head: bool = False,
) -> None:
    sha_a = "a" * 64
    sha_b = "b" * 64
    sha_c = "c" * 64
    head_a = "1" * 40
    head_b = ("2" if bad_head else "1") * 40

    def add_bytes(tf: tarfile.TarFile, arcname: str, data: bytes) -> None:
        info = tarfile.TarInfo(arcname)
        info.size = len(data)
        tf.addfile(info, io.BytesIO(data))

    sched = expected_schedule()
    with tarfile.open(dest, "w:gz") as tf:
        if is_dev:
            add_bytes(tf, "raw/DEV_MODE", b"NON-REFERENCE DEV RUN\n")
        machine = "\n".join([
            "Linux orion 6.0 x86_64" if not is_dev else "Darwin dev arm64",
            "model name : i5-7300U" if not is_dev else "Apple M1 Max",
            "20HES0Y906" if not is_dev else "MacBookPro",
            "rustc 1.98.1 (test)",
            "cargo 1.98.1 (test)",
            f"STAGE_RUST_TOOLCHAIN={sha_a}  rust-toolchain.toml",
            f"STAGE_RUNNER_CARGO_LOCK={sha_b}  Cargo.lock",
            f"DEV_MODE={'1' if is_dev else '0'}",
            f"TIMING_BIN={sha_c}  c4-4-runner",
            f"HEAD={head_a}",
            "GIT_STATUS_BEFORE<<EOF",
            "EOF",
        ]) + "\n"
        preserved = "\n".join([
            f"TIMING_BIN={sha_c}  c4-4-runner",
            f"HEAD={head_b}",
            "GIT_STATUS_AFTER<<EOF",
            "EOF",
        ]) + "\n"
        add_bytes(tf, "raw/machine.txt", machine.encode())
        add_bytes(tf, "raw/preserved.txt", preserved.encode())
        if dup_member is not None:
            add_bytes(tf, f"raw/sub/{dup_member}", b"dup\n")
        add_bytes(tf, "raw/planned-order.txt", ("\n".join(sched) + "\n").encode())
        order_lines = [f"2026-12-18T00:00:00Z {t}" for t in sched]
        add_bytes(tf, "raw/order.txt", ("\n".join(order_lines) + "\n").encode())

        gov = "powersave" if bad_gov else "performance"
        snap = (
            "2026-12-18T00:00:00Z\n"
            "POWER_SUPPLY_NAME=AC\nPOWER_SUPPLY_TYPE=Mains\nPOWER_SUPPLY_ONLINE=1\n"
            f"{gov}\n0.10 0.10 0.10 1/100 123\n"
            "  PID  PPID COMM             %CPU ARGS\n"
            "    1     0 systemd           0.0 /sbin/init\n"
        ).encode()

        for tag in sched:
            if tag != drop_snapshot:
                add_bytes(tf, f"raw/{tag}.before.txt", snap)
                add_bytes(tf, f"raw/{tag}.after.txt", snap)
            _, cname = tag.split("-", 1)
            _, obs, limit_ms, has_bd, has_apply = CASE_META[cname]
            val = 5_000_000 if (over_budget and cname == "cb8_rematch_one_part_rec10k_apply") else 10_000
            if has_bd and has_apply:
                apply_val = 1_500_000 if (over_apply and cname == "cb1_doc_chain_20k_add") else 1000
                buf = ["sample,ns,circuit_ns,rec_ns,apply_ns"] + [
                    f"{i},{val},{val // 2},{val // 2},{apply_val}" for i in range(obs)
                ]
            elif has_bd:
                buf = ["sample,ns,circuit_ns,rec_ns"] + [
                    f"{i},{val},{val // 2},{val // 2}" for i in range(obs)
                ]
            else:
                buf = ["sample,ns"] + [f"{i},{val}" for i in range(obs)]
            add_bytes(tf, f"raw/{tag}.csv", ("\n".join(buf) + "\n").encode())

        counts_rows = [
            "metric,value",
            f"parts,{9999 if bad_counts else 10000}",
            "nets,5002",
            "structures,5000",
            "truncated,0",
            "kind.divider,1250",
            "kind.opamp_non_inverting,1250",
            "kind.rc_lowpass,1250",
            "kind.decoupling,1250",
            "channel_groups,4",
            "channel_members,5000",
            "channel_outliers,0",
            "channel_skipped,0",
            "rails,1",
            "regulators,0",
        ]
        add_bytes(tf, "raw/c4_rec10k_counts.csv", ("\n".join(counts_rows) + "\n").encode())

        eval_rows = ["fixture,category,kind,evidence,parts,nets,detail,derived_name,derived_value"]
        for fx in EXPECTED_EVAL_FIXTURES:
            if fx == drop_eval_fx:
                continue
            if fx == "hb04_opamp_inverting":
                eval_rows.append(
                    f'{fx},rail,rail,declared,,"VCC (net:""VCC"")",power_symbol:PWR1;sources=PWR1;kind=power,,'
                )
                eval_rows.append(
                    f'{fx},rail,rail,heuristic,,"VIN (net:""VIN"")",name:VIN;sources=;kind=signal,,'
                )
            eval_rows.append(f"{fx},summary,counts,,parts=1,nets=1,structures=0 truncated=0 channel_groups=0 rails=0 regulators=0,,")
        add_bytes(tf, "raw/c4_eval_audit.csv", ("\n".join(eval_rows) + "\n").encode())


def self_test() -> int:
    with tempfile.TemporaryDirectory(prefix="c44-selftest-") as td:
        d = Path(td)
        # 1. Valid reference archive
        p_ok = d / "ok-ref.tar.gz"
        _make_synthetic_archive(p_ok)
        out = summarize_archive(p_ok)
        check(
            "PASS_NUMERIC" in out
            and "OVER_BUDGET" not in out
            and "OVER_APPLY" not in out
            and "BUDGET_CHECK: ALL_WITHIN_BUDGET (23/23 budgeted cases within threshold; 9/9 CB1-standard paired apply_p99 < 1.0 ms)" in out,
            "valid reference self-test failed",
        )
        check(
            'RAIL hb04_opamp_inverting: VIN (net:"VIN") | heuristic | name:VIN;sources=;kind=signal' in out
            and "RAIL hb04_opamp_inverting: VCC" not in out,
            "hb04 CQ12 filtering self-test failed",
        )

        # 2. Over-budget control
        p_over = d / "over-ref.tar.gz"
        _make_synthetic_archive(p_over, over_budget=True)
        out_over = summarize_archive(p_over)
        check(
            "cb8_rematch_one_part_rec10k_apply" in out_over
            and "OVER_BUDGET" in out_over
            and "BUDGET_CHECK: OVER_BUDGET (22/23 budgeted cases within threshold; 9/9 CB1-standard paired apply_p99 < 1.0 ms)" in out_over,
            "over-budget control failed",
        )

        # 3. CB1-standard paired Doc::apply >= 1.0 ms control
        p_apply = d / "over-apply-ref.tar.gz"
        _make_synthetic_archive(p_apply, over_apply=True)
        out_apply = summarize_archive(p_apply)
        check(
            "cb1_doc_chain_20k_add" in out_apply
            and "PASS_NUMERIC (OVER_APPLY)" in out_apply
            and "BUDGET_CHECK: OVER_BUDGET (23/23 budgeted cases within threshold; 8/9 CB1-standard paired apply_p99 < 1.0 ms)" in out_apply,
            "over-apply control failed",
        )

        # 4. Valid dev archive
        p_dev = d / "ok-dev.tar.gz"
        _make_synthetic_archive(p_dev, is_dev=True)
        out_dev = summarize_archive(p_dev)
        check(
            "NON-REFERENCE DEV RUN" in out_dev
            and "WITHIN_TARGET" in out_dev
            and "BUDGET_CHECK: ALL_WITHIN_TARGET" in out_dev,
            "valid dev self-test failed",
        )
        check("NON-REFERENCE DEV RUN" in out_dev and "WITHIN_TARGET" in out_dev, "valid dev self-test failed")

        # 4. Negative rejection controls
        negatives = [
            ("dup-machine", {"dup_member": "machine.txt"}),
            ("dup-preserved", {"dup_member": "preserved.txt"}),
            ("drop-snap", {"drop_snapshot": expected_schedule()[0]}),
            ("bad-gov", {"bad_gov": True}),
            ("bad-counts", {"bad_counts": True}),
            ("drop-eval", {"drop_eval_fx": "hb01_voltage_divider"}),
            ("bad-head", {"bad_head": True}),
        ]
        for label, kwargs in negatives:
            p = d / f"{label}.tar.gz"
            _make_synthetic_archive(p, **kwargs)
            rejected = False
            try:
                summarize_archive(p)
            except SystemExit:
                rejected = True
            check(rejected, f"negative self-test {label} was not rejected")

        # 5. --allow-dev-obs refused on reference archive
        rejected_allow = False
        try:
            summarize_archive(p_ok, allow_dev_obs=True)
        except SystemExit:
            rejected_allow = True
        check(rejected_allow, "--allow-dev-obs was not refused on reference archive")

    print(f"C4.4 summarize.py self-test OK (4 positive + {len(negatives) + 1} negative checks)")
    return 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    allow_dev = False
    args: list[str] = []
    for a in argv:
        if a == "--allow-dev-obs":
            allow_dev = True
        elif a in ("-h", "--help"):
            print("Usage: python3 docs/measurements/C4.4/summarize.py [--allow-dev-obs] <raw.tar.gz|attempt-dir> | --self-test")
            return 0
        else:
            args.append(a)
    check(len(args) == 1, "expected exactly one archive or attempt directory argument")
    target = Path(args[0])
    if target.is_dir():
        target = target / "raw.tar.gz"
    sys.stdout.write(summarize_archive(target, allow_dev_obs=allow_dev))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
