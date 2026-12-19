#!/usr/bin/env python3
"""Zero-dependency repository PII, Tailscale, and secrets scanner (RC13).

Scans all git-tracked text files and compressed archives (.gz, .tar, .tar.gz,
.tgz, .zip), including tar member uid/gid/uname/gname metadata headers, plus
measurement scripts under docs/measurements/ (.sh and .py) for unsafe captures.

Outputs actionable `<path>[!<member>]:<line>: <category>` diagnostics without
ever printing matched secret or PII values.

Usage:
    python3 scripts/check-pii-secrets.py
"""
from __future__ import annotations

import bisect
import gzip
import io
import re
import subprocess
import sys
import tarfile
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable

SKIP_EXTENSIONS = {
    ".png", ".jpg", ".jpeg", ".gif", ".ico", ".icns", ".webp",
    ".woff", ".woff2", ".ttf", ".otf", ".pdf", ".wasm", ".bin",
    ".exe", ".dll", ".so", ".dylib", ".svg",
}

# Verified public RFC 2606 / GitHub noreply email domains.
PUBLIC_EMAIL_DOMAINS = frozenset({
    "example.com",
    "example.org",
    "example.net",
    "users.noreply.github.com",
})

# Verified public upstream OSS copyright/author boilerplate emails, scoped by path.
ALLOWED_EMAILS_BY_FILE: dict[str, frozenset[str]] = {
    "scripts/rust-notice-overrides/plotters.txt": frozenset({"haohou302@gmail.com"}),
    "vendor/asimovian/AUTHORS.txt": frozenset({"carolina@waikato.ac.nz"}),
    "vendor/asimovian/CONTRIBUTORS.txt": frozenset({
        "carolina@waikato.ac.nz",
        "tomasgf@waikato.ac.nz",
    }),
}

# Verified system/placeholder user names permitted in `ps` USER snapshot columns.
ALLOWED_PS_USERS = frozenset({
    "root", "daemon", "bin", "sys", "nobody", "dbus", "polkitd", "rtkit",
    "avahi", "colord", "sddm", "gdm", "lightdm", "systemd", "tss", "geoclue",
    "cups", "lp", "mail", "ftp", "http", "alpm", "git", "plasmalogin",
    "<user>",
})

# Files that define or test the scanner patterns themselves.
SELF_EXEMPT_FILES = frozenset({
    "scripts/check-pii-secrets.py",
    "scripts/test_check_pii_secrets.py",
})

EMAIL_RE = re.compile(
    r"(?<![A-Za-z0-9._%+\-/])"
    r"([A-Za-z0-9][A-Za-z0-9._%+\-]{0,63})"
    r"@"
    r"([A-Za-z][A-Za-z0-9\-]{0,62}(?:\.[A-Za-z0-9\-]{1,62})*\.[A-Za-z]{2,24})"
    r"(?![A-Za-z0-9_\-])"
)

# Each entry is (category, mandatory_lowercase_any_substrings, compiled_regex).
# Pre-checks are strictly necessary substrings of every possible match (zero false negatives).
TEXT_RULES: tuple[tuple[str, tuple[str, ...], re.Pattern[str]], ...] = (
    (
        "tailscale_ipv4",
        ("100.",),
        re.compile(r"(?<![0-9.])100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3}(?![0-9.])"),
    ),
    (
        "tailscale_ipv6",
        ("fd7a:115c:a1e0:",),
        re.compile(r"(?i)(?<![0-9a-f:])fd7a:115c:a1e0:[0-9a-f:]+"),
    ),
    (
        "tailnet_domain",
        (".ts.net",),
        re.compile(r"(?i)\b[A-Za-z0-9][A-Za-z0-9.\-]*\.ts\.net\b"),
    ),
    (
        "tailscale_ssh",
        ("ssh",),
        re.compile(
            r"(?i)(?:\btailscale\s+ssh\s+\S+@\S+"
            r"|\bssh\s+(?:-\S+\s+)*\S+@100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3}"
            r"|\bssh\s+[^\n]*\.ts\.net\b)"
        ),
    ),
    (
        "tailscaled_args",
        ("--state=", "--socket=", "--port="),
        re.compile(r"\btailscaled\s+--(?:state|socket|port)="),
    ),
    (
        "machine_id",
        ("machine-id", "machine_id", "machine id", "machineid"),
        re.compile(
            r"(?i)(?:--machine-id\s+[0-9a-f]{16,}"
            r"|(?<![A-Za-z0-9_])machine[-_ ]?id\s*[:=]\s*['\"]?[0-9a-f]{16,})"
        ),
    ),
    (
        "hardware_serial",
        (
            "power_supply_serial_number",
            "product_serial",
            "board_serial",
            "chassis_serial",
            "product_uuid",
            "ioplatformuuid",
            "ioplatformserialnumber",
        ),
        re.compile(
            r"(?i)(?:POWER_SUPPLY_SERIAL_NUMBER|product_serial|board_serial|chassis_serial|"
            r"product_uuid|IOPlatformUUID|IOPlatformSerialNumber)"
            r"\s*[:=]\s*(?!<redacted>(?:['\"]?(?:\s|$))|['\"]?<redacted>['\"]?|"
            r"['\"]{2}|\$\{?[A-Za-z_])[A-Za-z0-9._\-:]{4,}"
        ),
    ),
    (
        "session_secret_path",
        ("xauth", "serverauth.", "plasmalogin-auth-", "ssh_auth_sock=", "/run/user/", "/tmp/ssh-"),
        re.compile(
            r"(?:xauth_(?!<redacted>)[A-Za-z0-9]{4,}"
            r"|serverauth\.[A-Za-z0-9]+"
            r"|plasmalogin-auth-[0-9a-f\-]{16,}"
            r"|XAUTHORITY=(?!<redacted>)\S+"
            r"|SSH_AUTH_SOCK=(?!<redacted>)\S+"
            r"|local:/run/user/\d+/\S+\.socket"
            r"|/tmp/ssh-[A-Za-z0-9]+/agent\.\d+)"
        ),
    ),
    (
        "desktop_hostname",
        ("desktop-", "laptop-", "win-"),
        re.compile(r"\b(?:DESKTOP|LAPTOP|WIN)-[A-Z0-9]{5,}\b"),
    ),
    (
        "uname_hostname",
        ("linux", "darwin"),
        re.compile(
            r"(?:\bLinux\s+(?!<host>\s|localhost\s|orion-laptop\s|orion\s|kernel\s)"
            r"[A-Za-z0-9][A-Za-z0-9._\-]{1,63}\s+\d+\.\d+"
            r"|\bDarwin\s+(?!<host>\s|localhost\s)"
            r"[A-Za-z0-9][A-Za-z0-9._\-]{1,63}\s+\d+\.\d+)"
        ),
    ),
    (
        "local_hostname",
        (".local",),
        re.compile(r"(?<![A-Za-z0-9_.\-/])[A-Za-z0-9][A-Za-z0-9\-]{2,}\.local(?![A-Za-z0-9_.\-])"),
    ),
    (
        "home_path",
        ("/home/", "/users/", "users\\", "users/"),
        re.compile(
            r"(?:(?<![A-Za-z0-9_.\-/])/home/(?!<user>(?![A-Za-z0-9._\-])|user(?![A-Za-z0-9._\-])|"
            r"runner(?![A-Za-z0-9._\-])|ubuntu(?![A-Za-z0-9._\-])|tester(?![A-Za-z0-9._\-])|"
            r"alice(?![A-Za-z0-9._\-])|bob(?![A-Za-z0-9._\-])|nobody(?![A-Za-z0-9._\-])|"
            r"example(?![A-Za-z0-9._\-])|\$USER|\$\{USER\}|\*)[A-Za-z0-9._\-]+"
            r"|(?<![A-Za-z0-9_.\-/])/Users/(?!<user>(?![A-Za-z0-9._\-])|user(?![A-Za-z0-9._\-])|"
            r"runner(?![A-Za-z0-9._\-])|Shared(?![A-Za-z0-9._\-])|tester(?![A-Za-z0-9._\-])|"
            r"alice(?![A-Za-z0-9._\-])|bob(?![A-Za-z0-9._\-])|example(?![A-Za-z0-9._\-])|"
            r"\$USER|\$\{USER\}|\*)[A-Za-z0-9._\-]+"
            r"|(?i:(?<![A-Za-z0-9_])[A-Z]:(?:\\+|/)Users(?:\\+|/)(?!<user>(?![A-Za-z0-9._\-])|"
            r"user(?![A-Za-z0-9._\-])|runneradmin(?![A-Za-z0-9._\-])|Public(?![A-Za-z0-9._\-])|"
            r"Default(?![A-Za-z0-9._\-])|All Users|tester(?![A-Za-z0-9._\-])|"
            r"alice(?![A-Za-z0-9._\-])|bob(?![A-Za-z0-9._\-])|example(?![A-Za-z0-9._\-])|"
            r"\*|<)[A-Za-z0-9._\-]+))"
        ),
    ),
    (
        "oauth_url",
        ("://",),
        re.compile(
            r"(?i)https?://[^\s\"'<>]*(?:oauth2?/auth\?|/authorize\?|"
            r"access_token=|refresh_token=|id_token=|client_secret=|"
            r"code_challenge=|redirect_uri=)[^\s\"'<>]*"
        ),
    ),
    (
        "browser_cli_args",
        ("--remote-debugging-port=", "--user-data-dir=", "--enable-crash-reporter="),
        re.compile(r"--(?:remote-debugging-port|user-data-dir|enable-crash-reporter)=[^\s\"']+"),
    ),
    (
        "cloudflared_tunnel",
        ("cloudflared",),
        re.compile(r"\bcloudflared\s+tunnel\b"),
    ),
    (
        "agent_cli_args",
        ("antigravity",),
        re.compile(r"\bantigravity\s+acp\s+--"),
    ),
    (
        "private_key",
        ("private key",),
        re.compile(r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----"),
    ),
    (
        "api_token",
        ("ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "tskey-", "akia", "aiza", "xox", "sk-"),
        re.compile(
            r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}"
            r"|github_pat_[A-Za-z0-9_]{20,}"
            r"|tskey-[A-Za-z0-9\-]{16,}"
            r"|AKIA[0-9A-Z]{16}"
            r"|AIza[0-9A-Za-z\-_]{35}"
            r"|xox[baprs]-[A-Za-z0-9\-]{10,}"
            r"|sk-(?:proj-|ant-)?[A-Za-z0-9\-_]{20,})\b"
        ),
    ),
    (
        "bearer_token",
        ("bearer",),
        re.compile(r"(?i)\b(?:authorization:\s*bearer|bearer)\s+[A-Za-z0-9._\-]{20,}"),
    ),
    (
        "stat_owner_metadata",
        ("uid:", "gid:"),
        re.compile(
            r"(?:Uid:\s*\(\s*\d+/\s*(?!root\)|<user>\)|0\))[A-Za-z0-9._\-]+\)"
            r"|Gid:\s*\(\s*\d+/\s*(?!root\)|<group>\)|<user>\)|0\))[A-Za-z0-9._\-]+\))"
        ),
    ),
)

# `ps` snapshot owner-column checks (only run when "user" and "pid" are present).
PS_USER_PID_HDR_RE = re.compile(r"(?m)^[ \t]*USER[ \t]+PID\b")
PS_PID_USER_HDR_RE = re.compile(r"(?m)^[ \t]*PID[ \t]+USER\b[^\n]*")
PS_PID_USER_ROW_RE = re.compile(r"^[ \t]*\d+[ \t]+(\S+)[ \t]+")

# Prevent future measurement shell scripts from re-introducing unsafe captures.
SH_PS_ARGS_RE = re.compile(r"(?m)^[^#\n]*\bps\s+[^\n]*\bargs\b")
SH_UNAME_A_RE = re.compile(r"(?m)^[^#\n]*\buname\s+-[a-z]*[an]\b")
SH_UEVENT_RE = re.compile(r"(?m)^[^#\n]*cat\s+[\"']?\$[A-Za-z_][A-Za-z0-9_]*/uevent[\"']?")

# Prevent future measurement Python scripts from re-introducing unsafe captures.
PY_UNAME_A_RE = re.compile(
    r"(?m)^[^#\n]*(?:['\"]uname['\"]\s*,\s*['\"]-[a-z]*[an]['\"]|\buname\s+-[a-z]*[an]\b)"
)
PY_PS_ARGS_RE = re.compile(
    r"(?m)^[^#\n]*(?:['\"]ps['\"]\s*,\s*['\"]-[a-z]*e?o['\"]\s*,\s*['\"][^'\"]*\b(?:args|user)\b['\"]"
    r"|\bps\s+-eo\s+[^\n]*\b(?:args|user)\b)"
)
# Documented synthetic parser self-test fixture line in S2.3/summarize.py.
S23_SELFTEST_MARKER = '"  123   122 ps               100 ps -eo pid,ppid,comm,pcpu,args --sort=-pcpu\\n"'

NEWLINE_RE = re.compile(r"\n")


@dataclass(frozen=True)
class Finding:
    location: str
    line: int
    category: str

    def format(self) -> str:
        if self.line > 0:
            return f"{self.location}:{self.line}: {self.category}"
        return f"{self.location}: {self.category}"


class _LineIndex:
    """Lazy character-offset -> 1-based line-number index built only on first match."""

    def __init__(self, text: str) -> None:
        self._text = text
        self._newlines: list[int] | None = None

    def line_of(self, pos: int) -> int:
        if self._newlines is None:
            self._newlines = [m.start() for m in NEWLINE_RE.finditer(self._text)]
        return bisect.bisect_right(self._newlines, pos) + 1


def _is_allowed_email(base_path: str, local: str, domain: str) -> bool:
    dom = domain.lower()
    if dom in PUBLIC_EMAIL_DOMAINS:
        return True
    full = f"{local}@{domain}".lower()
    allowed = ALLOWED_EMAILS_BY_FILE.get(base_path)
    return bool(allowed and full in allowed)


def _scan_ps_user_headers(
    location: str,
    text: str,
    line_index: _LineIndex,
    seen: set[tuple[int, str]],
    findings: list[Finding],
) -> None:
    for m in PS_USER_PID_HDR_RE.finditer(text):
        lineno = line_index.line_of(m.start())
        key = (lineno, "ps_user_owner_metadata")
        if key not in seen:
            seen.add(key)
            findings.append(Finding(location, lineno, "ps_user_owner_metadata"))

    for hdr in PS_PID_USER_HDR_RE.finditer(text):
        pos = hdr.end()
        if pos < len(text) and text[pos] == "\r":
            pos += 1
        if pos < len(text) and text[pos] == "\n":
            pos += 1
        while pos < len(text):
            nl = text.find("\n", pos)
            end = len(text) if nl == -1 else nl
            row = text[pos:end].rstrip("\r")
            if not row.strip():
                break
            rm = PS_PID_USER_ROW_RE.match(row)
            if rm:
                user = rm.group(1)
                if user not in ALLOWED_PS_USERS and not user.startswith("systemd-"):
                    lineno = line_index.line_of(pos)
                    key = (lineno, "ps_user_owner_metadata")
                    if key not in seen:
                        seen.add(key)
                        findings.append(Finding(location, lineno, "ps_user_owner_metadata"))
            else:
                break
            if nl == -1:
                break
            pos = nl + 1


def _scan_emails_fast(
    location: str,
    text: str,
    base_path: str,
    line_index: _LineIndex,
    seen: set[tuple[int, str]],
    findings: list[Finding],
) -> None:
    """Windowed email scan anchored on `str.find('@')` so non-matching files stay fast."""
    at = text.find("@")
    while at != -1:
        start = max(0, at - 66)
        end = min(len(text), at + 255)
        for m in EMAIL_RE.finditer(text, start, end):
            if m.start() <= at < m.end():
                if not _is_allowed_email(base_path, m.group(1), m.group(2)):
                    lineno = line_index.line_of(m.start())
                    key = (lineno, "email")
                    if key not in seen:
                        seen.add(key)
                        findings.append(Finding(location, lineno, "email"))
                break
        at = text.find("@", at + 1)


def _scan_anchored_rule(
    location: str,
    text: str,
    anchor: str,
    rx: re.Pattern[str],
    cat: str,
    line_index: _LineIndex,
    seen: set[tuple[int, str]],
    findings: list[Finding],
) -> None:
    """Match `rx` only at `str.find(anchor)` positions without artificial endpos slicing."""
    pos = text.find(anchor)
    step = len(anchor)
    while pos != -1:
        m = rx.match(text, pos)
        if m:
            lineno = line_index.line_of(m.start())
            key = (lineno, cat)
            if key not in seen:
                seen.add(key)
                findings.append(Finding(location, lineno, cat))
        pos = text.find(anchor, pos + step)


def scan_text(location: str, text: str, base_path: str | None = None) -> list[Finding]:
    """Scan decoded text content and return masked findings (never raw values)."""
    if base_path is None:
        base_path = location.split("!", 1)[0]
    findings: list[Finding] = []
    seen: set[tuple[int, str]] = set()
    line_index = _LineIndex(text)
    text_low = text.lower()

    if "@" in text:
        _scan_emails_fast(location, text, base_path, line_index, seen, findings)

    for cat, needles, rx in TEXT_RULES:
        if cat == "tailscale_ipv4":
            pos = text.find("100.")
            while pos != -1:
                m = rx.match(text, pos)
                if m:
                    lineno = line_index.line_of(m.start())
                    key = (lineno, cat)
                    if key not in seen:
                        seen.add(key)
                        findings.append(Finding(location, lineno, cat))
                pos = text.find("100.", pos + 4)
            continue
        if cat == "tailscaled_args":
            if "tailscaled" in text and any(n in text_low for n in needles):
                _scan_anchored_rule(location, text, "tailscaled", rx, cat, line_index, seen, findings)
            continue
        if cat == "desktop_hostname":
            if "DESKTOP-" not in text and "LAPTOP-" not in text and "WIN-" not in text:
                continue
        if cat == "uname_hostname":
            if "Linux" not in text and "Darwin" not in text:
                continue
        if not any(n in text_low for n in needles):
            continue
        if cat == "hardware_serial" and "POWER_SUPPLY_SERIAL_NUMBER=" in text:
            if (
                not any(n in text_low for n in needles[1:])
                and text.count("POWER_SUPPLY_SERIAL_NUMBER")
                == text_low.count("power_supply_serial_number")
            ):
                _scan_anchored_rule(
                    location, text, "POWER_SUPPLY_SERIAL_NUMBER", rx, cat, line_index, seen, findings
                )
                continue
        if cat == "home_path":
            for anchor in ("/home/", "/Users/"):
                if anchor in text:
                    _scan_anchored_rule(location, text, anchor, rx, cat, line_index, seen, findings)
            if "\\users" in text_low or ":/users" in text_low:
                for m in rx.finditer(text):
                    lineno = line_index.line_of(m.start())
                    key = (lineno, cat)
                    if key not in seen:
                        seen.add(key)
                        findings.append(Finding(location, lineno, cat))
            continue
        for m in rx.finditer(text):
            lineno = line_index.line_of(m.start())
            key = (lineno, cat)
            if key not in seen:
                seen.add(key)
                findings.append(Finding(location, lineno, cat))

    if "USER" in text and "PID" in text:
        _scan_ps_user_headers(location, text, line_index, seen, findings)

    if base_path.startswith("docs/measurements/") and "!" not in location:
        if base_path.endswith(".sh"):
            for cat, rx in (
                ("script_ps_args_capture", SH_PS_ARGS_RE),
                ("script_uname_hostname_capture", SH_UNAME_A_RE),
                ("script_uevent_serial_capture", SH_UEVENT_RE),
            ):
                for m in rx.finditer(text):
                    lineno = line_index.line_of(m.start())
                    key = (lineno, cat)
                    if key not in seen:
                        seen.add(key)
                        findings.append(Finding(location, lineno, cat))
        elif base_path.endswith(".py") and not Path(base_path).name.startswith("test_"):
            for cat, rx in (
                ("script_ps_args_capture", PY_PS_ARGS_RE),
                ("script_uname_hostname_capture", PY_UNAME_A_RE),
            ):
                for m in rx.finditer(text):
                    line_start = text.rfind("\n", 0, m.start()) + 1
                    line_end = text.find("\n", m.start())
                    if line_end == -1:
                        line_end = len(text)
                    line = text[line_start:line_end]
                    if (
                        base_path == "docs/measurements/S2.3/summarize.py"
                        and S23_SELFTEST_MARKER in line
                    ):
                        continue
                    lineno = line_index.line_of(m.start())
                    key = (lineno, cat)
                    if key not in seen:
                        seen.add(key)
                        findings.append(Finding(location, lineno, cat))

    return findings


def scan_bytes(location: str, data: bytes, base_path: str | None = None) -> list[Finding]:
    if b"\x00" in data[:4096]:
        return []
    text = data.decode("utf-8", errors="replace")
    return scan_text(location, text, base_path=base_path)


def scan_tar_stream(path: str, fileobj: io.BufferedIOBase | None = None, mode: str = "r:*") -> list[Finding]:
    findings: list[Finding] = []
    open_kwargs = {"fileobj": fileobj, "mode": mode} if fileobj is not None else {"name": path, "mode": mode}
    with tarfile.open(**open_kwargs) as tf:  # type: ignore[arg-type]
        for member in tf.getmembers():
            if member.uid != 0 or member.gid != 0 or member.uname != "" or member.gname != "":
                findings.append(Finding(f"{path}!{member.name}", 0, "tar_owner_metadata"))
            if member.isfile():
                extracted = tf.extractfile(member)
                if extracted is None:
                    continue
                data = extracted.read()
                inner = f"{path}!{member.name}"
                findings.extend(scan_bytes(inner, data, base_path=path))
    return findings


def scan_path(path: Path, display_path: str) -> list[Finding]:
    if display_path in SELF_EXEMPT_FILES:
        return []
    lower = display_path.lower()
    if lower.endswith((".tar.gz", ".tgz")):
        with path.open("rb") as fh:
            return scan_tar_stream(display_path, fileobj=fh, mode="r:gz")
    if lower.endswith(".tar"):
        with path.open("rb") as fh:
            return scan_tar_stream(display_path, fileobj=fh, mode="r:")
    if lower.endswith(".gz"):
        with gzip.open(path, "rb") as gf:
            data = gf.read()
        return scan_bytes(f"{display_path}!gunzip", data, base_path=display_path)
    if lower.endswith(".zip"):
        findings: list[Finding] = []
        with zipfile.ZipFile(path, "r") as zf:
            for info in zf.infolist():
                if not info.is_dir():
                    data = zf.read(info.filename)
                    findings.extend(scan_bytes(f"{display_path}!{info.filename}", data, base_path=display_path))
        return findings
    if any(lower.endswith(ext) for ext in SKIP_EXTENSIONS):
        return []
    return scan_bytes(display_path, path.read_bytes(), base_path=display_path)


def list_tracked_files(repo_root: Path) -> list[str]:
    out = subprocess.check_output(["git", "ls-files", "-z"], cwd=repo_root)
    return [entry.decode("utf-8", errors="surrogateescape") for entry in out.split(b"\x00") if entry]


def scan_repo(repo_root: Path, paths: Iterable[str] | None = None) -> list[Finding]:
    findings: list[Finding] = []
    rel_paths = list(paths) if paths is not None else list_tracked_files(repo_root)
    for rel in rel_paths:
        full = repo_root / rel
        if not full.is_file():
            continue
        try:
            findings.extend(scan_path(full, rel))
        except Exception as exc:
            findings.append(Finding(rel, 0, f"scan_error:{type(exc).__name__}"))
    return findings


def main(argv: list[str] | None = None) -> int:
    repo_root = Path(__file__).resolve().parent.parent
    args = argv if argv is not None else sys.argv[1:]
    if args in (["-h"], ["--help"]):
        sys.stdout.write(__doc__ or "")
        return 0
    if args:
        sys.stderr.write("error: unexpected arguments (run with --help)\n")
        return 2
    findings = scan_repo(repo_root)
    if not findings:
        sys.stdout.write("check-pii-secrets: OK (0 findings)\n")
        return 0
    by_cat: dict[str, int] = {}
    for f in findings:
        by_cat[f.category] = by_cat.get(f.category, 0) + 1
    limit = 200
    for f in findings[:limit]:
        sys.stderr.write(f.format() + "\n")
    if len(findings) > limit:
        sys.stderr.write(f"... ({len(findings) - limit} more findings omitted)\n")
    sys.stderr.write(f"check-pii-secrets: FAILED ({len(findings)} findings)\n")
    for cat, count in sorted(by_cat.items(), key=lambda kv: (-kv[1], kv[0])):
        sys.stderr.write(f"  {cat}: {count}\n")
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
