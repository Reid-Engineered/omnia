"""Summarize and validate a frozen 10-pass S2.3 campaign archive (`raw.tar.gz`).

Reads an archive path (`raw.tar.gz`) or attempt directory argument, or runs `--self-test`.
Performs explicit runtime validation (never `assert`, so `python3 -O` / `PYTHONOPTIMIZE` cannot
bypass any check):
  - frozen 20-case timed set covering SB1 (1k/10k cold/inc/cached), SB2 (1k/10k cold/inc/cached),
    XD9 (1k/10k cold/inc), SB3 (Wien ngspice/risc), and SB4 (cancel ngspice/risc),
  - exact pass coverage (`01` through `10`) with frozen per-case sample counts,
  - `planned-order.txt` matches the frozen 200-invocation 10-pass rotating schedule and
    `order.txt` matches `planned-order.txt` 1-for-1,
  - `machine.txt` and `preserved.txt` exist, are non-empty, record matching `HEAD`,
    `SIM_BENCH_BIN`, `BENCH_BIN`, `WORKER_BIN`, and `NGSPICE_LIB` SHA-256 digests, and report
    a clean `git status` on reference runs,
  - before and after condition snapshots exist and are non-empty and well-formed for every
    timed invocation (UTC ISO timestamp, process list, plus AC Mains online, `performance`
    governors, and loadavg on reference runs),
  - `SB4` JSON reports verify `orphans == 0`,
  - `--allow-dev-obs` is refused unless `DEV_MODE` is present in the archive.

Computes nearest-rank p50, p95, p99, max, and mean per pass, reports the median of run p99s
and full run-p99 range across the 10 passes, and compares against `sim-plan.md` section 3
budgets without weakening any threshold.
"""

from __future__ import annotations

import csv
from datetime import datetime
import io
import json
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
PROC_ROW_5_RE = re.compile(r"^\s*(\d+)\s+(\d+)\s+(\S.{0,30}?)\s+(\d+(?:\.\d+)?)\s+(\S.*)$")
PROC_ROW_4_RE = re.compile(r"^\s*(\d+)\s+(\d+)\s+(.+?)\s+(\d+(?:\.\d+)?)\s*$")
BAD_GOVERNORS = {"powersave", "ondemand", "conservative", "schedutil", "userspace"}

# Frozen case list: (name, budget_id, expected_samples, budget_limit_ms_or_None)
CASES: tuple[tuple[str, str, int, float | None], ...] = (
    ("sb1_erc_cold_1k", "SB1", 50, 5.0),
    ("sb1_erc_inc_1k", "SB1", 50, 5.0),
    ("sb1_erc_cached_1k", "SB1", 100, 5.0),
    ("sb1_erc_cold_10k", "SB1", 20, 40.0),
    ("sb1_erc_inc_10k", "SB1", 20, 40.0),
    ("sb1_erc_cached_10k", "SB1", 100, 40.0),
    ("sb2_lower_cold_1k", "SB2", 50, 5.0),
    ("sb2_lower_inc_1k", "SB2", 50, 5.0),
    ("sb2_lower_cached_1k", "SB2", 100, 5.0),
    ("sb2_lower_cold_10k", "SB2", 20, 40.0),
    ("sb2_lower_inc_10k", "SB2", 20, 40.0),
    ("sb2_lower_cached_10k", "SB2", 100, 40.0),
    ("xd9_bindings_cold_1k", "XD9", 100, None),
    ("xd9_bindings_inc_1k", "XD9", 100, None),
    ("xd9_bindings_cold_10k", "XD9", 100, None),
    ("xd9_bindings_inc_10k", "XD9", 100, None),
    ("sb3_wien_ngspice", "SB3", 20, 150.0),
    ("sb3_wien_risc", "SB3", 20, 50.0),
    ("sb4_cancel_ngspice", "SB4", 10, 100.0),
    ("sb4_cancel_risc", "SB4", 10, 100.0),
)

CASE_META = {name: (budget, obs, limit) for name, budget, obs, limit in CASES}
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

    for key in ("HEAD", "SIM_BENCH_BIN", "BENCH_BIN", "WORKER_BIN", "NGSPICE_LIB"):
        check(key in mkv, f"machine.txt missing {key}")
        check(key in pkv, f"preserved.txt missing {key}")
        if key == "HEAD":
            check(HEAD_RE.match(mkv[key]) is not None, f"machine.txt invalid HEAD: {mkv[key]!r}")
            check(mkv[key] == pkv[key], f"HEAD mismatch: {mkv[key]} != {pkv[key]}")
        else:
            m_sha = _extract_sha_line(mkv[key], f"machine.txt {key}")
            p_sha = _extract_sha_line(pkv[key], f"preserved.txt {key}")
            check(m_sha == p_sha, f"{key} sha256 mismatch: {m_sha} != {p_sha}")

    check("rustc " in machine_text, "machine.txt missing rustc -Vv")
    check("cargo " in machine_text, "machine.txt missing cargo -V")
    check("RUST_TOOLCHAIN" in mkv, "machine.txt missing RUST_TOOLCHAIN")
    _extract_sha_line(mkv["RUST_TOOLCHAIN"], "RUST_TOOLCHAIN")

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
            check(False, f"{label}: conflicting POWER_SUPPLY_ONLINE values: {cur}")
        cur[k] = v
    if cur is not None:
        records.append(cur)
    return records


def _is_valid_ps_header(tokens: list[str], is_dev_run: bool) -> bool:
    is_5col = (
        len(tokens) == 5
        and tokens[0] == "PID"
        and tokens[1] == "PPID"
        and tokens[2] == "COMMAND"
        and tokens[3] in ("%CPU", "CPU")
        and tokens[4] in ("ARGS", "COMMAND")
    )
    if is_dev_run:
        is_4col = (
            len(tokens) == 4
            and tokens[0] == "PID"
            and tokens[1] == "PPID"
            and tokens[2] in ("COMM", "COMMAND")
            and tokens[3] in ("%CPU", "CPU")
        )
        return is_5col or is_4col
    return is_5col


def _validate_condition_snapshot(text: str | None, label: str, is_dev_run: bool) -> None:
    check(text is not None and bool(text.strip()), f"missing or empty condition snapshot: {label}")
    lines = [ln.rstrip("\r\n") for ln in text.splitlines() if ln.strip()]
    check(len(lines) >= 3, f"truncated condition snapshot {label} ({len(lines)} lines)")
    _validate_utc_ts(lines[0].strip(), label)

    ps_idx = None
    for idx, ln in enumerate(lines):
        if _is_valid_ps_header(ln.split(), is_dev_run):
            ps_idx = idx
            break
    check(ps_idx is not None and ps_idx >= 1, f"{label}: missing ps table header")
    ps_rows = lines[ps_idx + 1 :]
    check(len(ps_rows) >= 1, f"{label}: empty ps process list")

    row_re = PROC_ROW_4_RE if (len(lines[ps_idx].split()) == 4 and is_dev_run) else PROC_ROW_5_RE
    for row in ps_rows:
        m = row_re.match(row)
        check(m is not None, f"{label}: malformed ps process row: {row!r}")

    if not is_dev_run:
        pre_ps = lines[1:ps_idx]
        supply_records = _parse_power_supply_records(pre_ps, label)
        has_ac = any(
            rec.get("POWER_SUPPLY_TYPE") == "Mains" and rec.get("POWER_SUPPLY_ONLINE") == "1"
            for rec in supply_records
        )
        check(has_ac, f"{label}: missing AC Mains online=1 record in condition snapshot")

        govs = [ln.strip() for ln in pre_ps if ln.strip() in ({"performance"} | BAD_GOVERNORS)]
        check(bool(govs), f"{label}: missing CPU scaling_governor lines")
        for gov in govs:
            check(gov == "performance", f"{label}: non-performance CPU governor recorded: {gov}")

        has_loadavg = any(LOADAVG_RE.match(ln.strip()) for ln in pre_ps)
        check(has_loadavg, f"{label}: missing /proc/loadavg line")


def _load_archive_files(path: Path) -> dict[str, bytes]:
    files: dict[str, bytes] = {}
    if path.is_dir():
        raw_dir = path / "raw" if (path / "raw").is_dir() else path
        for fp in sorted(raw_dir.iterdir()):
            if fp.is_file():
                files[fp.name] = fp.read_bytes()
        return files

    with tarfile.open(path, "r:gz") as tf:
        for m in tf.getmembers():
            if not m.isfile():
                continue
            rel = Path(m.name)
            parts = rel.parts
            if parts and parts[0] == "raw":
                rel = Path(*parts[1:])
            if len(rel.parts) == 1:
                f = tf.extractfile(m)
                if f is not None:
                    files[rel.name] = f.read()
    return files


def summarize(path: Path, allow_dev_obs: bool = False) -> str:
    files = _load_archive_files(path)
    has_dev_marker = "DEV_MODE" in files
    if has_dev_marker and not allow_dev_obs:
        raise SystemExit(
            "REFUSED: archive contains DEV_MODE (non-reference run); pass --allow-dev-obs only to inspect non-reference observations"
        )
    if not has_dev_marker and allow_dev_obs:
        raise SystemExit(
            "REFUSED: --allow-dev-obs passed for an archive without DEV_MODE"
        )

    is_dev_run = has_dev_marker
    machine_text = decode_text(files["machine.txt"]) if "machine.txt" in files else None
    preserved_text = decode_text(files["preserved.txt"]) if "preserved.txt" in files else None
    _validate_provenance(machine_text, preserved_text, is_dev_run)

    check("planned-order.txt" in files, "missing planned-order.txt in archive")
    check("order.txt" in files, "missing order.txt in archive")
    planned = [ln.strip() for ln in decode_text(files["planned-order.txt"]).splitlines() if ln.strip()]
    expected = expected_schedule()
    check(planned == expected, f"planned-order.txt mismatch ({len(planned)} entries vs {len(expected)})")

    order_lines = [ln.strip() for ln in decode_text(files["order.txt"]).splitlines() if ln.strip()]
    check(len(order_lines) == len(planned), f"order.txt count {len(order_lines)} != planned {len(planned)}")
    actual_order = []
    for ln in order_lines:
        parts = ln.split(None, 1)
        check(len(parts) == 2, f"malformed order.txt line: {ln!r}")
        _validate_utc_ts(parts[0], "order.txt")
        actual_order.append(parts[1])
    check(actual_order == planned, "order.txt tags do not match planned-order.txt 1-for-1")

    pass_p99: dict[str, dict[str, float]] = {name: {} for name in EXPECTED_CASE_NAMES}
    pass_p50: dict[str, dict[str, float]] = {name: {} for name in EXPECTED_CASE_NAMES}
    pass_p95: dict[str, dict[str, float]] = {name: {} for name in EXPECTED_CASE_NAMES}
    pass_max: dict[str, dict[str, float]] = {name: {} for name in EXPECTED_CASE_NAMES}

    for tag in planned:
        p_str, case_name = tag.split("-", 1)
        check(p_str in EXPECTED_PASSES, f"unexpected pass {p_str}")
        check(case_name in CASE_META, f"unexpected case {case_name}")
        _budget, expected_obs, _limit = CASE_META[case_name]

        before_name = f"{tag}.before.txt"
        after_name = f"{tag}.after.txt"
        csv_name = f"{tag}.csv"
        check(before_name in files, f"missing {before_name}")
        check(after_name in files, f"missing {after_name}")
        check(csv_name in files, f"missing {csv_name}")

        _validate_condition_snapshot(decode_text(files[before_name]), before_name, is_dev_run)
        _validate_condition_snapshot(decode_text(files[after_name]), after_name, is_dev_run)

        reader = csv.DictReader(io.StringIO(decode_text(files[csv_name])))
        check(reader.fieldnames is not None and "ns" in reader.fieldnames, f"{csv_name}: missing ns column")
        vals = [int(row["ns"]) for row in reader]
        check(len(vals) == expected_obs, f"{csv_name}: got {len(vals)} samples, expected {expected_obs}")
        check(all(v > 0 for v in vals), f"{csv_name}: non-positive duration")

        if case_name.startswith(("sb3_", "sb4_")):
            json_name = f"{tag}.json"
            check(json_name in files, f"missing {json_name}")
            report = json.loads(decode_text(files[json_name]))
            if case_name.startswith("sb4_"):
                check(report.get("orphans") == 0, f"{json_name}: orphans != 0 ({report.get('orphans')!r})")

        vals.sort()
        pass_p50[case_name][p_str] = nearest_rank(vals, 50) / 1e6
        pass_p95[case_name][p_str] = nearest_rank(vals, 95) / 1e6
        pass_p99[case_name][p_str] = nearest_rank(vals, 99) / 1e6
        pass_max[case_name][p_str] = vals[-1] / 1e6

    lines = []
    mode_banner = "NON-REFERENCE DEV SUMMARY (certifies NO budgets)" if is_dev_run else "S2.3 CAMPAIGN SUMMARY (requires Orion §2.1 & owner review)"
    lines.append(mode_banner.rstrip())
    lines.append(
        f"{'Case':<24} {'Budget':<6} {'Target':<10} {'Med p50':>10} {'Med p95':>10} {'Med p99':>10} {'p99 Range':<23} {'Max':>10} Check".rstrip()
    )
    lines.append("-" * 120)

    for name, budget, _obs, limit in CASES:
        p99s = [pass_p99[name][f"{p:02d}"] for p in range(1, 11)]
        p50s = [pass_p50[name][f"{p:02d}"] for p in range(1, 11)]
        p95s = [pass_p95[name][f"{p:02d}"] for p in range(1, 11)]
        maxs = [pass_max[name][f"{p:02d}"] for p in range(1, 11)]
        med_p50 = statistics.median(p50s)
        med_p95 = statistics.median(p95s)
        med_p99 = statistics.median(p99s)
        lo_p99, hi_p99 = min(p99s), max(p99s)
        worst_max = max(maxs)
        target_str = f"< {limit:.0f} ms" if limit is not None else "record"
        if limit is None:
            status = "RECORD"
        elif med_p99 < limit:
            status = "PASS"
        else:
            status = "OVER"
        rng_str = f"[{lo_p99:.3f}..{hi_p99:.3f}]"
        lines.append(
            f"{name:<24} {budget:<6} {target_str:<10} {med_p50:10.3f} {med_p95:10.3f} {med_p99:10.3f} {rng_str:<23} {worst_max:10.3f} {status}".rstrip()
        )
    return "\n".join(line.rstrip() for line in lines) + "\n"


def _make_mock_archive(root: Path, dev: bool = False) -> Path:
    raw = root / "raw"
    raw.mkdir()
    if dev:
        (raw / "DEV_MODE").write_text("NON-REFERENCE DEV RUN\n", encoding="utf-8")
    sha = "a" * 64
    head = "b" * 40
    machine = (
        f"Linux orion 6.0\nrustc 1.98.1\ncargo 1.98.1\n"
        f"RUST_TOOLCHAIN={sha}  rust-toolchain.toml\n"
        f"DEV_MODE={'1' if dev else '0'}\n"
        f"SIM_BENCH_BIN={sha}  sim\n"
        f"BENCH_BIN={sha}  omnia-bench\n"
        f"WORKER_BIN={sha}  omnia-ngspice-worker\n"
        f"NGSPICE_LIB={sha}  libngspice.so\n"
        f"HEAD={head}\n"
        f"GIT_STATUS_BEFORE<<EOF\nEOF\n"
    )
    preserved = (
        f"SIM_BENCH_BIN={sha}  sim\n"
        f"BENCH_BIN={sha}  omnia-bench\n"
        f"WORKER_BIN={sha}  omnia-ngspice-worker\n"
        f"NGSPICE_LIB={sha}  libngspice.so\n"
        f"HEAD={head}\n"
        f"GIT_STATUS_AFTER<<EOF\nEOF\n"
    )
    (raw / "machine.txt").write_text(machine, encoding="utf-8")
    (raw / "preserved.txt").write_text(preserved, encoding="utf-8")

    sched = expected_schedule()
    (raw / "planned-order.txt").write_text("\n".join(sched) + "\n", encoding="utf-8")
    (raw / "order.txt").write_text(
        "\n".join(f"2026-12-04T00:00:00Z {tag}" for tag in sched) + "\n",
        encoding="utf-8",
    )
    snap_5col = (
        "2026-12-04T00:00:00Z\n"
        "POWER_SUPPLY_NAME=AC\n"
        "POWER_SUPPLY_TYPE=Mains\n"
        "POWER_SUPPLY_ONLINE=1\n"
        "performance\n"
        "0.10 0.10 0.10 1/100 123\n"
        "  PID  PPID COMMAND         %CPU ARGS\n"
        "    1     0 systemd          0.0 /sbin/init\n"
        "  123   122 ps               100 ps -eo pid,ppid,comm,pcpu,args --sort=-pcpu\n"
    )
    snap_4col = (
        "2026-12-04T00:00:00Z\n"
        "POWER_SUPPLY_NAME=AC\n"
        "POWER_SUPPLY_TYPE=Mains\n"
        "POWER_SUPPLY_ONLINE=1\n"
        "performance\n"
        "0.10 0.10 0.10 1/100 123\n"
        "  PID  PPID COMMAND         %CPU\n"
        "    1     0 systemd          0.0\n"
        "  123   122 ps               100\n"
    )
    after_snap = snap_4col if dev else snap_5col
    for tag in sched:
        _, case_name = tag.split("-", 1)
        _, obs, _ = CASE_META[case_name]
        (raw / f"{tag}.before.txt").write_text(snap_5col, encoding="utf-8")
        (raw / f"{tag}.after.txt").write_text(after_snap, encoding="utf-8")
        rows = ["sample,ns"] + [f"{i},{100_000 + i}" for i in range(obs)]
        (raw / f"{tag}.csv").write_text("\n".join(rows) + "\n", encoding="utf-8")
        if case_name.startswith(("sb3_", "sb4_")):
            (raw / f"{tag}.json").write_text(json.dumps({"orphans": 0}), encoding="utf-8")

    tar_path = root / "raw.tar.gz"
    with tarfile.open(tar_path, "w:gz") as tf:
        tf.add(raw, arcname="raw")
    return tar_path


def self_test() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        ref_dir = Path(tmp) / "ref"
        ref_dir.mkdir()
        ref_tar = _make_mock_archive(ref_dir, dev=False)
        out = summarize(ref_tar, allow_dev_obs=False)
        check("S2.3 CAMPAIGN SUMMARY" in out, "missing reference banner")
        check("PASS" in out, "expected PASS rows in mock summary")
        check(
            all(not line.endswith((" ", "\t")) for line in out.splitlines()),
            "reference summary contains trailing whitespace",
        )

        dev_dir = Path(tmp) / "dev"
        dev_dir.mkdir()
        dev_tar = _make_mock_archive(dev_dir, dev=True)
        out_dev = summarize(dev_tar, allow_dev_obs=True)
        check("NON-REFERENCE DEV SUMMARY" in out_dev, "missing dev banner")
        check(
            all(not line.endswith((" ", "\t")) for line in out_dev.splitlines()),
            "dev summary contains trailing whitespace",
        )

        # Negative test: dev archive without --allow-dev-obs must refuse.
        refused = False
        try:
            summarize(dev_tar, allow_dev_obs=False)
        except SystemExit:
            refused = True
        check(refused, "dev archive without --allow-dev-obs must refuse")

    print("S2.3 summarize.py self-test: PASS")


def main() -> int:
    args = sys.argv[1:]
    if args == ["--self-test"]:
        self_test()
        return 0
    allow_dev = False
    if "--allow-dev-obs" in args:
        allow_dev = True
        args = [a for a in args if a != "--allow-dev-obs"]
    if len(args) != 1:
        print("Usage: summarize.py [--allow-dev-obs] <raw.tar.gz|attempt-dir> | --self-test", file=sys.stderr)
        return 2
    sys.stdout.write(summarize(Path(args[0]), allow_dev_obs=allow_dev))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
