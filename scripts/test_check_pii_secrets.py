#!/usr/bin/env python3
"""Unit tests for scripts/check-pii-secrets.py (RC13)."""
from __future__ import annotations

import gzip
import importlib.util
import io
import os
import subprocess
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

    def test_scans_tar_xz_member_contents_headers_and_paths(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            leak = Path(td) / "leak.tar.xz"
            payload = b"cwd=/home/fakeperson/src\n"
            with tarfile.open(leak, "w:xz") as tf:
                ti = tarfile.TarInfo("raw/note.txt")
                ti.size = len(payload)
                ti.uid = 1000
                ti.gid = 1000
                ti.uname = "fakeperson"
                ti.gname = "fakegroup"
                tf.addfile(ti, io.BytesIO(payload))
            cats = _cats(GUARD.scan_path(leak, "docs/measurements/X/leak.tar.xz"))
            self.assertIn("tar_owner_metadata", cats)
            self.assertIn("home_path", cats)

            path_leak = Path(td) / "path-leak.tar.xz"
            clean_payload = b"ok\n"
            with tarfile.open(path_leak, "w:xz") as tf:
                ti = tarfile.TarInfo("/home/fakeperson/raw/note.txt")
                ti.size = len(clean_payload)
                ti.uid = 0
                ti.gid = 0
                ti.uname = ""
                ti.gname = ""
                tf.addfile(ti, io.BytesIO(clean_payload))
            self.assertIn(
                "home_path",
                _cats(GUARD.scan_path(path_leak, "docs/measurements/X/path-leak.tar.xz")),
            )

            clean = Path(td) / "clean.tar.xz"
            with tarfile.open(clean, "w:xz") as tf:
                ti = tarfile.TarInfo("raw/note.txt")
                ti.size = len(clean_payload)
                ti.uid = 0
                ti.gid = 0
                ti.uname = ""
                ti.gname = ""
                tf.addfile(ti, io.BytesIO(clean_payload))
            self.assertEqual(GUARD.scan_path(clean, "docs/measurements/X/clean.tar.xz"), [])

    def test_commit_identity_requires_noreply_or_allowlisted_email(self) -> None:
        self.assertTrue(GUARD.is_allowed_identity_email("123+user" + "@" + "users.noreply.github.com"))
        self.assertTrue(GUARD.is_allowed_identity_email("noreply" + "@" + "github.com"))
        self.assertTrue(GUARD.is_allowed_identity_email("noreply" + "@" + "anthropic.com"))
        self.assertTrue(GUARD.is_allowed_identity_email("vibe" + "@" + "mistral.ai"))
        personal = "alice.smith" + "@" + "gmail.example" + ".com"
        self.assertFalse(GUARD.is_allowed_identity_email(personal))
        findings = GUARD.scan_identity_pair("commit:deadbeef:author", "Alice Example", personal)
        cats = _cats(findings)
        self.assertIn("commit_identity", cats)
        self.assertIn("email", cats)
        rendered = "\n".join(f.format() for f in findings)
        self.assertNotIn(personal, rendered)
        self.assertNotIn("alice.smith", rendered)

    def test_commit_message_flags_personal_email_and_allows_bot_trailers(self) -> None:
        personal = "alice.smith" + "@" + "gmail.example" + ".com"
        bad = "fix: leak\n\nReported by " + personal + "\n"
        self.assertIn("email", _cats(GUARD.scan_commit_message(bad)))

        allowed = (
            "fix: scanner\n\n"
            "Co-Authored-By: Claude <noreply" + "@" + "anthropic.com>\n"
            "Co-Authored-By: GPT <noreply" + "@" + "openai.com>\n"
            "Co-authored-by: User <123+user" + "@" + "users.noreply.github.com>\n"
            "Co-Authored-By: Mistral Vibe <vibe" + "@" + "mistral.ai>\n"
        )
        self.assertEqual(GUARD.scan_commit_message(allowed), [])

        commented = "# Please enter the commit message for your changes.\n# " + personal + "\n"
        self.assertEqual(GUARD.scan_commit_message(commented), [])

    def test_commit_range_scan_in_temp_repo(self) -> None:
        personal = "alice.smith" + "@" + "gmail.example" + ".com"
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            env = os.environ.copy()
            env.update(
                {
                    "GIT_AUTHOR_NAME": "Alice Example",
                    "GIT_AUTHOR_EMAIL": personal,
                    "GIT_COMMITTER_NAME": "Alice Example",
                    "GIT_COMMITTER_EMAIL": personal,
                }
            )
            subprocess.check_call(["git", "init"], cwd=repo, stdout=subprocess.DEVNULL)
            subprocess.check_call(["git", "config", "user.name", "Alice Example"], cwd=repo)
            subprocess.check_call(["git", "config", "user.email", personal], cwd=repo)
            (repo / "README").write_text("ok\n", encoding="utf-8")
            subprocess.check_call(["git", "add", "README"], cwd=repo)
            subprocess.check_call(
                ["git", "commit", "-m", "add note from " + personal],
                cwd=repo,
                env=env,
                stdout=subprocess.DEVNULL,
            )
            cats = _cats(GUARD.scan_commits(repo, "HEAD"))
            self.assertIn("commit_identity", cats)
            self.assertIn("email", cats)

            env_ok = os.environ.copy()
            noreply = "1+tester" + "@" + "users.noreply.github.com"
            env_ok.update(
                {
                    "GIT_AUTHOR_NAME": "Tester",
                    "GIT_AUTHOR_EMAIL": noreply,
                    "GIT_COMMITTER_NAME": "Tester",
                    "GIT_COMMITTER_EMAIL": noreply,
                }
            )
            subprocess.check_call(["git", "config", "user.email", noreply], cwd=repo)
            subprocess.check_call(["git", "config", "user.name", "Tester"], cwd=repo)
            (repo / "README").write_text("still ok\n", encoding="utf-8")
            subprocess.check_call(["git", "add", "README"], cwd=repo)
            subprocess.check_call(
                [
                    "git",
                    "commit",
                    "-m",
                    "safe change\n\nCo-Authored-By: Claude <noreply" + "@" + "anthropic.com>",
                ],
                cwd=repo,
                env=env_ok,
                stdout=subprocess.DEVNULL,
            )
            self.assertEqual(GUARD.scan_commits(repo, "HEAD~1..HEAD"), [])

    def test_local_denylist_flags_configured_literal_without_printing_it(self) -> None:
        token = "fakeperson-denylist-token"
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            deny = root / "scripts"
            deny.mkdir()
            (deny / "pii-denylist.local").write_text(token + "\n", encoding="utf-8")
            GUARD.load_denylist(root)
            try:
                findings = GUARD.scan_text("docs/note.md", "hello " + token + "\n")
                self.assertIn("denylist", _cats(findings))
                self.assertNotIn(token, findings[0].format())
            finally:
                GUARD.load_denylist(Path(__file__).resolve().parent.parent)

    def test_staged_scan_reads_index_blobs(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            subprocess.check_call(["git", "init"], cwd=repo, stdout=subprocess.DEVNULL)
            subprocess.check_call(
                ["git", "config", "user.email", "1+tester" + "@" + "users.noreply.github.com"],
                cwd=repo,
            )
            subprocess.check_call(["git", "config", "user.name", "Tester"], cwd=repo)
            leak = repo / "note.txt"
            leak.write_text("path=/home/fakeperson/src\n", encoding="utf-8")
            subprocess.check_call(["git", "add", "note.txt"], cwd=repo)
            leak.write_text("clean working tree\n", encoding="utf-8")
            cats = _cats(GUARD.scan_staged(repo))
            self.assertIn("home_path", cats)


if __name__ == "__main__":
    unittest.main()
