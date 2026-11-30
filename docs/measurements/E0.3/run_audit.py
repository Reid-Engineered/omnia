#!/usr/bin/env python3
"""Reproducible `cargo deny` licence & advisory audit runner for E0.3 (Spike ES1).

Workflow:
  1. Performs one upfront `cargo deny fetch ... db` (unless `--skip-fetch` is passed).
  2. Pins the single RustSec advisory database git repository under `$CARGO_HOME/advisory-dbs/`
     and records its `HEAD` commit SHA and timestamp before any check runs.
  3. Runs all 12 invocations (`3 profiles x 2 targets x 2 deny configs`) with `--frozen`
     (`--locked --offline`) and `--show-stats` so the advisory DB cannot change mid-audit, using
     a temporary copy of `deny.toml` for the `"Apache-2.0 WITH LLVM-exception"` test (root
     `deny.toml` is never modified).
  4. Verifies the pinned advisory DB `HEAD` commit is unchanged after all 12 runs and validates
     that every invocation emitted a complete `summary` covering all four checks (`advisories`,
     `bans`, `licenses`, `sources`) with expected exit codes; exits non-zero on any anomaly.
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
    ("spike", "docs/measurements/E0.3/spike/Cargo.toml", True),
    ("audit-wasi", "docs/measurements/E0.3/audit-wasi/Cargo.toml", True),
    ("audit-sdk", "docs/measurements/E0.3/audit-sdk/Cargo.toml", False),
]
TARGETS = [
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
]
REQUIRED_CHECKS = ("advisories", "bans", "licenses", "sources")


def pin_advisory_db(cargo_home: pathlib.Path) -> tuple[pathlib.Path, dict]:
    db_root = cargo_home / "advisory-dbs"
    if not db_root.is_dir():
        raise RuntimeError(f"advisory-dbs directory missing under CARGO_HOME: {db_root}")
    candidates = sorted(
        p for p in db_root.iterdir() if p.is_dir() and (p / ".git").exists()
    )
    if len(candidates) != 1:
        raise RuntimeError(
            f"expected exactly 1 advisory DB git repo under {db_root}, found {len(candidates)}: "
            + ", ".join(p.name for p in candidates)
        )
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
    return db_dir, {"repo_dir_name": db_dir.name, "commit": rev, "commit_date": date}


def redact_paths(
    text: str, repo_root: pathlib.Path, cargo_home: pathlib.Path, tmp_cfg: str
) -> str:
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


def parse_and_validate_ndjson(
    raw_ndjson: str, exit_code: int, expect_license_only_rejection: bool, label: str
) -> dict:
    errors = []
    warnings_by_code = collections.Counter()
    errors_by_code = collections.Counter()
    checks_summary = None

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

    if not isinstance(checks_summary, dict):
        raise RuntimeError(f"{label}: missing cargo-deny JSON summary record (exit={exit_code})")
    missing = [c for c in REQUIRED_CHECKS if c not in checks_summary]
    if missing:
        raise RuntimeError(f"{label}: incomplete cargo-deny summary; missing checks {missing}")

    adv_errs = checks_summary["advisories"]["errors"]
    ban_errs = checks_summary["bans"]["errors"]
    lic_errs = checks_summary["licenses"]["errors"]
    src_errs = checks_summary["sources"]["errors"]
    if adv_errs != 0 or ban_errs != 0 or src_errs != 0:
        raise RuntimeError(
            f"{label}: unexpected non-licence errors "
            f"(advisories={adv_errs}, bans={ban_errs}, sources={src_errs}, exit={exit_code})"
        )

    if expect_license_only_rejection:
        # cargo-deny bitmask exit code 4 == licenses check failed only.
        if exit_code != 4 or lic_errs == 0 or lic_errs != len(errors):
            raise RuntimeError(
                f"{label}: expected licenses-only failure (exit=4, lic_errs>0), "
                f"got exit={exit_code}, lic_errs={lic_errs}, parsed_errors={len(errors)}"
            )
    else:
        if exit_code != 0 or lic_errs != 0 or len(errors) != 0:
            raise RuntimeError(
                f"{label}: expected clean pass (exit=0, 0 errors), "
                f"got exit={exit_code}, lic_errs={lic_errs}, parsed_errors={len(errors)}"
            )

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
    parser.add_argument(
        "--skip-fetch",
        action="store_true",
        help="Skip upfront `cargo deny fetch db` and use the already-present local DB.",
    )
    args = parser.parse_args()

    repo_root = pathlib.Path.cwd().resolve()
    cargo_home = pathlib.Path(
        os.environ.get("CARGO_HOME", pathlib.Path.home() / ".cargo")
    ).resolve()
    deny_path = repo_root / "deny.toml"
    base_deny = deny_path.read_text(encoding="utf-8")
    mod_deny = base_deny.replace(
        '"MPL-2.0",',
        '"MPL-2.0",\n    "Apache-2.0 WITH LLVM-exception",',
    )
    if mod_deny == base_deny:
        print("error: failed to construct temp deny.toml with LLVM-exception", file=sys.stderr)
        return 1

    if not args.skip_fetch:
        fetch_cmd = [
            "cargo",
            "deny",
            "--manifest-path",
            PROFILES[0][1],
            "--config",
            "deny.toml",
            "fetch",
            "db",
        ]
        fp = subprocess.run(fetch_cmd, capture_output=True, text=True)
        if fp.returncode != 0:
            print(f"error: advisory DB fetch failed:\n{fp.stderr}", file=sys.stderr)
            return fp.returncode

    db_dir, db_before = pin_advisory_db(cargo_home)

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
        "advisory_db": db_before,
        "advisory_db_verified_unchanged": False,
        "profiles": {},
    }

    with tempfile.NamedTemporaryFile("w", suffix=".toml", delete=False, encoding="utf-8") as tf:
        tf.write(mod_deny)
        mod_deny_path = tf.name

    try:
        for name, manifest, expect_reject_under_current in PROFILES:
            pm = subprocess.run(
                [
                    "cargo",
                    "metadata",
                    "--frozen",
                    "--manifest-path",
                    manifest,
                    "--format-version",
                    "1",
                ],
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

                def run_one(
                    cfg_path: str,
                    cfg_label: str,
                    logical_cfg: str,
                    expect_lic_reject: bool,
                ) -> dict:
                    cmd = [
                        "cargo",
                        "deny",
                        "--frozen",
                        "--manifest-path",
                        manifest,
                        "--config",
                        cfg_path,
                        "--target",
                        target,
                        "--format",
                        "json",
                        "check",
                        "--show-stats",
                    ]
                    p = subprocess.run(cmd, capture_output=True, text=True)
                    combined = "\n".join(
                        s for s in (p.stdout.strip(), p.stderr.strip()) if s
                    )
                    redacted = redact_paths(combined, repo_root, cargo_home, mod_deny_path)
                    raw_rel = f"raw/{name}__{target}__{cfg_label}.ndjson"
                    (out_dir / raw_rel).write_text(redacted + "\n", encoding="utf-8")
                    parsed = parse_and_validate_ndjson(
                        redacted,
                        p.returncode,
                        expect_lic_reject,
                        f"{name}/{target}/{cfg_label}",
                    )
                    logical_cmd = (
                        f"cargo deny --frozen --manifest-path {manifest} "
                        f"--config {logical_cfg} --target {target} --format json check --show-stats"
                    )
                    return {
                        "command": logical_cmd,
                        "exit_code": p.returncode,
                        "raw_ndjson": raw_rel,
                        **parsed,
                    }

                target_results[target] = {
                    "current_deny_toml": run_one(
                        "deny.toml", "current", "deny.toml", expect_reject_under_current
                    ),
                    "with_llvm_exception": run_one(
                        mod_deny_path,
                        "with-llvm-exception",
                        "<temp-deny-with-llvm-exception.toml>",
                        False,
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

    # Confirm the pinned advisory DB commit did not change during the 12 frozen runs.
    db_after_rev = subprocess.run(
        ["git", "-C", str(db_dir), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    if db_after_rev != db_before["commit"]:
        print(
            f"error: advisory DB commit drifted during audit "
            f"({db_before['commit']} -> {db_after_rev})",
            file=sys.stderr,
        )
        return 1

    report["advisory_db_verified_unchanged"] = True
    out_json = out_dir / "cargo-deny-audit.json"
    out_json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"Audit complete and verified (12/12 complete summaries) -> {out_json}")
    print(f"Pinned advisory DB: {db_before}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
