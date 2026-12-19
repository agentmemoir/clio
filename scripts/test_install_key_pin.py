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

The last case reads the tree: the fingerprint of the key in scripts/install.sh,
the pin in release.yml, and the value in docs/release-signing.md must agree.

Run:
    python3 scripts/test_install_key_pin.py
"""

from __future__ import annotations

import hashlib
import re
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from test_install_manifest import (  # noqa: E402
    INSTALLER,
    InstallerCase,
    build_release,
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
