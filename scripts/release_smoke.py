#!/usr/bin/env python3
"""Release smoke test for the curated example circuits (docs/release-plan.md, ROADMAP.md stage 5).

Drives the packaged `omnia` command-line binary over its JSON-lines transport (`omnia serve`,
mcp-plan.md section 14) and, for every example circuit shipped in the archive:

  1. opens it (the loader refuses broken part-definition or symbol references), inspects it, and
     runs `sim_erc` (zero ERC diagnostics, SD8);
  2. runs its documented analysis on each requested engine (`risc`, `ngspice`) and checks the
     result against the closed-form or reference value in EXAMPLES below;
  3. when both engines ran, checks RIS-C / ngspice parity on the same measure.

The tolerances are the ones the repository's own tests already use for these circuits
(STC-lin-01 via crates/omnia-app/src/sim/selftest.rs, the S4.1 RC filter checks in
crates/omnia-cli/tests/sim_mcp.rs, STC-wien-01 in tests/sim/tests/wien.rs); this script does not
introduce looser ones. crates/omnia-cli/tests/release_examples.rs runs the same checks on every
pull request; keep the two EXAMPLES tables in step.

Usage:
  python3 -I scripts/release_smoke.py --omnia <path to omnia[.exe]> --examples <dir>
                                      [--engines risc,ngspice]

Standard library only, so it runs on a clean machine with Python 3.8 or newer. Exits 0 when every
check passes and 1 otherwise, printing one line per check.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import queue
import subprocess
import sys
import tempfile
import threading
import time
from typing import Any, Dict, List, Optional

# Longest wait for any single reply from `omnia serve`; a stalled process fails the check
# instead of hanging the smoke test.
REPLY_TIMEOUT_S = 120.0
TERMINAL_STATES = ("succeeded", "failed", "cancelled_by_client", "cancelled_by_system")
JOB_TIMEOUT_S = 300.0

# Wien bridge (STC-wien-01): R = 10k, C = 22n; the loaded target accounts for the op-amp input
# network, exactly as tests/sim/tests/wien.rs computes it.
WIEN_LOADED_FREQ_HZ = 1.0 / (2.0 * math.pi * 10_049.87562112089 * 22e-9)
# RC low-pass (examples/circuits/rc-lowpass.omnia, the S4.1 RC filter): R1 = 1k, C1 = 159.15494309n.
RC_BANDWIDTH_HZ = 1.0 / (2.0 * math.pi * 1000.0 * 159.15494309e-9)
# Resistor bridge (STC-lin-01): 10 V across 1k over 2k, so vdiv = 10 * 2/3.
BRIDGE_VDIV_V = 10.0 * 2.0 / 3.0

EXAMPLES: Dict[str, Dict[str, Any]] = {
    "resistor-bridge.omnia": {
        "analysis": {"kind": "op"},
        "probes": [{"kind": "net_voltage", "name": "vdiv", "net": "vdiv"}],
        "check": "op",
        "signal": "vdiv",
        "expected": BRIDGE_VDIV_V,
        # Checked within SK4, as the STC-lin-01 first-boot self-test checks it.
    },
    "rc-lowpass.omnia": {
        "analysis": {
            "kind": "ac",
            "sweep": "dec",
            "points": 40,
            "f_start_hz": 10.0,
            "f_stop_hz": 100000.0,
        },
        "probes": [{"kind": "net_voltage", "name": "vout", "net": "OUT"}],
        "check": "measure",
        "signal": "vout",
        "measure": "bandwidth_3db",
        "measure_args": {},
        "expected": RC_BANDWIDTH_HZ,
        "rel_tol": 0.005,
        "parity_rel_tol": 0.005,
    },
    "wien-bridge-oscillator.omnia": {
        "analysis": {
            "kind": "tran",
            "step_s": 20e-6,
            "stop_s": 40e-3,
            "start_s": 0.0,
            "max_step_s": 20e-6,
            "uic": True,
        },
        "probes": [{"kind": "net_voltage", "name": "out", "net": "OUT"}],
        "check": "measure",
        "signal": "out",
        "measure": "freq",
        "measure_args": {"t_start": 20e-3},
        "expected": WIEN_LOADED_FREQ_HZ,
        "rel_tol": 0.005,
        "parity_rel_tol": 0.005,
    },
}


class Failure(Exception):
    pass


def sk4_within_tolerance(actual: float, expected: float) -> bool:
    """SK4 linear tolerance (sim-plan.md): |a - b| <= 1e-7 * max(|a|, |b|) + 1e-12.

    Non-finite values never pass, as in the first-boot self-test.
    """
    if not (math.isfinite(actual) and math.isfinite(expected)):
        return False
    return abs(actual - expected) <= 1e-7 * max(abs(actual), abs(expected)) + 1e-12


class Session:
    """One `omnia serve --root <examples>` process; one JSON request per line.

    Standard error goes to a temporary file (read back at the end), and a reader thread feeds
    standard output into a queue, so every reply wait is bounded by REPLY_TIMEOUT_S.
    """

    def __init__(self, omnia: str, root: str) -> None:
        self.stderr_file = tempfile.TemporaryFile(mode="w+", encoding="utf-8")
        self.proc = subprocess.Popen(
            [omnia, "serve", "--root", root],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.stderr_file,
            text=True,
            encoding="utf-8",
        )
        self.lines: "queue.Queue[str]" = queue.Queue()
        self.reader = threading.Thread(target=self._read_stdout, daemon=True)
        self.reader.start()
        self.next_id = 0

    def _read_stdout(self) -> None:
        assert self.proc.stdout is not None
        for line in self.proc.stdout:
            self.lines.put(line)
        self.lines.put("")  # end of output

    def call(self, op: str, params: Dict[str, Any]) -> Dict[str, Any]:
        self.next_id += 1
        line = json.dumps({"id": self.next_id, "op": op, "params": params}, allow_nan=False)
        assert self.proc.stdin is not None
        try:
            self.proc.stdin.write(line + "\n")
            self.proc.stdin.flush()
        except OSError as exc:
            raise Failure(f"`omnia serve` stopped accepting requests during `{op}`: {exc}") from exc
        try:
            reply = self.lines.get(timeout=REPLY_TIMEOUT_S)
        except queue.Empty:
            self.proc.kill()
            raise Failure(f"`omnia serve` gave no reply to `{op}` within {REPLY_TIMEOUT_S:.0f} s")
        if not reply:
            raise Failure(f"`omnia serve` closed its output during `{op}`")
        response = json.loads(reply)
        if response.get("id") != self.next_id:
            raise Failure(f"`{op}`: response id {response.get('id')} != {self.next_id}")
        return response

    def result(self, op: str, params: Dict[str, Any]) -> Dict[str, Any]:
        response = self.call(op, params)
        if "error" in response:
            raise Failure(f"`{op}` failed: {json.dumps(response['error'])}")
        return response

    def wait_job(self, job_id: str) -> Dict[str, Any]:
        deadline = time.monotonic() + JOB_TIMEOUT_S
        while True:
            state = self.result("job_status", {"job_id": job_id})["result"]
            if state.get("state") in TERMINAL_STATES:
                return state
            if time.monotonic() > deadline:
                raise Failure(f"job {job_id} did not finish within {JOB_TIMEOUT_S:.0f} s")
            time.sleep(0.05)

    def close(self) -> str:
        """Ends the session and returns what the process wrote to standard error."""
        assert self.proc.stdin is not None
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
        self.stderr_file.seek(0)
        stderr = self.stderr_file.read()
        self.stderr_file.close()
        return stderr


def check_document(session: Session, name: str) -> str:
    # `open` loads through `Doc::load`, which refuses a file whose parts reference a missing
    # part definition or symbol; `inspect` then confirms the circuit is not empty.
    doc_id = session.result("open", {"path": name})["doc_id"]
    summary = session.result("inspect", {"doc_id": doc_id, "include": ["summary"]})["result"]
    parts = summary.get("summary", {}).get("parts", 0)
    if parts < 1:
        raise Failure(f"{name}: inspect reported no parts: {json.dumps(summary)}")
    erc = session.result("sim_erc", {"doc_id": doc_id})["result"]
    if erc.get("diagnostics") or erc.get("blocks_run"):
        raise Failure(f"{name}: ERC reported {json.dumps(erc)}")
    print(f"PASS  {name}: opened ({parts} parts), 0 ERC diagnostics")
    return doc_id


def run_engine(session: Session, name: str, doc_id: str, engine: str) -> float:
    spec = EXAMPLES[name]
    start = session.result(
        "sim_run",
        {
            "doc_id": doc_id,
            "engine": engine,
            "analysis": spec["analysis"],
            "probes": spec["probes"],
        },
    )["result"]
    job_id = start["job_id"]
    done = session.wait_job(job_id)
    if done.get("state") != "succeeded":
        raise Failure(f"{name} [{engine}]: run ended {json.dumps(done)}")

    if spec["check"] == "op":
        table = session.result("sim_results", {"doc_id": doc_id, "sim_run_id": job_id})["result"]
        rows = [r for r in table.get("operating_point", []) if r.get("signal") == spec["signal"]]
        if len(rows) != 1:
            raise Failure(f"{name} [{engine}]: no operating-point row for {spec['signal']}")
        value = float(rows[0]["value"])
        if not sk4_within_tolerance(value, spec["expected"]):
            raise Failure(
                f"{name} [{engine}]: {spec['signal']} = {value!r} V, expected "
                f"{spec['expected']!r} V within SK4"
            )
    else:
        params = {
            "doc_id": doc_id,
            "sim_run_id": job_id,
            "signal": spec["signal"],
            "measures": [spec["measure"]],
        }
        params.update(spec["measure_args"])
        measured = session.result("sim_measure", params)["result"]
        found: Optional[float] = None
        for m in measured.get("measures", []):
            value_raw = m.get("value")
            if (
                m.get("name") == spec["measure"]
                and isinstance(value_raw, (int, float))
                and math.isfinite(value_raw)
            ):
                found = float(m["value"])
        if found is None:
            raise Failure(f"{name} [{engine}]: no {spec['measure']} in {json.dumps(measured)}")
        value = found
        err = abs(value - spec["expected"]) / spec["expected"]
        if err > spec["rel_tol"]:
            raise Failure(
                f"{name} [{engine}]: {spec['measure']} = {value:.6g}, expected "
                f"{spec['expected']:.6g} within {spec['rel_tol'] * 100:g}% (got {err * 100:.3f}%)"
            )
    print(f"PASS  {name} [{engine}]: {value:.6g} (expected {spec['expected']:.6g})")
    return value


def main(argv: List[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--omnia", required=True, help="path to the packaged omnia binary")
    parser.add_argument("--examples", required=True, help="directory holding the .omnia examples")
    parser.add_argument("--engines", default="risc,ngspice", help="comma-separated engines")
    args = parser.parse_args(argv)

    engines = [e for e in args.engines.split(",") if e]
    for engine in engines:
        if engine not in ("risc", "ngspice"):
            parser.error(f"unknown engine {engine!r}")
    root = os.path.abspath(args.examples)
    shipped = sorted(f for f in os.listdir(root) if f.endswith(".omnia"))
    if shipped != sorted(EXAMPLES):
        print(
            f"FAIL  example set {shipped} does not match the validated set {sorted(EXAMPLES)}; "
            "every shipped example needs a check in scripts/release_smoke.py"
        )
        return 1

    session = Session(args.omnia, root)
    failures = 0
    try:
        for name in sorted(EXAMPLES):
            try:
                doc_id = check_document(session, name)
            except Failure as exc:
                print(f"FAIL  {exc}")
                failures += 1
                continue
            values: Dict[str, float] = {}
            for engine in engines:
                try:
                    values[engine] = run_engine(session, name, doc_id, engine)
                except Failure as exc:
                    print(f"FAIL  {exc}")
                    failures += 1
            tol = EXAMPLES[name].get("parity_rel_tol")
            if tol is not None and len(values) == 2:
                a, b = values["risc"], values["ngspice"]
                diff = abs(a - b) / abs(b)
                if diff > tol:
                    print(f"FAIL  {name}: RIS-C/ngspice parity {diff * 100:.3f}% > {tol * 100:g}%")
                    failures += 1
                else:
                    print(f"PASS  {name}: RIS-C/ngspice parity {diff * 100:.3f}%")
    finally:
        stderr = session.close()
        if stderr.strip():
            print("omnia serve stderr:\n" + stderr)

    if failures:
        print(f"release smoke: {failures} check(s) failed")
        return 1
    print("release smoke: all example checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
