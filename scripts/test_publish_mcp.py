#!/usr/bin/env python3
"""Tests `.github/workflows/publish-mcp.yml`, which publishes to the MCP Registry and cannot be undone.

The two steps that guard the publish are run with `bash`, with shell functions in place of `gh` and `curl`, so nothing leaves the machine. The trigger, the branches and the permissions are read from the file.

Usage:
  python3 scripts/test_publish_mcp.py
"""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

WORKFLOW = (Path(__file__).resolve().parent.parent / ".github/workflows/publish-mcp.yml").read_text(encoding="utf-8")

# `gh release view` answers the draft flag; `gh release download` writes the fixture into `--dir`, its last argument.
GH = 'gh() { if [ "$2" = view ]; then echo "$DRAFT"; else printf %s "$ASSET" > "${!#}/server.json"; fi; }\n'


def script(step: str) -> str:
    """The `run: |` block of one named step."""
    block = WORKFLOW.partition(f"- name: {step}\n")[2].partition("run: |\n")[2]
    return textwrap.dedent(block.partition("\n\n")[0])


def bash(body: str, **env: str) -> subprocess.CompletedProcess[str]:
    with tempfile.TemporaryDirectory() as work:
        env = {**os.environ, "RUNNER_TEMP": work, "GITHUB_REPOSITORY": "agentmemoir/clio", **env}
        return subprocess.run(["bash", "-c", body], cwd=work, env=env, capture_output=True, text=True, timeout=60, check=False)


class ServerJson(unittest.TestCase):
    def take(self, version: str = "1.2.3", draft: str = "false", **asset: str) -> int:
        fields = {"name": "io.github.agentmemoir/clio", "version": "1.2.3", **asset}
        return bash(GH + script("Take server.json from the release"), VERSION=version, DRAFT=draft, ASSET=json.dumps(fields)).returncode

    def test_a_published_release_with_a_matching_file_passes(self) -> None:
        self.assertEqual(self.take(), 0)

    def test_a_version_that_is_not_three_numbers_is_refused(self) -> None:
        for version in ("", "v1.2.3", "1.2", "1.2.3-rc.1", "1.2.3; true", "1.2.3\n1.2.3", "$(true)"):
            with self.subTest(version=version):
                self.assertNotEqual(self.take(version), 0)

    def test_a_draft_release_is_refused(self) -> None:
        self.assertNotEqual(self.take(draft="true"), 0)

    def test_a_file_for_another_version_or_server_is_refused(self) -> None:
        self.assertNotEqual(self.take(version="1.2.4"), 0)
        self.assertNotEqual(self.take(name="io.github.agentmemoir/other"), 0)


class Publisher(unittest.TestCase):
    def test_an_archive_with_another_hash_is_not_unpacked(self) -> None:
        stubs = 'curl() { echo other > mcp-publisher_linux_amd64.tar.gz; }\ntar() { echo unpacked; }\n'
        run = bash(stubs + script("Install the pinned publisher"), PUBLISHER_VERSION="v0.0.0", PUBLISHER_SHA256="0" * 64)
        self.assertNotEqual(run.returncode, 0)
        self.assertNotIn("unpacked", run.stdout)


class Reach(unittest.TestCase):
    def test_only_a_person_starts_it_and_only_from_the_default_branch_names(self) -> None:
        triggers = WORKFLOW.partition("\non:\n")[2].partition("\npermissions:")[0]
        self.assertEqual([line.strip() for line in triggers.splitlines() if line.startswith("  ") and line[2] != " "], ["workflow_dispatch:"])
        self.assertIn("    if: github.ref == 'refs/heads/master' || github.ref == 'refs/heads/main'\n", WORKFLOW)

    def test_only_the_publish_job_has_permissions(self) -> None:
        self.assertIn("\npermissions: {}\n", WORKFLOW)
        self.assertIn("    permissions:\n      contents: read\n      id-token: write\n    env:\n", WORKFLOW)
        self.assertNotIn(": write", WORKFLOW.replace("id-token: write", ""))


if __name__ == "__main__":
    unittest.main()
