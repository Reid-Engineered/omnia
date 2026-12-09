#!/usr/bin/env python3
"""Generate and verify THIRD_PARTY-RUST.txt for Omnia's shipped Rust binaries.

Covers every non-workspace crate reachable as a normal dependency of `omnia-app`,
`omnia-cli`, and `omnia-ngspice-worker` across all four release targets:
  - x86_64-pc-windows-msvc
  - x86_64-unknown-linux-gnu
  - aarch64-apple-darwin
  - x86_64-apple-darwin

Zero external Python dependencies (standard library only). Reads crate metadata
from `cargo metadata --format-version 1 --locked --filter-platform <target>`,
collects verbatim LICENSE/COPYING/NOTICE/THIRD_PARTY texts from the fetched
Cargo crate sources, applies reviewed upstream MIT notice files from
`scripts/rust-notice-overrides/` for MIT crates whose archive omitted a
licence file, and fails closed if any MIT crate lacks an upstream notice or
any crate cannot be linked to a full licence text.

Usage:
  python3 scripts/generate-rust-notices.py --out dist/THIRD_PARTY-RUST.txt
  python3 scripts/generate-rust-notices.py --check dist/THIRD_PARTY-RUST.txt
  python3 scripts/generate-rust-notices.py --verify
"""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
from pathlib import Path

RELEASE_ROOT_PACKAGES = ("omnia-app", "omnia-cli", "omnia-ngspice-worker")
RELEASE_TARGETS = (
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
)

NOTICE_PREFIXES = (
    "LICENSE",
    "LICENCE",
    "COPYING",
    "NOTICE",
    "COPYRIGHT",
    "THIRD_PARTY",
    "UNLICENSE",
)
IGNORED_SUFFIXES = (".RS", ".TOML", ".JSON", ".C", ".H", ".SH", ".PY", ".YML", ".YAML")
EXCLUDED_COPYLEFT_MARKERS = ("GPL", "AGPL", "LGPL", "CC0", "BSL")
LICENSE_TEXT_MARKERS = (
    "PERMISSION IS HEREBY GRANTED",
    "APACHE LICENSE",
    "REDISTRIBUTION AND USE",
    "THIS SOFTWARE IS PROVIDED",
    "PUBLIC DOMAIN",
    "CREATIVE COMMONS",
    "ISC LICENSE",
    "BOOST SOFTWARE LICENSE",
    "UNICODE",
    "COPYRIGHT",
)


def die(msg: str) -> None:
    print(f"ERROR: {msg}", file=sys.stderr)
    sys.exit(1)


def normalize_text(raw: str) -> str:
    text = raw.replace("\r\n", "\n").replace("\r", "\n")
    lines = [line.rstrip() for line in text.split("\n")]
    return "\n".join(lines).strip()


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def run_cargo_metadata(repo_root: Path, target: str) -> dict:
    cmd = [
        "cargo",
        "metadata",
        "--format-version",
        "1",
        "--locked",
        "--filter-platform",
        target,
    ]
    proc = subprocess.run(
        cmd,
        cwd=repo_root,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if proc.returncode != 0:
        die(f"`{' '.join(cmd)}` failed:\n{proc.stderr}")
    return json.loads(proc.stdout)


def collect_release_crates(repo_root: Path) -> list[dict]:
    union_pkgs: dict[str, dict] = {}
    pkg_targets: dict[str, set[str]] = {}

    for target in RELEASE_TARGETS:
        meta = run_cargo_metadata(repo_root, target)
        pkgs = {p["id"]: p for p in meta["packages"]}
        nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
        workspace_members = set(meta["workspace_members"])

        roots = [
            p["id"]
            for p in meta["packages"]
            if p["name"] in RELEASE_ROOT_PACKAGES and p["id"] in workspace_members
        ]
        if len(roots) != len(RELEASE_ROOT_PACKAGES):
            found = sorted(pkgs[r]["name"] for r in roots)
            die(
                f"expected roots {list(RELEASE_ROOT_PACKAGES)} for {target}, found {found}"
            )

        visited: set[str] = set()
        stack = list(roots)
        while stack:
            pid = stack.pop()
            if pid in visited:
                continue
            visited.add(pid)
            for dep in nodes[pid]["deps"]:
                kinds = [dk.get("kind") for dk in dep.get("dep_kinds", [])]
                if None in kinds:
                    stack.append(dep["pkg"])

        for pid in visited:
            if pid in workspace_members:
                continue
            union_pkgs[pid] = pkgs[pid]
            pkg_targets.setdefault(pid, set()).add(target)

    crates = sorted(
        union_pkgs.values(),
        key=lambda p: (p["name"].lower(), p["version"], p["id"]),
    )
    for crate in crates:
        crate["_targets"] = sorted(pkg_targets[crate["id"]])
    return crates


def is_notice_file(path: Path) -> bool:
    if not path.is_file():
        return False
    up = path.name.upper()
    if any(up.endswith(ext) for ext in IGNORED_SUFFIXES):
        return False
    return any(up.startswith(prefix) for prefix in NOTICE_PREFIXES)


def is_excluded_copyleft_file(path: Path, license_expr: str) -> bool:
    up = path.name.upper()
    if up.startswith("NOTICE") or up.startswith("THIRD_PARTY"):
        return False
    # Never pull an unselected GPL/AGPL/LGPL file from an OR dual-licensed crate
    # or an ancestor git repository.
    for marker in ("AGPL", "LGPL", "GPL"):
        if marker in up:
            return True
    # Also skip BSL/CC0/UNLICENSE if the crate is dual-licensed with Apache-2.0 or MIT.
    if "APACHE-2.0" in license_expr.upper() or "MIT" in license_expr.upper():
        for marker in ("BSL", "CC0"):
            if marker in up:
                return True
    return False


def looks_like_notice_text(path: Path, txt: str) -> bool:
    """Reject empty files and one-line stubs (e.g. `../LICENSE` or SPDX expressions)."""
    if not txt:
        return False
    if path.name.upper().startswith(("NOTICE", "COPYRIGHT", "AUTHORS")):
        return True
    upper = txt.upper()
    return len(txt) >= 200 and any(marker in upper for marker in LICENSE_TEXT_MARKERS)


def find_crate_notice_files(pkg: dict) -> list[Path]:
    manifest_dir = Path(pkg["manifest_path"]).parent
    if not manifest_dir.is_dir():
        die(
            f"crate source directory missing for {pkg['name']} {pkg['version']}: "
            f"{manifest_dir} (run `cargo fetch --locked` first)"
        )

    license_expr = pkg.get("license") or ""
    candidates: list[Path] = []

    def maybe_add(path: Path) -> None:
        resolved = path.resolve()
        raw = resolved.read_text(encoding="utf-8", errors="replace")
        if looks_like_notice_text(resolved, normalize_text(raw)):
            candidates.append(resolved)

    if pkg.get("license_file"):
        lf = manifest_dir / pkg["license_file"]
        if lf.is_file():
            maybe_add(lf)

    for entry in sorted(manifest_dir.iterdir(), key=lambda p: p.name):
        if is_notice_file(entry) and not is_excluded_copyleft_file(entry, license_expr):
            maybe_add(entry)

    # For git workspace members that store their LICENSE/THIRD_PARTY_NOTICES at the
    # repository root (e.g., RIS-C), fall back to the git root only when the crate
    # directory itself has no valid notice files.
    source = pkg.get("source") or ""
    if not candidates and source.startswith("git+"):
        for ancestor in list(manifest_dir.parents)[:4]:
            if (ancestor / ".git").exists():
                for entry in sorted(ancestor.iterdir(), key=lambda p: p.name):
                    if is_notice_file(entry) and not is_excluded_copyleft_file(
                        entry, license_expr
                    ):
                        maybe_add(entry)
                break

    seen: set[Path] = set()
    unique: list[Path] = []
    for path in candidates:
        if path not in seen:
            seen.add(path)
            unique.append(path)
    return unique


def find_canonical_spdx_texts(repo_root: Path, crates: list[dict]) -> dict[str, tuple[str, str]]:
    """Build canonical fallback texts for non-MIT crates whose .crate archive omitted LICENSE*.

    Reads Apache-2.0 from the repository's own LICENSE file and Zlib text from fetched crates in
    the resolved graph. MIT crates without a crate-local licence file never use a
    copyright-stripped fallback; they must resolve through reviewed upstream notices in
    `scripts/rust-notice-overrides/` or fail closed.
    """
    canonical: dict[str, tuple[str, str]] = {}

    repo_apache = repo_root / "LICENSE"
    if not repo_apache.is_file():
        die(f"repository Apache-2.0 LICENSE file missing: {repo_apache}")
    apache_text = normalize_text(repo_apache.read_text(encoding="utf-8"))
    if "Apache License" not in apache_text or "Version 2.0" not in apache_text:
        die(f"{repo_apache} does not appear to be the Apache-2.0 text")
    canonical["Apache-2.0"] = ("Apache-2.0 (canonical text)", apache_text)

    for pkg in crates:
        lic = (pkg.get("license") or "").strip()
        mdir = Path(pkg["manifest_path"]).parent
        if "Zlib" not in canonical and "Zlib" in lic:
            for name in ("LICENSE-ZLIB", "LICENSE-ZLIB.md", "LICENSE-ZLIB.txt", "LICENSE"):
                p = mdir / name
                if p.is_file():
                    txt = normalize_text(p.read_text(encoding="utf-8", errors="replace"))
                    if "This software is provided 'as-is'" in txt:
                        idx = txt.find("This software is provided 'as-is'")
                        canonical["Zlib"] = (
                            "zlib License (standard terms; see crate summary for authors)",
                            txt[idx:].strip(),
                        )
                        break

    return canonical


def load_mit_overrides(repo_root: Path) -> dict[str, dict]:
    """Load reviewed upstream MIT notice mappings from `scripts/rust-notice-overrides/`."""
    overrides_dir = repo_root / "scripts" / "rust-notice-overrides"
    manifest_path = overrides_dir / "manifest.json"
    if not manifest_path.is_file():
        return {}
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        die(f"invalid JSON in {manifest_path}: {exc}")
    if not isinstance(data, dict):
        die(f"{manifest_path} must map '<crate> <version>' to override objects")
    for crate_key, entry in data.items():
        if not isinstance(entry, dict) or not isinstance(entry.get("file"), str):
            die(f"invalid override entry for {crate_key!r} in {manifest_path}")
        target = (overrides_dir / entry["file"]).resolve()
        if overrides_dir.resolve() not in target.parents or not target.is_file():
            die(f"missing override file {entry['file']!r} for {crate_key} in {overrides_dir}")
    return data


def resolve_mit_override(
    repo_root: Path, pkg: dict, overrides: dict[str, dict]
) -> tuple[Path, str]:
    """Fail-closed lookup of a reviewed upstream MIT licence (including copyright line)."""
    overrides_dir = repo_root / "scripts" / "rust-notice-overrides"
    name = pkg["name"]
    version = pkg["version"]
    crate_key = f"{name} {version}"
    entry = overrides.get(crate_key)

    if entry is not None:
        override_path = (overrides_dir / entry["file"]).resolve()
        expected_sha = entry.get("vcs_commit")
        if expected_sha:
            vcs_path = Path(pkg["manifest_path"]).parent / ".cargo_vcs_info.json"
            if vcs_path.is_file():
                try:
                    vcs = json.loads(vcs_path.read_text(encoding="utf-8"))
                except json.JSONDecodeError as exc:
                    die(f"invalid JSON in {vcs_path}: {exc}")
                actual_sha = (vcs.get("git") or {}).get("sha1")
                if actual_sha and actual_sha != expected_sha:
                    die(
                        f"MIT override for {crate_key} expects vcs_commit {expected_sha}, "
                        f"but crate has {actual_sha}; re-verify upstream notice in {override_path}"
                    )
    else:
        direct_path = (overrides_dir / f"{name}-{version}.txt").resolve()
        if not direct_path.is_file():
            die(
                f"{crate_key} is MIT-licensed ({pkg.get('license')!r}) and ships no qualifying "
                f"licence file; add its reviewed upstream notice (with copyright holder) under "
                f"{overrides_dir}"
            )
        override_path = direct_path

    txt = normalize_text(override_path.read_text(encoding="utf-8", errors="replace"))
    if not looks_like_notice_text(override_path, txt) or "copyright" not in txt.lower():
        die(
            f"MIT override {override_path} for {crate_key} must contain a full MIT licence "
            "including its copyright holder line"
        )
    return override_path, txt


def select_fallback_spdx(license_expr: str) -> list[str]:
    """Choose the elected allowed SPDX license(s) when a crate omits LICENSE files."""
    expr = license_expr.strip()
    if not expr:
        die("encountered crate with empty license expression")
    # Every crate in Omnia's release graph is allowed under deny.toml.
    # For OR dual licenses, prefer Apache-2.0, then MIT, then Zlib.
    upper = expr.upper()
    if " AND " not in upper:
        if "APACHE-2.0" in upper:
            return ["Apache-2.0"]
        if "MIT" in upper:
            return ["MIT"]
        if "ZLIB" in upper:
            return ["Zlib"]
    else:
        needed = []
        if "APACHE-2.0" in upper:
            needed.append("Apache-2.0")
        elif "MIT" in upper:
            needed.append("MIT")
        if "ZLIB" in upper and "ZLIB" not in needed:
            needed.append("Zlib")
        if needed:
            return needed
    die(
        f"crate omits LICENSE files and has unsupported fallback expression: {license_expr!r}"
    )


def generate_notices(repo_root: Path) -> str:
    crates = collect_release_crates(repo_root)
    canonical = find_canonical_spdx_texts(repo_root, crates)
    mit_overrides = load_mit_overrides(repo_root)

    # Map normalized text hash -> {"text": str, "labels": set[str], "crates": list[str]}
    text_buckets: dict[str, dict] = {}
    crate_records: list[dict] = []

    for pkg in crates:
        name = pkg["name"]
        version = pkg["version"]
        lic = (pkg.get("license") or "").strip()
        if not lic and not pkg.get("license_file"):
            die(f"crate {name} {version} has neither license nor license_file")
        crate_key = f"{name} {version}"
        files = find_crate_notice_files(pkg)

        hashes: list[str] = []
        used_fallback = False
        used_override = False
        if files:
            for path in files:
                raw = path.read_text(encoding="utf-8", errors="replace")
                txt = normalize_text(raw)
                if not looks_like_notice_text(path, txt):
                    continue
                h = sha256_text(txt)
                bucket = text_buckets.setdefault(
                    h, {"text": txt, "labels": set(), "crates": []}
                )
                bucket["labels"].add(path.name)
                if crate_key not in bucket["crates"]:
                    bucket["crates"].append(crate_key)
                if h not in hashes:
                    hashes.append(h)

        if not hashes:
            for spdx_id in select_fallback_spdx(lic):
                if spdx_id == "MIT":
                    override_path, txt = resolve_mit_override(repo_root, pkg, mit_overrides)
                    label = f"upstream MIT notice ({override_path.name})"
                    used_override = True
                else:
                    used_fallback = True
                    if spdx_id not in canonical:
                        die(
                            f"canonical SPDX text for {spdx_id!r} not available "
                            f"(needed by {crate_key})"
                        )
                    label, txt = canonical[spdx_id]
                h = sha256_text(txt)
                bucket = text_buckets.setdefault(
                    h, {"text": txt, "labels": set(), "crates": []}
                )
                bucket["labels"].add(label)
                if crate_key not in bucket["crates"]:
                    bucket["crates"].append(crate_key)
                if h not in hashes:
                    hashes.append(h)

        authors = [a.strip() for a in (pkg.get("authors") or []) if a.strip()]
        repo = (pkg.get("repository") or pkg.get("homepage") or "").strip()
        crate_records.append(
            {
                "name": name,
                "version": version,
                "license": lic or f"file:{pkg.get('license_file')}",
                "authors": authors,
                "repo": repo,
                "hashes": hashes,
                "fallback": used_fallback,
                "override": used_override,
            }
        )

    # Order notice sections deterministically: largest crate count first, then sorted first crate, then hash.
    ordered_hashes = sorted(
        text_buckets.keys(),
        key=lambda h: (
            -len(text_buckets[h]["crates"]),
            sorted(text_buckets[h]["crates"])[0].lower(),
            h,
        ),
    )
    section_num = {h: idx + 1 for idx, h in enumerate(ordered_hashes)}

    out: list[str] = []
    out.append("THIRD-PARTY RUST CRATE LICENCE NOTICES FOR OMNIA")
    out.append("=" * 78)
    out.append("")
    out.append(
        "This file contains the licence and copyright notices for the third-party Rust"
    )
    out.append(
        "crates compiled into Omnia's distributed binaries (`omnia-app`, `omnia`, and"
    )
    out.append(
        "`omnia-ngspice-worker`) across all supported v1 release targets:"
    )
    for t in RELEASE_TARGETS:
        out.append(f"  - {t}")
    out.append("")
    out.append(
        f"Total third-party Rust crates covered: {len(crate_records)}"
    )
    out.append(
        f"Deduplicated verbatim licence/notice texts: {len(ordered_hashes)}"
    )
    out.append(
        "Generated from Cargo.lock by: python3 scripts/generate-rust-notices.py"
    )
    out.append(
        "Non-Rust third-party components (ngspice, fonts, icons, symbols) are documented"
    )
    out.append("in THIRD_PARTY.md and ngspice/licenses/.")
    out.append("")
    out.append("1. CRATE INVENTORY")
    out.append("-" * 78)
    out.append("")

    for rec in crate_records:
        refs = ", ".join(f"[{section_num[h]}]" for h in rec["hashes"])
        notes: list[str] = []
        if rec["override"]:
            notes.append("reviewed upstream MIT notice; crate archive omitted LICENSE file")
        if rec["fallback"]:
            notes.append("SPDX fallback; crate archive omitted LICENSE file")
        note = f" ({'; '.join(notes)})" if notes else ""
        out.append(f"- {rec['name']} {rec['version']} | {rec['license']} | Notices: {refs}{note}")
        if rec["authors"]:
            out.append(f"  Authors: {', '.join(rec['authors'])}")
        if rec["repo"]:
            out.append(f"  Source:  {rec['repo']}")

    out.append("")
    out.append("2. LICENCE AND NOTICE TEXTS")
    out.append("-" * 78)
    out.append("")

    for h in ordered_hashes:
        idx = section_num[h]
        bucket = text_buckets[h]
        labels = ", ".join(sorted(bucket["labels"]))
        crates_list = sorted(bucket["crates"], key=lambda s: s.lower())
        out.append("=" * 78)
        out.append(f"[{idx}] {labels}")
        out.append(f"Used by ({len(crates_list)}): {', '.join(crates_list)}")
        out.append("=" * 78)
        out.append("")
        out.append(bucket["text"])
        out.append("")

    return "\n".join(out).rstrip() + "\n"


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Generate or verify THIRD_PARTY-RUST.txt from Cargo.lock."
    )
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument(
        "--out",
        type=Path,
        help="Write generated notices to this path (e.g. THIRD_PARTY-RUST.txt).",
    )
    group.add_argument(
        "--check",
        type=Path,
        help="Verify that this file matches the generated notices byte-for-byte.",
    )
    group.add_argument(
        "--verify",
        action="store_true",
        help="Verify Rust crate notice generation from Cargo.lock without writing a file.",
    )
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    content = generate_notices(repo_root)
    encoded = content.encode("utf-8")
    if not content.strip():
        die("generated Rust notices output was unexpectedly empty")

    if args.out is not None:
        out_path = args.out if args.out.is_absolute() else (repo_root / args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_bytes(encoded)
        print(
            f"Wrote {out_path} ({len(encoded)} bytes, "
            f"sha256={sha256_text(content)[:16]})"
        )
    elif args.verify:
        print(
            f"PASS  verified Rust crate notices from Cargo.lock "
            f"({len(encoded)} bytes, sha256={sha256_text(content)[:16]})"
        )
    else:
        check_path = args.check if args.check.is_absolute() else (repo_root / args.check)
        if not check_path.is_file():
            die(f"notices file not found: {check_path}")
        existing = check_path.read_bytes().decode("utf-8", errors="replace")
        if existing != content:
            die(
                f"{check_path} is out of date with Cargo.lock. "
                "Regenerate with: python3 scripts/generate-rust-notices.py --out THIRD_PARTY-RUST.txt"
            )
        print(
            f"PASS  {check_path} matches Cargo.lock "
            f"({len(encoded)} bytes, sha256={sha256_text(content)[:16]})"
        )


if __name__ == "__main__":
    main()
