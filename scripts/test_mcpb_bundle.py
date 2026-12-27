#!/usr/bin/env python3
"""Tests for the MCPB bundle of a release and for the `server.json` that names it.

Each case builds the bundle from fake archives in which every binary is a shell script that prints its target and arguments. The bundle is unpacked without execute bits, as a host may do, and started by the command in its own manifest with a stand-in `uname`, so each platform's choice is checked on any machine.

Run:
    python3 scripts/test_mcpb_bundle.py
"""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import subprocess
import tarfile
import unittest
import zipfile
from pathlib import Path

import mcpb_bundle
import server_version_check
from exec_tempdir import exec_tempdir

PLATFORMS = {
    ("Darwin", "arm64"): "aarch64-apple-darwin",
    ("Darwin", "x86_64"): "aarch64-apple-darwin",  # Rosetta: the arm64 flag is 1
    ("Linux", "x86_64"): "x86_64-unknown-linux-musl",
    ("Linux", "aarch64"): "aarch64-unknown-linux-musl",
}


def archive(dist: Path, target: str, member: str = "clio") -> None:
    content = f'#!/bin/sh\necho "{target} $*"\n'.encode()
    with tarfile.open(dist / f"clio-{target}.tar.gz", "w:gz") as out:
        info = tarfile.TarInfo(f"clio-{target}/{member}")
        info.size = len(content)
        out.addfile(info, io.BytesIO(content))


class BundleTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = exec_tempdir(purpose="the fake clio binaries")
        self.base = Path(directory.name)
        self.addCleanup(directory.cleanup)
        for target in mcpb_bundle.TARGETS:
            archive(self.base, target)

    def run_main(self) -> tuple[int, str]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = mcpb_bundle.main([str(self.base)])
        return code, out.getvalue()

    def build(self) -> tuple[dict, dict, bytes]:
        code, output = self.run_main()
        self.assertEqual(code, 0, output)
        bundle = self.base / "clio.mcpb"
        with zipfile.ZipFile(bundle) as opened:
            manifest = json.loads(opened.read("manifest.json"))
        return manifest, json.loads((self.base / "server.json").read_text(encoding="utf-8")), bundle.read_bytes()

    def test_manifest_server_entry_and_hash_agree(self) -> None:
        manifest, server, content = self.build()
        source, version = server_version_check.load()
        self.assertEqual((manifest["version"], server["version"]), (version, version))
        entry = server["packages"][0]
        self.assertEqual(entry.pop("fileSha256"), hashlib.sha256(content).hexdigest())
        self.assertEqual(server, source)
        self.assertTrue(entry["identifier"].endswith(f"/v{version}/clio.mcpb"))

    def test_the_same_archives_give_the_same_bundle(self) -> None:
        self.assertEqual(self.build()[2], self.build()[2])

    def test_each_platform_starts_its_own_binary(self) -> None:
        manifest = self.build()[0]
        root = self.base / "un packed"
        with zipfile.ZipFile(self.base / "clio.mcpb") as opened:
            opened.extractall(root)
        stubs = self.base / "stubs"
        stubs.mkdir()
        config = manifest["server"]["mcp_config"]
        command = [config["command"], *(arg.replace("${__dirname}", str(root)) for arg in config["args"])]

        def start(system: str, machine: str, arm64: str = "1") -> subprocess.CompletedProcess[str]:
            for path in (root / "server").iterdir():
                path.chmod(0o600)
            uname = stubs / "uname"
            uname.write_text(f'#!/bin/sh\n[ "$1" = -s ] && echo {system} || echo {machine}\n', encoding="utf-8")
            uname.chmod(0o755)
            sysctl = stubs / "sysctl"
            sysctl.write_text(f"#!/bin/sh\necho {arm64}\n", encoding="utf-8")
            sysctl.chmod(0o755)
            env = {**os.environ, "PATH": f"{stubs}{os.pathsep}{os.environ['PATH']}"}
            return subprocess.run(command, env=env, capture_output=True, text=True, check=False)

        for (system, machine), target in PLATFORMS.items():
            with self.subTest(system=system, machine=machine):
                done = start(system, machine)
                self.assertEqual((done.returncode, done.stdout), (0, f"{target} mcp stdio\n"), done.stderr)
        intel = start("Darwin", "x86_64", arm64="0")
        self.assertEqual((intel.returncode, intel.stdout), (1, ""))
        self.assertIn("Apple Silicon Macs only", intel.stderr)
        refused = start("Linux", "armv7l")
        self.assertEqual((refused.returncode, refused.stdout), (1, ""))
        self.assertIn("no binary for Linux armv7l", refused.stderr)

    def test_a_missing_archive_or_binary_fails(self) -> None:
        target = mcpb_bundle.TARGETS[1]
        archive(self.base, target, member="other")
        self.assertEqual(self.run_main()[0], 1)
        (self.base / f"clio-{target}.tar.gz").unlink()
        self.assertEqual(self.run_main()[0], 1)


class ServerJsonTests(unittest.TestCase):
    def test_a_stale_version_url_or_hash_is_refused(self) -> None:
        entry = server_version_check.package("1.2.3")
        good = {"version": "1.2.3", "packages": [entry]}
        self.assertEqual(server_version_check.problems(good, "1.2.3"), [])
        for bad in (
            {**good, "version": "1.2.2"},
            {**good, "packages": [server_version_check.package("1.2.2")]},
            {**good, "packages": [{**entry, "fileSha256": "0" * 64}]},
            {"version": "1.2.3"},
        ):
            with self.subTest(bad=bad):
                self.assertEqual(len(server_version_check.problems(bad, "1.2.3")), 1)


if __name__ == "__main__":
    unittest.main()
