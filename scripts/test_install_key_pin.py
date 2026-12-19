#!/usr/bin/env python3
"""Tests for the release key pin in scripts/install.sh.

Why this exists
---------------
The installer verifies the release manifest with a key built into itself, and
the installer comes from the same release as the manifest. So before it touches
the release, the installer fetches the list of key fingerprints that
agentmemoir.com publishes and stops unless its own key is on that list. These
cases run `main` against a fixture release with the stub downloader of
test_install_manifest.py, which serves the fingerprint list by basename, so
nothing reaches the network.

One case runs the signing step of release.yml, which must stop on a key the
list does not hold. The last case reads the tree: the fingerprint of the key in scripts/install.sh,
the pin in release.yml, and the value in docs/release-signing.md must agree.

Run:
    python3 scripts/test_install_key_pin.py
"""

from __future__ import annotations

import hashlib
import os
import re
import shutil
import stat
import subprocess
import sys
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from test_install_manifest import (  # noqa: E402
    INSTALLER,
    InstallerCase,
    build_release,
    copy_installer,
    embedded_key,
    fingerprint,
    make_keypair,
    openssl,
)

ROOT = INSTALLER.parent.parent
PIN_URL = "https://agentmemoir.com/s/clio/release-key.sha256"


class KeyPinTests(InstallerCase):
    def release_with_pin(self, body: str | None) -> Path:
        """A signed fixture release whose fingerprint list holds body, or none."""
        release = self.base / "release"
        if not release.exists():
            build_release(self.base, self.key)
        pin = release / "release-key.sha256"
        pin.unlink(missing_ok=True)
        if body is not None:
            pin.write_text(body, encoding="utf-8")
        return release

    def assert_refused_before_release(
        self, done: subprocess.CompletedProcess[str], text: str
    ) -> None:
        self.assertNotEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn(text, done.stderr)
        self.assertNotIn("downloading checksums", done.stderr)
        self.assert_nothing_installed(done)

    def assert_installed(self, done: subprocess.CompletedProcess[str]) -> None:
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("release key ok", done.stderr)
        self.assertTrue((self.install_dir / "clio").exists(), done.stderr)

    def test_a_listed_key_installs(self) -> None:
        body = f"# comment\n\n  {fingerprint(self.key).upper()}\r\n"
        self.assert_installed(self.install(self.release_with_pin(body)))

    def test_a_list_with_two_keys_accepts_either(self) -> None:
        # A key move publishes the old and the new fingerprint together.
        (self.base / "next").mkdir()
        other, _ = make_keypair(self.base / "next")
        for keys in ((other, self.key), (self.key, other)):
            body = "".join(f"{fingerprint(k)}\n" for k in keys)
            self.assert_installed(self.install(self.release_with_pin(body)))
            (self.install_dir / "clio").unlink()

    def test_two_installs_under_umask_002_both_succeed(self) -> None:
        # The installer creates its own directory, so a second run must accept it
        # whatever umask the first run inherited.
        release = self.release_with_pin(f"{fingerprint(self.key)}\n")
        for umask in (0o002, 0o077):
            old = os.umask(umask)
            try:
                shutil.rmtree(self.install_dir, ignore_errors=True)
                self.assert_installed(self.install(release))
                (self.install_dir / "clio").unlink()
                self.assert_installed(self.install(release))
                self.assertEqual(stat.S_IMODE(self.install_dir.stat().st_mode) & 0o022, 0)
            finally:
                os.umask(old)

    def test_a_key_the_list_does_not_hold_is_refused(self) -> None:
        (self.base / "other").mkdir()
        other, _ = make_keypair(self.base / "other")
        done = self.install(self.release_with_pin(f"{fingerprint(other)}\n"))
        self.assert_refused_before_release(done, f"{PIN_URL} does not list")

    def test_a_partial_line_or_a_page_does_not_match(self) -> None:
        full = fingerprint(self.key)
        for body in ("", "\n", f"{full[:32]}\n", f"x{full}\n", f"{full} {full}\n", "<html></html>\n"):
            done = self.install(self.release_with_pin(body))
            self.assert_refused_before_release(done, "does not list")

    def test_an_unreachable_site_is_refused(self) -> None:
        done = self.install(self.release_with_pin(None))
        self.assert_refused_before_release(done, f"could not fetch {PIN_URL}")
        self.assertIn("CLIO_RELEASE_KEY_SHA256=", done.stderr)

    def test_the_variable_stands_in_for_an_unreachable_site(self) -> None:
        release = self.release_with_pin(None)
        done = self.install(release, {"CLIO_RELEASE_KEY_SHA256": fingerprint(self.key)})
        self.assert_installed(done)

    def test_a_wrong_variable_is_refused_even_when_the_site_lists_the_key(self) -> None:
        release = self.release_with_pin(f"{fingerprint(self.key)}\n")
        done = self.install(release, {"CLIO_RELEASE_KEY_SHA256": "0" * 64})
        self.assert_refused_before_release(done, "CLIO_RELEASE_KEY_SHA256 does not list")

    def run_signing_step(self, pins: str | None) -> subprocess.CompletedProcess[str]:
        """Run release.yml's signing step on a throwaway key, with curl stubbed."""
        workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        step = workflow.split("- name: Sign the checksum manifest\n", 1)[1]
        script = textwrap.dedent(step.split("run: |\n", 1)[1].split("\n      #", 1)[0])
        script = re.sub(r"(?<=EXPECTED_KEY_SHA256=)[0-9a-f]{64}", fingerprint(self.key), script)
        stub = f'curl() {{ [ "${{!#}}" = {PIN_URL} ] && cat pins; }}\n'
        dist = self.base / "dist"
        dist.mkdir(exist_ok=True)
        (dist / "checksums.txt").write_text("fixture\n", encoding="utf-8")
        copy_installer(dist / "install.sh", self.base / "signing-key.pub.pem")
        (self.base / "pins").unlink(missing_ok=True)
        if pins is not None:
            (self.base / "pins").write_text(pins, encoding="utf-8")
        return subprocess.run(
            ["bash", "-e", "-c", stub + script],
            cwd=self.base,
            env={**os.environ, "SIGNING_KEY": self.key.read_text(encoding="utf-8")},
            capture_output=True,
            text=True,
            check=False,
        )

    def test_the_release_step_requires_the_key_to_be_listed(self) -> None:
        listed = self.run_signing_step(f"# comment\n{fingerprint(self.key).upper()}\r\n")
        self.assertEqual(listed.returncode, 0, listed.stdout + listed.stderr)
        for pins in (f"{'0' * 64}\n", None):
            done = self.run_signing_step(pins)
            self.assertNotEqual(done.returncode, 0, done.stdout + done.stderr)

    def test_the_tree_states_one_fingerprint(self) -> None:
        key = self.base / "tree.pub.pem"
        key.write_text(embedded_key(INSTALLER.read_text(encoding="utf-8")), encoding="utf-8")
        der = self.base / "tree.der"
        done = openssl("pkey", "-pubin", "-in", str(key), "-outform", "DER", "-out", str(der))
        self.assertEqual(done.returncode, 0, done.stderr)
        shipped = hashlib.sha256(der.read_bytes()).hexdigest()
        workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        docs = (ROOT / "docs/release-signing.md").read_text(encoding="utf-8")
        self.assertEqual(re.findall(r"EXPECTED_KEY_SHA256=([0-9a-f]{64})", workflow), [shipped])
        self.assertEqual(set(re.findall(r"\b[0-9a-f]{64}\b", docs)), {shipped})


if __name__ == "__main__":
    unittest.main()
