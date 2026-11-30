#!/usr/bin/env python3
"""Reproducible `cargo deny` licence & advisory audit runner for E0.3 (Spike ES1).

Runs `cargo deny --locked --manifest-path <manifest> --config <cfg> --target <target> --format json check`
across all three standalone profiles (`spike`, `audit-wasi`, `audit-sdk`) and both supported targets
(`x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu`), testing both the unmodified root `deny.toml`
and a temporary copy adding `"Apache-2.0 WITH LLVM-exception"` (never modifying root `deny.toml`).

Records:
  - Exact RustSec advisory database git commit and timestamp
  - Exact reproduced CLI commands (using logical `<temp-deny-with-llvm-exception.toml>` placeholder)
  - Path-redacted raw NDJSON diagnostic transcripts under `<out-dir>/raw/`
  - Structured summary JSON at `<out-dir>/cargo-deny-audit.json`
"""

import argparse
import collections
import datetime
import json
import os
import pathlib
import subprocess
import sys
import tempfile


PROFILES = [
    ("spike", "docs/measurements/E0.3/spike/Cargo.toml"),
    ("audit-wasi", "docs/measurements/E0.3/audit-wasi/Cargo.toml"),
    ("audit-sdk", "docs/measurements/E0.3/audit-sdk/Cargo.toml"),
]
TARGETS = [
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
]


def detect_advisory_db_info(cargo_home: pathlib.Path) -> dict:
    db_root = cargo_home / "advisory-dbs"
    if not db_root.is_dir():
        return {"found": False, "commit": None, "commit_date": None}
    candidates = sorted(
        p for p in db_root.iterdir() if p.is_dir() and (p / ".git").exists()
    )
    if not candidates:
        return {"found": False, "commit": None, "commit_date": None}
    db_dir = candidates[0]
    rev = subprocess.run(
        ["git", "-C", str(db_dir), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    date = subprocess.run(
        ["git", "-C", str(db_dir), "log", "-1", "--format=%cI"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    return {"found": True, "commit": rev, "commit_date": date}


def redact_paths(text: str, repo_root: pathlib.Path, cargo_home: pathlib.Path, tmp_cfg: str) -> str:
    # Replace both backslash and forward-slash forms so raw diagnostics carry zero local paths.
    replacements = [
        (tmp_cfg, "<temp-deny-with-llvm-exception.toml>"),
        (tmp_cfg.replace("\\", "/"), "<temp-deny-with-llvm-exception.toml>"),
        (str(repo_root), "<REPO_ROOT>"),
        (str(repo_root).replace("\\", "/"), "<REPO_ROOT>"),
        (str(cargo_home), "<CARGO_HOME>"),
        (str(cargo_home).replace("\\", "/"), "<CARGO_HOME>"),
    ]
    out = text
    for old, new in replacements:
        if old:
            out = out.replace(old, new)
            out = out.replace(old.replace("\\", "\\\\"), new)
    return out


def parse_ndjson_summary(raw_ndjson: str) -> dict:
    errors = []
    warnings_by_code = collections.Counter()
    errors_by_code = collections.Counter()
    checks_summary = {}

    for line in raw_ndjson.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        obj = json.loads(line)
        kind = obj.get("type")
        if kind == "diagnostic":
            f = obj["fields"]
            sev = f.get("severity")
            code = f.get("code") or "unknown"
            if sev == "error":
                errors_by_code[code] += 1
                krate = f["graphs"][0]["Krate"]["name"] if f.get("graphs") else None
                ver = f["graphs"][0]["Krate"]["version"] if f.get("graphs") else None
                adv = f.get("advisory", {}).get("id") if f.get("advisory") else None
                errors.append(
                    {
                        "code": code,
                        "message": f.get("message"),
                        "advisory": adv,
                        "crate": krate,
                        "version": ver,
                    }
                )
            elif sev == "warning":
                warnings_by_code[code] += 1
        elif kind == "summary":
            checks_summary = obj.get("fields", {})

    return {
        "error_count": len(errors),
        "errors_by_code": dict(sorted(errors_by_code.items())),
        "warnings_by_code": dict(sorted(warnings_by_code.items())),
        "summary": checks_summary,
        "errors": errors,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Run reproducible E0.3 cargo-deny audit.")
    parser.add_argument(
        "--out-dir",
        default="docs/measurements/E0.3/results/audit",
        help="Destination directory for cargo-deny-audit.json and raw/ NDJSON files.",
    )
    args = parser.parse_args()

    repo_root = pathlib.Path.cwd().resolve()
    cargo_home = pathlib.Path(os.environ.get("CARGO_HOME", pathlib.Path.home() / ".cargo")).resolve()
    deny_path = repo_root / "deny.toml"
    base_deny = deny_path.read_text(encoding="utf-8")
    mod_deny = base_deny.replace(
        '"MPL-2.0",',
        '"MPL-2.0",\n    "Apache-2.0 WITH LLVM-exception",',
    )
    if mod_deny == base_deny:
        print("error: failed to construct temp deny.toml with LLVM-exception", file=sys.stderr)
        return 1

    out_dir = (repo_root / args.out_dir).resolve()
    raw_dir = out_dir / "raw"
    raw_dir.mkdir(parents=True, exist_ok=True)

    cargo_deny_ver = subprocess.run(
        ["cargo", "deny", "--version"], capture_output=True, text=True, check=True
    ).stdout.strip()
    rustc_ver = subprocess.run(
        ["rustc", "--version"], capture_output=True, text=True, check=True
    ).stdout.strip()

    report = {
        "generated_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "cargo_deny_version": cargo_deny_ver,
        "rustc_version": rustc_ver,
        "advisory_db": None,
        "profiles": {},
    }

    with tempfile.NamedTemporaryFile("w", suffix=".toml", delete=False, encoding="utf-8") as tf:
        tf.write(mod_deny)
        mod_deny_path = tf.name

    try:
        for name, manifest in PROFILES:
            pm = subprocess.run(
                ["cargo", "metadata", "--locked", "--manifest-path", manifest, "--format-version", "1"],
                capture_output=True,
                text=True,
                check=True,
            )
            meta = json.loads(pm.stdout)
            expr_map = collections.defaultdict(list)
            ext_count = 0
            for pkg in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
                if pkg["source"] is None:
                    continue
                ext_count += 1
                lic = pkg.get("license") or "<unlicensed>"
                expr_map[lic].append(f"{pkg['name']} {pkg['version']}")

            target_results = {}
            for target in TARGETS:
                def run_one(cfg_path: str, cfg_label: str, logical_cfg: str) -> dict:
                    cmd = [
                        "cargo",
                        "deny",
                        "--locked",
                        "--manifest-path",
                        manifest,
                        "--config",
                        cfg_path,
                        "--target",
                        target,
                        "--format",
                        "json",
                        "check",
                    ]
                    p = subprocess.run(cmd, capture_output=True, text=True)
                    combined = "\n".join(
                        s for s in (p.stdout.strip(), p.stderr.strip()) if s
                    )
                    redacted = redact_paths(combined, repo_root, cargo_home, mod_deny_path)
                    raw_rel = f"raw/{name}__{target}__{cfg_label}.ndjson"
                    (out_dir / raw_rel).write_text(redacted + "\n", encoding="utf-8")
                    parsed = parse_ndjson_summary(redacted)
                    logical_cmd = (
                        f"cargo deny --locked --manifest-path {manifest} "
                        f"--config {logical_cfg} --target {target} --format json check"
                    )
                    return {
                        "command": logical_cmd,
                        "exit_code": p.returncode,
                        "raw_ndjson": raw_rel,
                        **parsed,
                    }

                target_results[target] = {
                    "current_deny_toml": run_one("deny.toml", "current", "deny.toml"),
                    "with_llvm_exception": run_one(
                        mod_deny_path,
                        "with-llvm-exception",
                        "<temp-deny-with-llvm-exception.toml>",
                    ),
                }

            report["profiles"][name] = {
                "manifest": manifest,
                "external_crate_count": ext_count,
                "license_expression_counts": {k: len(v) for k, v in sorted(expr_map.items())},
                "license_expression_crates": {k: sorted(v) for k, v in sorted(expr_map.items())},
                "targets": target_results,
            }
    finally:
        pathlib.Path(mod_deny_path).unlink(missing_ok=True)

    # Read advisory DB commit after `cargo deny check` has refreshed/verified it.
    report["advisory_db"] = detect_advisory_db_info(cargo_home)
    out_json = out_dir / "cargo-deny-audit.json"
    out_json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"Audit complete -> {out_json}")
    print(f"Advisory DB: {report['advisory_db']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
