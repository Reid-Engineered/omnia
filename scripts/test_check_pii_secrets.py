#!/usr/bin/env python3
"""Unit tests for scripts/check-pii-secrets.py (RC13)."""
from __future__ import annotations

import gzip
import importlib.util
import io
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

MODULE_PATH = Path(__file__).resolve().parent / "check-pii-secrets.py"
SPEC = importlib.util.spec_from_file_location("check_pii_secrets", MODULE_PATH)
assert SPEC is not None and SPEC.loader is not None
GUARD = importlib.util.module_from_spec(SPEC)
import sys

sys.modules["check_pii_secrets"] = GUARD
SPEC.loader.exec_module(GUARD)


def _cats(findings) -> set[str]:
    return {f.category for f in findings}


class CheckPiiSecretsTests(unittest.TestCase):
    def test_detects_personal_email_and_allows_public_and_oss_boilerplate(self) -> None:
        # Constructed dynamically so this test file contains no literal personal email.
        personal = "alice.smith" + "@" + "gmail.example" + ".com"
        self.assertIn("email", _cats(GUARD.scan_text("docs/note.md", personal)))

        # RFC 2606 and GitHub noreply allowed everywhere
        self.assertEqual(
            GUARD.scan_text("crates/x.rs", "test" + "@" + "example.org"),
            [],
        )
        self.assertEqual(
            GUARD.scan_text("docs/note.md", "123+user" + "@" + "users.noreply.github.com"),
            [],
        )

        # File-scoped OSS licence/author boilerplate allowed only in its owning file
        oss = "haohou302" + "@" + "gmail.com"
        self.assertEqual(
            GUARD.scan_text("scripts/rust-notice-overrides/plotters.txt", oss),
            [],
        )
        self.assertIn("email", _cats(GUARD.scan_text("docs/other.md", oss)))

    def test_never_prints_matched_value_in_diagnostics(self) -> None:
        secret = "ghp_" + "A" * 30
        findings = GUARD.scan_text("docs/leak.txt", f"token={secret}\n")
        self.assertEqual(len(findings), 1)
        rendered = findings[0].format()
        self.assertIn("api_token", rendered)
        self.assertNotIn(secret, rendered)
        self.assertNotIn("ghp_", rendered)

    def test_detects_tailscale_indicators(self) -> None:
        ts_ip = "100." + "101." + "42." + "7"
        self.assertIn("tailscale_ipv4", _cats(GUARD.scan_text("docs/a.md", ts_ip)))
        ts_v6 = "fd7a:115c:a1e0:" + "ab12::34"
        self.assertIn("tailscale_ipv6", _cats(GUARD.scan_text("docs/a.md", ts_v6)))
        ts_dom = "laptop-1." + "tailnet-xyz." + "ts.net"
        self.assertIn("tailnet_domain", _cats(GUARD.scan_text("docs/a.md", ts_dom)))
        self.assertIn(
            "tailscale_ssh",
            _cats(GUARD.scan_text("docs/a.md", f"ssh {'bob'}@{ts_ip}")),
        )
        self.assertIn(
            "tailscaled_args",
            _cats(GUARD.scan_text("docs/a.txt", "tailscaled --state=/var/lib/tailscale/state")),
        )
        # Bare process name in JSON/prose is allowed
        self.assertEqual(
            GUARD.scan_text("docs/runs.jsonl", '{"comm": "tailscaled", "ticks": 12}'),
            [],
        )

    def test_detects_host_ids_and_session_paths(self) -> None:
        mid = "a1b2c3d4" * 4
        self.assertIn(
            "machine_id",
            _cats(GUARD.scan_text("docs/a.txt", f"dbus-broker --machine-id {mid}")),
        )
        self.assertIn(
            "hardware_serial",
            _cats(GUARD.scan_text("docs/a.txt", "POWER_SUPPLY_SERIAL_NUMBER=12345678")),
        )
        self.assertEqual(
            GUARD.scan_text("docs/a.txt", "POWER_SUPPLY_SERIAL_NUMBER=<redacted>"),
            [],
        )
        self.assertIn(
            "session_secret_path",
            _cats(GUARD.scan_text("docs/a.txt", "/run/user/1000/xauth_AbCdEf")),
        )
        self.assertEqual(
            GUARD.scan_text("docs/a.txt", "/run/user/1000/xauth_<redacted>"),
            [],
        )

    def test_detects_hostnames_and_allows_orion_codename(self) -> None:
        self.assertIn(
            "desktop_hostname",
            _cats(GUARD.scan_text("docs/a.txt", "DESKTOP-9A8B7C6")),
        )
        self.assertIn(
            "uname_hostname",
            _cats(GUARD.scan_text("docs/a.txt", "Linux mypc99 7.2.7-arch1-1")),
        )
        self.assertEqual(
            GUARD.scan_text("docs/a.txt", "Linux orion-laptop 7.2.7-arch1-1"),
            [],
        )
        self.assertEqual(
            GUARD.scan_text("docs/a.txt", "Linux <host> 7.2.7-arch1-1"),
            [],
        )
        self.assertIn(
            "uname_hostname",
            _cats(GUARD.scan_text("docs/a.txt", "Darwin Private-MacBook 27.2.0")),
        )
        self.assertIn(
            "local_hostname",
            _cats(GUARD.scan_text("docs/a.txt", "My-Laptop.local")),
        )
        # Rust field access `local.parts` must not trigger
        self.assertEqual(
            GUARD.scan_text("crates/omnia-doc/src/route.rs", "for i in 0..local.parts.len() {}"),
            [],
        )

    def test_detects_home_paths_and_ignores_src_home(self) -> None:
        self.assertIn(
            "home_path",
            _cats(GUARD.scan_text("docs/a.txt", "/home/jdoe/omnia")),
        )
        self.assertIn(
            "home_path",
            _cats(GUARD.scan_text("docs/a.txt", "/Users/jdoe/omnia")),
        )
        self.assertIn(
            "home_path",
            _cats(GUARD.scan_text("docs/a.txt", r"C:\Users\jdoe\omnia")),
        )
        self.assertEqual(
            GUARD.scan_text("docs/a.txt", "/home/<user>/omnia /Users/tester/x crates/omnia-app/src/home/mod.rs"),
            [],
        )

    def test_detects_oauth_browser_tunnel_and_secret_patterns(self) -> None:
        self.assertIn(
            "oauth_url",
            _cats(GUARD.scan_text("docs/a.txt", "https://example.invalid/oauth2/auth?client_id=123")),
        )
        self.assertIn(
            "browser_cli_args",
            _cats(GUARD.scan_text("docs/a.txt", "--user-data-dir=/tmp/prof")),
        )
        self.assertIn(
            "cloudflared_tunnel",
            _cats(GUARD.scan_text("docs/a.txt", "cloudflared tunnel --metrics 127.0.0.1:0")),
        )
        self.assertIn(
            "private_key",
            _cats(GUARD.scan_text("docs/a.txt", "-----BEGIN " + "OPENSSH PRIVATE KEY-----")),
        )
        self.assertIn(
            "api_token",
            _cats(GUARD.scan_text("docs/a.txt", "tskey-" + "auth-1234567890abcdef")),
        )
        self.assertIn(
            "bearer_token",
            _cats(GUARD.scan_text("docs/a.txt", "Authorization: Bearer " + "x" * 24)),
        )
        # Ensure word boundary avoids matching `invalid_tokens`
        self.assertEqual(
            GUARD.scan_text("crates/x.rs", "fn rejects_invalid_tokens() {}"),
            [],
        )

    def test_detects_unsafe_measurement_shell_captures(self) -> None:
        script = "ps -eo pid,ppid,comm,pcpu,args --sort=-pcpu\nuname -a\ncat \"$supply/uevent\"\n"
        cats = _cats(GUARD.scan_text("docs/measurements/X/run.sh", script))
        self.assertIn("script_ps_args_capture", cats)
        self.assertIn("script_uname_hostname_capture", cats)
        self.assertIn("script_uevent_serial_capture", cats)

        safe = "ps -eo pid,ppid,comm,pcpu,comm --sort=-pcpu\nuname -srm\ngrep -v '^POWER_SUPPLY_SERIAL_NUMBER=' \"$supply/uevent\"\n"
        self.assertEqual(GUARD.scan_text("docs/measurements/X/run.sh", safe), [])

    def test_detects_unsafe_measurement_python_captures(self) -> None:
        bad_py = (
            "def snap():\n"
            "    os_info = command('uname', '-a')\n"
            "    procs = run('ps', '-eo', 'pid,ppid,user,comm,args', '--sort=pid')\n"
        )
        cats = _cats(GUARD.scan_text("docs/measurements/X/gate.py", bad_py))
        self.assertIn("script_uname_hostname_capture", cats)
        self.assertIn("script_ps_args_capture", cats)

        safe_py = (
            "def snap():\n"
            "    os_info = command('uname', '-srm')\n"
            "    procs = run('ps', '-eo', 'pid,ppid,comm', '--sort=pid')\n"
        )
        self.assertEqual(GUARD.scan_text("docs/measurements/X/gate.py", safe_py), [])

        # Unit test files are skipped for capture-pattern checks
        self.assertEqual(GUARD.scan_text("docs/measurements/X/test_gate.py", bad_py), [])

        # Documented S2.3 self-test fixture string is exempted only in S2.3/summarize.py
        s23_line = '        "  123   122 ps               100 ps -eo pid,ppid,comm,pcpu,args --sort=-pcpu\\n"\n'
        self.assertEqual(GUARD.scan_text("docs/measurements/S2.3/summarize.py", s23_line), [])
        self.assertIn("script_ps_args_capture", _cats(GUARD.scan_text("docs/measurements/X/other.py", s23_line)))

    def test_detects_stat_and_ps_owner_metadata(self) -> None:
        self.assertIn(
            "stat_owner_metadata",
            _cats(GUARD.scan_text("docs/preflight.txt", "Uid: ( 1000/  somebody)   Gid: ( 1000/  somegrp)")),
        )
        self.assertEqual(
            GUARD.scan_text("docs/preflight.txt", "Uid: ( 1000/  <user>)   Gid: ( 1000/  <user>)"),
            [],
        )
        self.assertEqual(
            GUARD.scan_text("docs/preflight.txt", "Uid: (    0/   root)   Gid: (    0/   root)"),
            [],
        )
        self.assertEqual(
            GUARD.scan_text("docs/preflight.txt", "Uid: ( 1000/  <user>)   Gid: ( 1000/  <group>)"),
            [],
        )
        self.assertEqual(
            GUARD.scan_text("docs/preflight.txt", "Uid: ( 0/ 0)   Gid: ( 0/ 0)"),
            [],
        )
        # USER PID header fails directly
        self.assertIn(
            "ps_user_owner_metadata",
            _cats(GUARD.scan_text("docs/procs.txt", "USER       PID %CPU COMMAND\nroot         1  0.0 systemd\n")),
        )
        # PID USER header fails on non-system usernames, allows root/<user>/systemd-*
        self.assertIn(
            "ps_user_owner_metadata",
            _cats(GUARD.scan_text("docs/procs.txt", "  PID USER     COMMAND\n    1 root     systemd\n  999 somebody bash\n")),
        )
        self.assertEqual(
            GUARD.scan_text("docs/procs.txt", "  PID USER     COMMAND\n    1 root     systemd\n  999 <user>   bash\n  500 systemd-oom oomd\n"),
            [],
        )

    def test_precheck_fast_paths_do_not_drop_edge_cases(self) -> None:
        # 1. machine_id without separator
        self.assertIn(
            "machine_id",
            _cats(GUARD.scan_text("docs/a.txt", "machineid=0123456789abcdef")),
        )
        # 2. Windows home path with mixed separators
        self.assertIn(
            "home_path",
            _cats(GUARD.scan_text("docs/a.txt", r"C:\Users/jdoe/omnia")),
        )
        # 3. Mixed-case battery serial alongside redacted uppercase entry
        self.assertIn(
            "hardware_serial",
            _cats(
                GUARD.scan_text(
                    "docs/a.txt",
                    "POWER_SUPPLY_SERIAL_NUMBER=<redacted>\npower_supply_serial_number=12345678\n",
                )
            ),
        )
        # 4. Tab-separated uname line
        self.assertIn(
            "uname_hostname",
            _cats(GUARD.scan_text("docs/a.txt", "Linux\tmyhost99\t7.2.7-arch1-1")),
        )

    def test_scans_tar_gz_headers_and_contents(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            arc = Path(td) / "bad.tar.gz"
            payload = b"hello /home/secretuser/work\n"
            with tarfile.open(arc, "w:gz") as tf:
                ti = tarfile.TarInfo("raw/note.txt")
                ti.size = len(payload)
                ti.uid = 1000
                ti.gid = 1000
                ti.uname = "secretuser"
                ti.gname = "secretgroup"
                tf.addfile(ti, io.BytesIO(payload))
            cats = _cats(GUARD.scan_path(arc, "docs/measurements/X/bad.tar.gz"))
            self.assertIn("tar_owner_metadata", cats)
            self.assertIn("home_path", cats)

            clean_arc = Path(td) / "clean.tar.gz"
            clean_payload = b"hello /home/<user>/work\n"
            with tarfile.open(clean_arc, "w:gz") as tf:
                ti = tarfile.TarInfo("raw/note.txt")
                ti.size = len(clean_payload)
                ti.uid = 0
                ti.gid = 0
                ti.uname = ""
                ti.gname = ""
                tf.addfile(ti, io.BytesIO(clean_payload))
            self.assertEqual(GUARD.scan_path(clean_arc, "docs/measurements/X/clean.tar.gz"), [])

    def test_scans_gz_and_zip_archives(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            gz = Path(td) / "log.txt.gz"
            with gzip.open(gz, "wb") as gf:
                gf.write(b"path=/Users/somebody/src\n")
            self.assertIn("home_path", _cats(GUARD.scan_path(gz, "docs/measurements/X/log.txt.gz")))

            zp = Path(td) / "bundle.zip"
            with zipfile.ZipFile(zp, "w") as zf:
                zf.writestr("meta.txt", "host=DESKTOP-ABCDEF1\n")
            self.assertIn("desktop_hostname", _cats(GUARD.scan_path(zp, "docs/measurements/X/bundle.zip")))


if __name__ == "__main__":
    unittest.main()
