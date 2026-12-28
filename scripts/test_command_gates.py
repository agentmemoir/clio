#!/usr/bin/env python3
"""Tests for the gate steps of the comment commands: /run-codeql and /coverage-full.

Each test runs the step's own shell text with `gh` stubbed by a shell function
that applies the step's `--jq` filter to a canned API response. Needs bash and
jq. Run: python3 scripts/test_command_gates.py
"""

import json
import os
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

WORKFLOWS = Path(__file__).resolve().parent.parent / ".github/workflows"
REPOSITORY = "owner/repo"
SHA = "0123456789abcdef0123456789abcdef01234567"

GH_STUB = """
gh() {
  case "$2" in
    */permission) echo write ;;
    "repos/$GH_REPO/pulls/$NUMBER") [ -n "$PULL" ] && printf '%s' "$PULL" | jq -r "$4" ;;
    *) return 1 ;;
  esac
}
"""


def gate_script(workflow: str, step_name: str) -> str:
    text = (WORKFLOWS / workflow).read_text(encoding="utf-8")
    step = text.split(f"- name: {step_name}\n", 1)[1]
    lines = step.split("run: |\n", 1)[1].splitlines(keepends=True)
    body = []
    for line in lines:
        if line.strip() and not line.startswith(" " * 10):
            break
        body.append(line)
    return textwrap.dedent("".join(body))


def run_gate(script: str, pull: dict | None, is_pr: bool) -> dict[str, str]:
    """Run a gate step. `pull=None` makes the pull request lookup fail."""
    with tempfile.TemporaryDirectory() as scratch:
        output = Path(scratch) / "output"
        env = {
            "PATH": os.environ["PATH"],
            "GITHUB_OUTPUT": str(output),
            "GITHUB_STEP_SUMMARY": str(Path(scratch) / "summary"),
            "GH_REPO": REPOSITORY,
            "ACTOR": "someone",
            "ASSOCIATION": "MEMBER",
            "NUMBER": "7",
            "IS_PR": "true" if is_pr else "false",
            "PULL": "" if pull is None else json.dumps(pull),
        }
        subprocess.run(["bash", "-c", GH_STUB + script], env=env, check=True, capture_output=True, timeout=30)
        return dict(line.split("=", 1) for line in output.read_text(encoding="utf-8").splitlines())


def pull_from(repo: str | None) -> dict:
    return {"head": {"sha": SHA, "repo": None if repo is None else {"full_name": repo}}}


class CodeqlGateStep(unittest.TestCase):
    workflow = "codeql-command.yml"
    step = "Check the commenter may run CodeQL"

    def run_gate(self, pull: dict | None, is_pr: bool = True) -> dict[str, str]:
        return run_gate(gate_script(self.workflow, self.step), pull, is_pr)

    def assert_denied(self, outputs: dict[str, str]) -> None:
        self.assertEqual((outputs["allowed"], outputs["ref"]), ("false", ""))

    def test_fork_head_is_denied(self) -> None:
        self.assert_denied(self.run_gate(pull_from("someone/repo")))

    def test_missing_head_repository_is_denied(self) -> None:
        self.assert_denied(self.run_gate(pull_from(None)))

    def test_same_repository_head_is_allowed_at_its_sha(self) -> None:
        outputs = self.run_gate(pull_from(REPOSITORY))
        self.assertEqual((outputs["allowed"], outputs["ref"]), ("true", SHA))

    def test_comment_on_an_issue_is_allowed(self) -> None:
        outputs = self.run_gate(None, is_pr=False)
        self.assertEqual((outputs["allowed"], outputs["ref"]), ("true", ""))

    def test_failed_lookup_is_denied(self) -> None:
        self.assert_denied(self.run_gate(None))


class CoverageGateStep(CodeqlGateStep):
    workflow = "coverage-command.yml"
    step = "Check the commenter may run full coverage"

    def test_the_run_checks_out_the_commit_the_gate_read(self) -> None:
        lines = (WORKFLOWS / "coverage-full.yml").read_text(encoding="utf-8").splitlines()
        refs = [line.strip() for line in lines if line.strip().startswith("ref: ")]
        self.assertEqual(refs, ["ref: ${{ inputs.ref || github.sha }}"] * 2)


if __name__ == "__main__":
    unittest.main()
