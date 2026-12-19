#!/usr/bin/env python3
"""Checks that the release workflow publishes only a commit master and CI accepted.

A tag push starts `.github/workflows/release.yml`, and its release job signs the checksum manifest with the release key. A tag can name any commit, so the workflow itself must refuse a commit that is not on master or that CI has not passed, and the job that holds the key must run in a deployment environment, where protection rules and an environment-scoped secret can apply.

This check reads the workflow lines and states those properties as text that must be present:

- one job, the gate, checks out the whole history, runs `git merge-base --is-ancestor` against `origin/master`, and asks the Actions API for a successful push run of `ci.yml` and of `scoped-coverage.yml` on that commit;
- every other job reaches the gate through `needs:`, so nothing builds or publishes before it passes;
- the gate job has no `if:` or `continue-on-error`, and no other job has a job-level `if:` that could run it after the gate fails;
- every job that reads the signing secret or holds `contents: write` or `write-all` declares `environment:`;
- the workflow never tells the reader to keep the signing key as a repository secret.

Comment lines are ignored, so a guard written only in a comment does not count.

It parses no YAML: a job is a two-space key under `jobs:`, and `needs:` is read in its inline forms. It proves that the guards are written, not that they work on a runner.

Usage:
  python3 scripts/release_gate_check.py
  python3 scripts/release_gate_check.py --self-test

Exit codes:
  0  the release workflow holds every guard
  1  at least one finding
  2  usage error
  3  the workflow could not be read
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

EXIT_OK = 0
EXIT_FINDINGS = 1
EXIT_USAGE = 2
EXIT_UNREADABLE = 3

USAGE = "usage: release_gate_check.py | --self-test"

WORKFLOW = Path(".github/workflows/release.yml")

#: The text the gate job must hold, each with what its absence lets through.
GATE_TOKENS = (
    ("fetch-depth: 0", "a shallow checkout cannot see whether master holds the commit"),
    ("merge-base --is-ancestor", "a tag on a commit that is not on master is released"),
    ("head_sha=$commit", "a successful run on another commit is counted"),
    ("event=push", "a pull request run is counted as a master run"),
    ("branch=master", "a run on another branch is counted"),
    ("origin/master", "the ancestor check does not compare against master"),
    ("status=success", "a commit whose CI failed or never ran is released"),
    ("workflows/$workflow/runs", "the CI conclusion is not read from the Actions API"),
    ("ci.yml", "the CI workflow's result is not required"),
    ("scoped-coverage.yml", "the test workflow's result is not required"),
)

JOB_KEY = re.compile(r"^  ([A-Za-z0-9_-]+):\s*$")
NEEDS = re.compile(r"^    needs:\s*(.+?)\s*$")
SIGNING = ("CLIO_RELEASE_SIGNING_KEY", "contents: write", "write-all")
#: Text that lets a gate step pass or be skipped when its check fails.
SWITCHES = ("continue-on-error", "if:")


def jobs(text: str) -> dict[str, list[str]]:
    """Each job's name and its lines, read from the block under `jobs:`."""
    found: dict[str, list[str]] = {}
    current = None
    inside = False
    for line in text.splitlines():
        if line.startswith("jobs:"):
            inside = True
            continue
        if not inside:
            continue
        if line and not line.startswith(" ") and not line.startswith("#"):
            break
        if line.lstrip().startswith("#"):
            continue
        match = JOB_KEY.match(line)
        if match:
            current = match.group(1)
            found[current] = []
        elif current is not None:
            found[current].append(line)
    return found


def needs(lines: list[str]) -> list[str]:
    for line in lines:
        match = NEEDS.match(line)
        if match:
            return [name.strip() for name in match.group(1).strip("[]").split(",") if name.strip()]
    return []


def findings(text: str) -> list[str]:
    table = jobs(text)
    if not table:
        return ["no jobs found under `jobs:`"]
    gates = [name for name, lines in table.items() if "merge-base --is-ancestor" in "\n".join(lines)]
    out: list[str] = []
    gate = gates[0] if gates else None
    if gate is None:
        out.append("no job runs `git merge-base --is-ancestor`: a tag on a commit that is not on master is released")
    else:
        body = "\n".join(table[gate])
        out += [f"job {gate}: missing `{token}`: {why}" for token, why in GATE_TOKENS if token not in body]
        out += [f"job {gate}: `{word}` can let the gate pass or be skipped when its check fails" for word in SWITCHES if word in body]

    def reaches(name: str, seen: frozenset[str] = frozenset()) -> bool:
        if name == gate:
            return True
        return any(dep not in seen and reaches(dep, seen | {name}) for dep in needs(table.get(name, [])))

    for name, lines in table.items():
        if gate is not None and name != gate and not reaches(name):
            out.append(f"job {name}: does not need {gate}, so it runs before the gate passes")
        if name != gate and any(line.startswith("    if:") for line in lines):
            out.append(f"job {name}: a job-level `if:` can run it after the gate fails")
        body = "\n".join(lines)
        if any(token in body for token in SIGNING) and not any(line.startswith("    environment:") for line in lines):
            out.append(f"job {name}: holds the signing secret or a write token with no `environment:`")
    if re.search(r"repository secret", text, re.IGNORECASE):
        out.append("the workflow tells the reader to keep the signing key as a repository secret; it belongs to the `release` environment")
    return out


def report(path: Path) -> int:
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as error:
        print(f"{path}: cannot read: {error}", file=sys.stderr)
        return EXIT_UNREADABLE
    problems = findings(text)
    for problem in problems:
        print(f"{path}: {problem}")
    if problems:
        return EXIT_FINDINGS
    print(f"{path}: the release gate holds")
    return EXIT_OK


GATED = """on:
  push:
    tags: ['v*']
jobs:
  verify:
    permissions:
      actions: read
    steps:
      - uses: actions/checkout@0
        with:
          fetch-depth: 0
      - run: |
          git merge-base --is-ancestor "$commit" refs/remotes/origin/master
          for workflow in ci.yml scoped-coverage.yml; do
            gh api "repos/$GITHUB_REPOSITORY/actions/workflows/$workflow/runs?head_sha=$commit&event=push&branch=master&status=success"
          done
  build:
    needs: verify
  release:
    needs: [build]
    environment: release
    permissions:
      contents: write
    steps:
      - env:
          KEY: ${{ secrets.CLIO_RELEASE_SIGNING_KEY }}
"""


def _self_test() -> int:
    cases = [
        ("gated", GATED, []),
        ("no ancestor check", GATED.replace("merge-base --is-ancestor", "rev-parse"), ["no job runs"]),
        ("shallow checkout", GATED.replace("fetch-depth: 0", "fetch-depth: 1"), ["fetch-depth: 0"]),
        ("no CI conclusion", GATED.replace("&status=success", ""), ["status=success"]),
        ("CI workflow dropped", GATED.replace("ci.yml ", ""), ["ci.yml"]),
        ("test workflow dropped", GATED.replace(" scoped-coverage.yml", ""), ["scoped-coverage.yml"]),
        ("build skips the gate", GATED.replace("    needs: verify\n", ""), ["job build: does not need", "job release: does not need"]),
        ("no environment", GATED.replace("    environment: release\n", ""), ["job release: holds the signing secret"]),
        ("any commit counted", GATED.replace("head_sha=$commit&", ""), ["head_sha=$commit"]),
        ("pull request run counted", GATED.replace("&event=push", ""), ["event=push"]),
        ("other branch counted", GATED.replace("&branch=master", ""), ["branch=master"]),
        ("gate step skipped", GATED.replace("      - run: |\n", "      - if: false\n        run: |\n"), ["`if:`"]),
        ("gate step may fail", GATED.replace("      - run: |\n", "      - continue-on-error: true\n        run: |\n"), ["continue-on-error"]),
        ("guard only in a comment", GATED.replace("          fetch-depth: 0\n", "          # fetch-depth: 0\n"), ["fetch-depth: 0"]),
        ("build runs after a failed gate", GATED.replace("    needs: verify\n", "    needs: verify\n    if: always()\n"), ["job build: a job-level"]),
        ("secret read by index", GATED.replace("    environment: release\n", "").replace("secrets.CLIO", "secrets['CLIO") .replace("SIGNING_KEY }}", "SIGNING_KEY'] }}"), ["job release: holds the signing secret"]),
        ("write-all without environment", GATED.replace("  build:\n    needs: verify\n", "  build:\n    needs: verify\n    permissions: write-all\n"), ["job build: holds the signing secret"]),
        ("repository secret advice", GATED.replace("KEY: ${{", "# add it to the repository secrets\n          KEY: ${{"), ["repository secret"]),
        ("no jobs", "on: push\n", ["no jobs found"]),
    ]
    failures = 0
    for name, text, expected in cases:
        got = findings(text)
        ok = len(got) == len(expected) and all(any(want in line for line in got) for want in expected)
        if not ok:
            failures += 1
            print(f"FAIL {name}: expected {expected}, got {got}")
    print(f"release_gate_check self-test: {len(cases) - failures}/{len(cases)} passed")
    return EXIT_FINDINGS if failures else EXIT_OK


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return _self_test()
    if argv:
        print(USAGE, file=sys.stderr)
        return EXIT_USAGE
    return report(WORKFLOW)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
