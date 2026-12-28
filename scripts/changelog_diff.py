#!/usr/bin/env python3
"""What a pull request changes, and which of those changes need a changelog fragment.

The diff runs from the merge base of the base and HEAD, not from the tip of the base. A base that moved on after the branch point would otherwise count its new commits as changes of the pull request. Uncommitted changes and untracked fragments are still seen.
"""

from __future__ import annotations

import subprocess
from pathlib import Path

CODE_PREFIXES = ("crates/", "sql/")
FRAGMENT_PREFIX = "changelog.d/"
CHANGELOG_NAME = "CHANGELOG.md"


def is_test_path(path: str) -> bool:
    """Test, fixture, and bench files, which never need a changelog fragment."""
    parts = path.split("/")
    return any(part in ("tests", "fixtures", "benches") for part in parts[:-1]) or parts[-1].endswith("_tests.rs")


def merge_base(root: Path, base: str) -> tuple[str | None, str | None]:
    """The commit where base and HEAD last shared history, or an error."""
    proc = subprocess.run(["git", "merge-base", base, "HEAD"], capture_output=True, text=True, check=False, cwd=root)
    if proc.returncode != 0 or not proc.stdout.strip():
        return None, f"git merge-base failed for base {base}: {proc.stderr.strip() or 'no common ancestor'}"
    return proc.stdout.strip(), None


def diff_status(root: Path, base: str) -> tuple[dict[str, str], str | None]:
    """The changed paths between base and the worktree, with git statuses, or an error."""
    try:
        proc = subprocess.run(
            ["git", "diff", "--name-status", base],
            capture_output=True,
            text=True,
            check=False,
            cwd=root,
        )
    except OSError as error:
        return {}, f"git could not run ({error})"
    if proc.returncode != 0:
        return {}, f"git diff failed for base {base}: {proc.stderr.strip()}"
    changes: dict[str, str] = {}
    for line in proc.stdout.splitlines():
        parts = line.split("\t")
        if len(parts) == 3:
            changes[parts[2]] = parts[0][:1]
        elif len(parts) == 2:
            changes[parts[1]] = parts[0][:1]
    try:
        proc = subprocess.run(
            ["git", "ls-files", "--others", "--exclude-standard", "--", FRAGMENT_PREFIX],
            capture_output=True,
            text=True,
            check=False,
            cwd=root,
        )
    except OSError:
        proc = None
    if proc is not None and proc.returncode == 0:
        for line in proc.stdout.splitlines():
            changes.setdefault(line, "A")
    return changes, None


def requires_fragment(changes: dict[str, str]) -> tuple[bool, bool]:
    """Whether the diff needs a fragment it has none of, and whether it edits the changelog by hand."""
    fragment_touched = any(path.startswith(FRAGMENT_PREFIX) for path in changes)
    fragment_added = any(path.startswith(FRAGMENT_PREFIX) and status in ("A", "M", "R", "C") for path, status in changes.items())
    code_changed = any(path.startswith(prefix) and not is_test_path(path) for path in changes for prefix in CODE_PREFIXES)
    direct_edit = CHANGELOG_NAME in changes and not fragment_touched
    return code_changed and not fragment_added, direct_edit
