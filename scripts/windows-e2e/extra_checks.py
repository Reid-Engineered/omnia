#!/usr/bin/env python3
"""CLI checks that the earlier Linux E2E pass flagged, re-run against the installed Windows binaries.

1. Agent place_part then simulate: ERC009 means the placed part has no simulation model.
2. Pinned git plugin install: the Linux pass failed on git 2.43 with 'only one reference expected'.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path


RESISTOR = "Resistor-IEEE-Standard"


class Serve:
    def __init__(self, omnia: Path, root: Path) -> None:
        self.proc = subprocess.Popen(
            [str(omnia), "serve", "--root", str(root)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        self.next_id = 0

    def call(self, op: str, params: dict) -> dict:
        self.next_id += 1
        assert self.proc.stdin and self.proc.stdout
        req = {"id": self.next_id, "op": op, "params": params}
        self.proc.stdin.write(json.dumps(req) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise RuntimeError(f"omnia serve closed during {op}: {err}")
        return json.loads(line)

    def close(self) -> None:
        if self.proc.stdin:
            self.proc.stdin.close()
        self.proc.kill()
        self.proc.wait(timeout=10)


def result_of(reply: dict) -> dict:
    if reply.get("ok") is False or reply.get("error"):
        return reply
    return reply.get("result") or reply


def check_place_part(omnia: Path, work: Path, log: list[str]) -> bool:
    serve = Serve(omnia, work)
    try:
        created = serve.call("new", {})
        log.append(f"new -> {json.dumps(created)[:800]}")
        if created.get("error"):
            log.append(f"FAIL place_part: new failed: {created['error']}")
            return False
        doc_id = created.get("doc_id")
        revision = created.get("revision", 0)
        if not doc_id:
            log.append("FAIL place_part: new did not return a doc_id")
            return False
        applied = serve.call(
            "apply",
            {
                "doc_id": doc_id,
                "expected_revision": revision,
                "operations": [
                    {
                        "op": "place_part",
                        "symbol": RESISTOR,
                        "at": [0, 0],
                        "orient": "identity",
                        "designator": "R1",
                        "value": "10k",
                    }
                ],
            },
        )
        log.append(f"apply place_part -> {json.dumps(applied)[:1200]}")
        if applied.get("error"):
            log.append(f"FAIL place_part: apply failed: {applied['error']}")
            return False
        erc = serve.call("sim_erc", {"doc_id": doc_id})
        log.append(f"sim_erc -> {json.dumps(erc)[:2000]}")
        blob = json.dumps(erc)
        if "ERC009" in blob:
            log.append(
                "FAIL place_part: sim_erc reported ERC009 (placed part has no simulation model)"
            )
            return False
        if erc.get("error"):
            log.append(f"FAIL place_part: sim_erc failed: {erc['error']}")
            return False
        run = serve.call(
            "sim_run",
            {
                "doc_id": doc_id,
                "engine": "risc",
                "analysis": {"kind": "op"},
                "probes": [],
            },
        )
        log.append(f"sim_run -> {json.dumps(run)[:1200]}")
        run_blob = json.dumps(run)
        if "ERC009" in run_blob:
            log.append("FAIL place_part: sim_run reported ERC009")
            return False
        log.append("PASS place_part: no ERC009 after placing a resistor through the agent API")
        return True
    finally:
        serve.close()


def git(cwd: Path, args: list[str]) -> str:
    env = os.environ.copy()
    env["GIT_AUTHOR_NAME"] = "Omnia E2E"
    env["GIT_AUTHOR_EMAIL"] = "e2e@example.org"
    env["GIT_COMMITTER_NAME"] = "Omnia E2E"
    env["GIT_COMMITTER_EMAIL"] = "e2e@example.org"
    out = subprocess.check_output(["git", *args], cwd=cwd, env=env, text=True)
    return out


def write_plugin(root: Path) -> None:
    root.mkdir(parents=True, exist_ok=True)
    (root / "plugin.toml").write_text(
        "\n".join(
            [
                "schema = 1",
                'id = "example.omnia.git-plugin"',
                'name = "Git plugin"',
                'version = "0.1.0"',
                'api = "^0.1"',
                'level = "wasm"',
                'description = "Windows E2E pinned git plugin"',
                'license = "MIT"',
                "",
                "[permissions]",
                'capabilities = ["doc.read"]',
                "",
                "[[contributions.commands]]",
                'id = "run"',
                'title = "Run"',
                "",
            ]
        ),
        encoding="utf-8",
    )
    wasm = root / "wasm"
    wasm.mkdir(parents=True, exist_ok=True)
    (wasm / "plugin.wasm").write_bytes(b"\0asm\x01\0\0\0example.omnia.git-plugin:0.1.0")


def check_git_plugin(omnia: Path, work: Path, log: list[str]) -> bool:
    git_ver = subprocess.check_output(["git", "--version"], text=True).strip()
    log.append(git_ver)
    repo = work / "plugin-src"
    bare = work / "plugin.git"
    write_plugin(repo)
    git(repo, ["init", "-b", "main"])
    git(repo, ["add", "."])
    git(repo, ["commit", "-m", "v0.1.0"])
    git(repo, ["tag", "v0.1.0"])
    git(work, ["clone", "--bare", str(repo), str(bare)])
    file_url = bare.resolve().as_uri()
    cfg = work / "plugin-cfg"
    cache = work / "plugin-cache"
    proc = subprocess.run(
        [
            str(omnia),
            "plugin",
            "install",
            file_url,
            "--tag",
            "v0.1.0",
            "--config-dir",
            str(cfg),
            "--cache-dir",
            str(cache),
            "--json",
        ],
        text=True,
        capture_output=True,
    )
    log.append(f"plugin install exit {proc.returncode}")
    log.append(proc.stdout)
    log.append(proc.stderr)
    combined = (proc.stdout or "") + (proc.stderr or "")
    if proc.returncode != 0:
        if "only one reference expected" in combined:
            log.append(
                "FAIL git plugin install: git reported 'only one reference expected' "
                f"({git_ver})"
            )
        else:
            log.append("FAIL git plugin install: pinned --tag install exited non-zero")
        return False
    log.append("PASS git plugin install: pinned --tag install succeeded")
    return True


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--omnia", required=True)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    omnia = Path(args.omnia)
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    log: list[str] = []
    work = Path(tempfile.mkdtemp(prefix="omnia-e2e-cli-"))
    ok_place = False
    ok_git = False
    try:
        ok_place = check_place_part(omnia, work, log)
    except Exception as exc:  # noqa: BLE001 - harness must record the failure
        log.append(f"FAIL place_part: {exc}")
    try:
        ok_git = check_git_plugin(omnia, work, log)
    except Exception as exc:  # noqa: BLE001
        log.append(f"FAIL git plugin install: {exc}")
    report = {
        "place_part_ok": ok_place,
        "git_plugin_ok": ok_git,
        "log": log,
        "when": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    (out / "extra-checks.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    (out / "extra-checks.log").write_text("\n".join(log) + "\n", encoding="utf-8")
    print("\n".join(log))
    return 0 if ok_place and ok_git else 1


if __name__ == "__main__":
    sys.exit(main())
