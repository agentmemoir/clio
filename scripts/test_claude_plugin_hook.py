#!/usr/bin/env python3
"""Tests for the SessionStart hook of the Claude Code plugin (hooks/).

Each case runs the command that hooks/hooks.json registers, the way Claude Code runs a shell-form hook, with a stand-in `clio` on PATH. No model session and no store is involved, so every answer comes from this tree.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from exec_tempdir import exec_tempdir  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
GROUPS = json.loads((ROOT / "hooks" / "hooks.json").read_text(encoding="utf-8"))["hooks"]["SessionStart"]
SYSTEM_PATH = os.pathsep.join(("/usr/bin", "/bin"))
HEADING = "Memory recalled from Clio at session start"
PACK = '{"ok":true,"sections":[{"item_ids":["itm-1"],"text":"<memory>Run make check.</memory>"}],"warnings":[]}'


class SessionStartHookTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = exec_tempdir(purpose="the Claude plugin hook test")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.project = self.root / "my project"
        self.project.mkdir()
        self.args_file = self.root / "args.txt"

    def stub(self, stdout: str, exit_code: int = 0) -> None:
        """A stand-in `clio` that records its arguments, one per line, and prints `stdout`."""
        output = self.root / "stdout.txt"
        output.write_text(stdout, encoding="utf-8")
        stub = self.bin / "clio"
        stub.write_text(
            "#!/bin/sh\n"
            f"printf '%s\\n' \"$@\" > '{self.args_file}'\n"
            f"cat '{output}'\n"
            f"cat '{output}' >&2\n"
            f"exit {exit_code}\n",
            encoding="utf-8",
        )
        stub.chmod(0o755)

    def run_hook(self) -> str:
        """Run the registered command and return what Claude Code would add to the context."""
        done = subprocess.run(  # noqa: S603
            ["/bin/sh", "-c", GROUPS[0]["hooks"][0]["command"]],
            input='{"hook_event_name":"SessionStart","source":"startup"}',
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
            cwd=self.project,
            env={
                "PATH": f"{self.bin}{os.pathsep}{SYSTEM_PATH}",
                "CLAUDE_PLUGIN_ROOT": str(ROOT),
                "CLAUDE_PROJECT_DIR": str(self.project),
            },
        )
        self.assertEqual(done.returncode, 0, "a failing hook shows an error at every session start")
        self.assertEqual(done.stderr, "", "the hook must be quiet on stderr")
        return done.stdout

    def test_the_hook_runs_on_a_fresh_context_and_is_bounded(self) -> None:
        self.assertEqual(len(GROUPS), 1)
        self.assertEqual(GROUPS[0]["matcher"], "startup|clear|compact")
        hook = GROUPS[0]["hooks"][0]
        self.assertLessEqual(hook["timeout"], 5, "the first prompt waits for this hook")
        self.assertNotIn("async", hook, "an async result can miss the first prompt")

    def test_recalled_memory_is_printed_as_plain_text(self) -> None:
        self.stub(PACK)

        printed = self.run_hook()

        self.assertTrue(printed.startswith(HEADING), printed)
        self.assertIn(PACK, printed)
        args = self.args_file.read_text(encoding="utf-8").splitlines()
        self.assertEqual(args[0], "compose-context")
        self.assertTrue(args[1].endswith("for my project"), args[1])
        self.assertEqual(args[2:], ["--budget-tokens", "1500", "--output", "json"])

    def test_a_failing_clio_is_named_without_its_error_text(self) -> None:
        self.stub('{"ok":false,"message":"postgres://clio:hunter2@db refused"}', exit_code=1)

        printed = self.run_hook()

        self.assertIn("could not recall stored memory", printed)
        self.assertIn("exit status 1", printed)
        self.assertNotIn("hunter2", printed)

    def test_a_missing_clio_still_lets_the_session_start(self) -> None:
        printed = self.run_hook()

        self.assertIn("could not recall stored memory", printed)
        self.assertIn("exit status 127", printed)


if __name__ == "__main__":
    unittest.main()
