#!/usr/bin/env python3
"""Install the repository PII/secrets Git hooks (RC13).

Sets this clone's `core.hooksPath` to `.githooks`, which runs
`scripts/check-pii-secrets.py` on staged files (`pre-commit`) and on the
commit message plus author/committer identity (`commit-msg`).

Usage:
    python3 scripts/install-git-hooks.py
"""
from __future__ import annotations

import os
import stat
import subprocess
import sys
from pathlib import Path


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    hooks_dir = repo_root / ".githooks"
    if not hooks_dir.is_dir():
        sys.stderr.write("error: .githooks directory is missing\n")
        return 1
    for hook in ("pre-commit", "commit-msg"):
        path = hooks_dir / hook
        if not path.is_file():
            sys.stderr.write(f"error: missing hook {path.as_posix()}\n")
            return 1
        if os.name != "nt":
            mode = path.stat().st_mode
            path.chmod(mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    subprocess.check_call(
        ["git", "config", "core.hooksPath", ".githooks"],
        cwd=repo_root,
    )
    sys.stdout.write("Installed Git hooks: core.hooksPath=.githooks\n")
    sys.stdout.write("pre-commit scans staged files; commit-msg scans the message and identity.\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
