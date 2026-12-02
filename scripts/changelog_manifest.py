#!/usr/bin/env python3
"""The dependency-bump exemption of the changelog fragment gate.

A Cargo.toml change that only moves the version requirement of an existing dependency needs no fragment, because no reader can see the difference. A Cargo.lock change needs none either, because Cargo writes it from the manifests. Every other change under the product code paths keeps the fragment rule. changelog_fragments.py asks is_version_bump about each product-code path in the diff.
"""

from __future__ import annotations

import re
import subprocess
import tempfile
from pathlib import Path

DEPENDENCY_TABLE = re.compile(r"^\[(?:target\..+?\.)?(?:workspace\.)?(?:dev-|build-)?dependencies(?:\..+)?\]$")
# A version requirement: `version = "..."` in an inline or table entry, or `name = "..."` in a simple entry.
REQUIREMENT = re.compile(r'((?<![\w-])version\s*=\s*|^\s*[\w.-]+\s*=\s*)"[\^~=<>*\d][^"/:]*"')
HUNK = re.compile(r"^@@ -\S+ \+(\d+)")

CASES = [
    ("simple requirement", "crates/c/Cargo.toml", '[dependencies]\nserde = "1.0.1"\n', '[dependencies]\nserde = "1.0.2"\n', True),
    ("table requirement", "crates/c/Cargo.toml", '[dependencies]\nserde = { version = "1.0.1", features = ["derive"] }\n', '[dependencies]\nserde = { version = "1.0.2", features = ["derive"] }\n', True),
    ("dev inline requirement", "crates/clio-mcp/Cargo.toml", '[dev-dependencies]\njsonschema = { version = "0.61.1", default-features = false }\n', '[dev-dependencies]\njsonschema = { version = "0.63.2", default-features = false }\n', True),
    ("table section requirement", "crates/c/Cargo.toml", '[dependencies.serde]\nversion = "1.0.1"\n', '[dependencies.serde]\nversion = "1.0.2"\n', True),
    ("target table requirement", "crates/c/Cargo.toml", "[target.'cfg(unix)'.dependencies]\nlibc = \"0.2.1\"\n", "[target.'cfg(unix)'.dependencies]\nlibc = \"0.2.2\"\n", True),
    ("added dependency", "crates/c/Cargo.toml", '[dependencies]\nserde = "1.0.1"\n', '[dependencies]\nserde = "1.0.1"\nserde_json = "1.0"\n', False),
    ("added feature", "crates/c/Cargo.toml", '[dependencies]\nserde = { version = "1.0.1" }\n', '[dependencies]\nserde = { version = "1.0.1", features = ["derive"] }\n', False),
    ("package rename", "crates/c/Cargo.toml", '[dependencies.x]\npackage = "a"\n', '[dependencies.x]\npackage = "b"\n', False),
    ("package version", "crates/c/Cargo.toml", '[package]\nversion = "0.1.0"\n', '[package]\nversion = "0.2.0"\n', False),
    ("rust source", "crates/c/src/lib.rs", "fn a() {}\n", "fn b() {}\n", False),
    ("lock file", "Cargo.lock", "a\n", "b\n", True),
]


def in_dependency_table(lines: list[str], index: int) -> bool:
    """Whether the line at index sits under a dependency table header."""
    header = next((line for line in reversed(lines[:index]) if line.startswith("[")), "")
    return DEPENDENCY_TABLE.match(header) is not None


def is_version_bump(root: Path, path: str, base: str) -> bool:
    """Whether the change to path since base only moves dependency version requirements."""
    name = Path(path).name
    if name == "Cargo.lock":
        return True
    if name != "Cargo.toml":
        return False
    diff = subprocess.run(["git", "diff", "-U0", base, "--", path], capture_output=True, text=True, check=False, cwd=root)
    hunks: list[tuple[int, list[str], list[str]]] = []
    for line in diff.stdout.splitlines():
        if match := HUNK.match(line):
            hunks.append((int(match.group(1)), [], []))
        elif hunks and line.startswith("-"):
            hunks[-1][1].append(line[1:])
        elif hunks and line.startswith("+"):
            hunks[-1][2].append(line[1:])
    if diff.returncode != 0 or not hunks or any(not old or len(old) != len(new) for _, old, new in hunks):
        return False
    lines = (root / path).read_text().splitlines()
    for start, old, new in hunks:
        for offset, (before, after) in enumerate(zip(old, new)):
            if REQUIREMENT.sub(r'\1"V"', before) != REQUIREMENT.sub(r'\1"V"', after):
                return False
            if not in_dependency_table(lines, start - 1 + offset):
                return False
    return True


def git(root: Path, *args: str) -> None:
    subprocess.run(["git", "-c", "user.email=t@t", "-c", "user.name=t", *args], cwd=root, capture_output=True, check=True)


def self_test() -> int:
    """The bump rule against a scratch repository. Returns the number of failed cases."""
    failed = 0
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        git(root, "init", "-q")
        for label, path, before, after, want in CASES:
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_text(before)
            git(root, "add", "-A")
            git(root, "commit", "-q", "-m", label)
            (root / path).write_text(after)
            got = is_version_bump(root, path, "HEAD")
            if got != want:
                failed += 1
                print(f"changelog manifest self-test: {label}: expected {want!r}, got {got!r}")
    return failed
