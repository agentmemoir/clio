#!/usr/bin/env python3
"""Checks that no workflow runs a job on a macOS runner.

A macOS runner is a label in a runs-on value or a matrix block that starts with
"macos" or is "macOS", such as macos-15 or [self-hosted, macOS]. The one exempt
file is release.yml, which builds the macOS binary. Comments are dropped first,
and no YAML is parsed.

Usage: python3 scripts/workflow_runner_check.py [root] | --self-test
Exit codes: 0 no finding, 1 a finding (file and line named), 2 usage error,
3 a workflow could not be read, or the root has no workflow directory.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

WORKFLOW_DIR = ".github/workflows"
EXEMPT = {"release.yml"}
COMMENT = re.compile(r"(?:^|[ \t])#.*$")
BLOCK = re.compile(r"^\s*(?:-\s+)?(runs-on|matrix):")
MACOS = re.compile(r"(?i)(?<![\w.-])macos(?:-[\w.-]+)?(?![\w.-])")


def findings(name: str, text: str) -> list[str]:
    """One line per macOS runner label inside a runs-on or matrix block."""
    if name in EXEMPT:
        return []
    found = []
    block = None  # the column of the open runs-on or matrix key
    for number, raw in enumerate(text.splitlines(), 1):
        code = COMMENT.sub("", raw).rstrip()
        if not code.strip():
            continue
        column = len(code) - len(code.lstrip())
        dash = code.lstrip().startswith("-")
        if block is not None and (column < block or (column == block and not dash)):
            block = None
        key = BLOCK.match(code) if block is None else None
        if key:
            block = key.start(1)
        if block is not None and MACOS.search(code):
            found.append(f"{name}:{number}: macOS runner: {code.strip()}")
    return found


CASES = [
    ("runs-on macos-latest fails", "ci.yml", "jobs:\n  b:\n    runs-on: macos-latest\n", True),
    ("matrix runner macos-15 fails", "ci.yml", "jobs:\n  b:\n    strategy:\n      matrix:\n        runner: [macos-15]\n", True),
    ("macOS only in a comment passes", "ci.yml", "jobs:\n  b:\n    # runs-on: macos-latest\n    runs-on: ubuntu-latest  # macos-latest\n", False),
    ("release.yml is exempt", "release.yml", "jobs:\n  b:\n    strategy:\n      matrix:\n        runner: [macos-15]\n", False),
    ("workflow_call with macos-15 fails", "reusable.yml", "on: workflow_call\njobs:\n  b:\n    runs-on: macos-15\n", True),
]


def self_test() -> int:
    failed = [label for label, name, text, wanted in CASES if bool(findings(name, text)) != wanted]
    for label in failed:
        print(f"FAIL: {label}")
    if not failed:
        print(f"workflow runner self-test passed ({len(CASES)} cases)")
    return 1 if failed else 0


def report(root: Path) -> int:
    directory = root / WORKFLOW_DIR
    if not directory.is_dir():
        print(f"no {WORKFLOW_DIR} under {root}", file=sys.stderr)
        return 3
    found = []
    for path in sorted([*directory.glob("*.yml"), *directory.glob("*.yaml")]):
        try:
            found += findings(path.name, path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError) as error:
            print(f"cannot read {path}: {error}", file=sys.stderr)
            return 3
    if found:
        print("\n".join(found))
    return 1 if found else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if len(argv) > 1 or any(arg.startswith("-") for arg in argv):
        print("usage: workflow_runner_check.py [root] | --self-test", file=sys.stderr)
        return 2
    return report(Path(argv[0]) if argv else Path(__file__).resolve().parent.parent)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
