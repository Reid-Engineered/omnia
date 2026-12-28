#!/usr/bin/env python3
"""Resolve the Windows package the E2E workflow should install.

package_source:
  build           build .msi + .zip from this checkout the same way release.yml does
                  (default until a release candidate exists)
  latest          newest GitHub release/pre-release that has a Windows .msi and .zip,
                  then the newest successful Release workflow artifact, then build
  <digits>        GitHub Actions Release workflow run id (artifact omnia-windows-x86_64)
  <tag>           GitHub release tag, for example 0.1.0-pre.5 or a future v0.1.0

Writes GITHUB_OUTPUT keys: mode, tag, run_id, msi, zip, sha256sums, notes.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path


def gh_api(path: str) -> object:
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN") or ""
    req = urllib.request.Request(
        f"https://api.github.com{path}",
        headers={
            "Accept": "application/vnd.github+json",
            "User-Agent": "omnia-windows-e2e",
            **({"Authorization": f"Bearer {token}"} if token else {}),
        },
    )
    with urllib.request.urlopen(req, timeout=60) as resp:
        return json.loads(resp.read().decode("utf-8"))


def download(url: str, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN") or ""
    req = urllib.request.Request(
        url,
        headers={
            "Accept": "application/octet-stream",
            "User-Agent": "omnia-windows-e2e",
            **({"Authorization": f"Bearer {token}"} if token else {}),
        },
    )
    with urllib.request.urlopen(req, timeout=300) as resp, dest.open("wb") as out:
        while True:
            chunk = resp.read(1024 * 1024)
            if not chunk:
                break
            out.write(chunk)


def windows_assets(assets: list[dict]) -> tuple[dict | None, dict | None, dict | None]:
    msi = zipf = sums = None
    for asset in assets:
        name = asset.get("name") or ""
        if name.endswith("-windows-x86_64.msi") or name.endswith(".msi") and "windows" in name:
            msi = asset
        elif name.endswith("-windows-x86_64.zip") or name.endswith(".zip") and "windows" in name:
            zipf = asset
        elif name == "SHA256SUMS.txt":
            sums = asset
    return msi, zipf, sums


def pick_latest_release(repo: str) -> dict | None:
    releases = gh_api(f"/repos/{repo}/releases?per_page=30")
    assert isinstance(releases, list)
    for rel in releases:
        msi, zipf, _ = windows_assets(rel.get("assets") or [])
        if msi and zipf:
            return rel
    return None


def pick_latest_release_run(repo: str) -> dict | None:
    data = gh_api(f"/repos/{repo}/actions/workflows/release.yml/runs?status=success&per_page=20")
    assert isinstance(data, dict)
    for run in data.get("workflow_runs") or []:
        return run
    return None


def download_release(rel: dict, out_dir: Path) -> dict:
    msi, zipf, sums = windows_assets(rel.get("assets") or [])
    if not msi or not zipf:
        raise SystemExit(f"release {rel.get('tag_name')} has no Windows .msi and .zip")
    msi_path = out_dir / msi["name"]
    zip_path = out_dir / zipf["name"]
    download(msi["browser_download_url"], msi_path)
    download(zipf["browser_download_url"], zip_path)
    sums_path = None
    if sums:
        sums_path = out_dir / "SHA256SUMS.txt"
        download(sums["browser_download_url"], sums_path)
    return {
        "mode": "release",
        "tag": rel.get("tag_name") or "",
        "run_id": "",
        "msi": str(msi_path),
        "zip": str(zip_path),
        "sha256sums": str(sums_path) if sums_path else "",
        "notes": f"downloaded GitHub release {rel.get('tag_name')} ({'prerelease' if rel.get('prerelease') else 'release'})",
    }


def download_run_artifact(repo: str, run_id: str, out_dir: Path) -> dict:
    out_dir.mkdir(parents=True, exist_ok=True)
    cmd = [
        "gh",
        "run",
        "download",
        str(run_id),
        "--repo",
        repo,
        "--name",
        "omnia-windows-x86_64",
        "--dir",
        str(out_dir),
    ]
    subprocess.check_call(cmd)
    msi = next(out_dir.glob("omnia-*-windows-*.msi"), None)
    zipf = next(out_dir.glob("omnia-*-windows-*.zip"), None)
    if not msi or not zipf:
        raise SystemExit(f"run {run_id} artifact omnia-windows-x86_64 is missing .msi or .zip")
    sums = out_dir / "SHA256SUMS.txt"
    return {
        "mode": "artifact",
        "tag": "",
        "run_id": str(run_id),
        "msi": str(msi),
        "zip": str(zipf),
        "sha256sums": str(sums) if sums.exists() else "",
        "notes": f"downloaded Release workflow artifact from run {run_id}",
    }


def write_outputs(values: dict) -> None:
    out = os.environ.get("GITHUB_OUTPUT")
    lines = [f"{k}={v}" for k, v in values.items()]
    text = "\n".join(lines) + "\n"
    if out:
        with open(out, "a", encoding="utf-8") as fh:
            fh.write(text)
    print(text)


def main() -> int:
    repo = os.environ.get("GITHUB_REPOSITORY", "Reid-Engineered/omnia")
    source = (os.environ.get("PACKAGE_SOURCE") or "build").strip()
    out_dir = Path(os.environ.get("PACKAGE_DIR") or "e2e-package")
    out_dir.mkdir(parents=True, exist_ok=True)

    if source == "build":
        write_outputs(
            {
                "mode": "build",
                "tag": "",
                "run_id": "",
                "msi": "",
                "zip": "",
                "sha256sums": "",
                "notes": "build Windows packages from this checkout",
            }
        )
        return 0

    if source.isdigit():
        write_outputs(download_run_artifact(repo, source, out_dir))
        return 0

    if source != "latest":
        rel = gh_api(f"/repos/{repo}/releases/tags/{source}")
        assert isinstance(rel, dict)
        write_outputs(download_release(rel, out_dir))
        return 0

    rel = pick_latest_release(repo)
    if rel:
        write_outputs(download_release(rel, out_dir))
        return 0

    run = pick_latest_release_run(repo)
    if run:
        try:
            write_outputs(download_run_artifact(repo, str(run["id"]), out_dir))
            return 0
        except (subprocess.CalledProcessError, urllib.error.HTTPError, SystemExit) as exc:
            print(f"latest Release artifact was not usable: {exc}", file=sys.stderr)

    write_outputs(
        {
            "mode": "build",
            "tag": "",
            "run_id": "",
            "msi": "",
            "zip": "",
            "sha256sums": "",
            "notes": "no usable Windows release or artifact; falling back to build",
        }
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
