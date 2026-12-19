#!/usr/bin/env python3
"""Fails when a pull request policy check reads code or data the pull request can edit.

A check that decides whether a pull request may merge must run its script and
read its allow-list from the base branch. The pull request can edit the checker
that checks it, so such a check passes itself. Each policy workflow below checks
out the base branch into the runner temporary directory, under trusted/, and
runs only from that copy.

The coverage report job holds write tokens. Its verdict comes from the job
result: the outputs of the coverage job are written by the run of the pull
request's own code, so the report job never reads them.

Usage:
  python3 scripts/workflow_trust_check.py
  python3 scripts/workflow_trust_check.py --self-test

Exit codes:
  0  every policy holds
  1  a policy is broken
  2  a workflow could not be read, or a usage error
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"

# Gating checks. Each runs its checker and reads its allow-list from the base branch.
POLICY_WORKFLOWS = (
    "dco.yml",
    "first-defence.yml",
    "golden-version.yml",
    "lockfile-diff.yml",
    "prompt-surface-diff.yml",
)
REPORT_WORKFLOW = "coverage-full.yml"
TRUSTED_CHECKOUT = "${{ runner.temp }}/trusted"

# A script or allow-list path in a run step. A path under trusted/ is preceded by a slash and does not match.
CHECKER = re.compile(r"(?<![\w/.])scripts/[\w.-]+\.py")
ALLOWLIST = re.compile(r"(?<![\w/.])\.github/domain-allowlist\.txt")
# A path-filter entry lists a file that changes the check; it reads nothing.
PATH_FILTER = re.compile(r"^\s*-\s+scripts/")


def read_findings(name: str, text: str) -> list[str]:
    """Each run line that reads a checker or an allow-list from the pull request checkout."""
    findings = []
    for number, line in enumerate(text.splitlines(), 1):
        if line.lstrip().startswith("#") or PATH_FILTER.match(line):
            continue
        if CHECKER.search(line) or ALLOWLIST.search(line):
            findings.append(f"{name}:{number}: reads a checker or allow-list from the pull request checkout; use {TRUSTED_CHECKOUT}")
    return findings


def checkout_findings(name: str, text: str) -> list[str]:
    """A policy workflow checks the base branch out into the trusted path."""
    if TRUSTED_CHECKOUT not in text:
        return [f"{name}: no checkout of the base branch into {TRUSTED_CHECKOUT}"]
    return []


def report_findings(name: str, text: str) -> list[str]:
    """The report job reads the coverage job result, never the outputs the pull request's run wrote."""
    _, marker, report = text.partition("\n  report:\n")
    if not marker:
        return [f"{name}: no report job"]
    findings = []
    if "needs.coverage.outputs" in report:
        findings.append(f"{name}: the report job reads outputs of the coverage job; use needs.coverage.result")
    if "needs.coverage.result" not in report:
        findings.append(f"{name}: the report job does not read needs.coverage.result")
    return findings


def findings_for(name: str, text: str) -> list[str]:
    """Every policy finding for one workflow."""
    if name == REPORT_WORKFLOW:
        return report_findings(name, text)
    return read_findings(name, text) + checkout_findings(name, text)


CASES = (
    (
        "a checker run from the pull request checkout",
        "dco.yml",
        "on: pull_request\njobs:\n  dco:\n    steps:\n      - name: Check\n        run: python3 scripts/dco_check.py\n",
        True,
    ),
    (
        "a checker run from the base branch copy",
        "dco.yml",
        "on: pull_request\njobs:\n  dco:\n    steps:\n      - name: Check out the base\n        with:\n          path: ${{ runner.temp }}/trusted\n"
        "      - name: Check\n        run: python3 \"$RUNNER_TEMP/trusted/scripts/dco_check.py\"\n",
        False,
    ),
    (
        "an allow-list read from the pull request checkout",
        "first-defence.yml",
        "      - name: Check out the base\n        with:\n          path: ${{ runner.temp }}/trusted\n"
        "      - name: URLs\n        run: python3 \"$RUNNER_TEMP/trusted/scripts/check_new_urls.py\" urls.txt .github/domain-allowlist.txt\n",
        True,
    ),
    (
        "a path filter and a comment name a checker",
        "golden-version.yml",
        "on:\n  push:\n    paths:\n      - scripts/golden_version_check.py\n# python3 scripts/golden_version_check.py\n"
        "      - name: Base\n        with:\n          path: ${{ runner.temp }}/trusted\n",
        False,
    ),
    (
        "the report job reads a coverage output",
        "coverage-full.yml",
        "jobs:\n  coverage:\n    steps: []\n  report:\n    if: always() && needs.coverage.outputs.finished == 'true'\n    steps: []\n",
        True,
    ),
    (
        "the report job reads the coverage result",
        "coverage-full.yml",
        "jobs:\n  coverage:\n    steps: []\n  report:\n    if: always() && needs.coverage.result == 'success'\n    steps: []\n",
        False,
    ),
)


def self_test() -> int:
    """Each case must produce a finding exactly when it is marked as broken."""
    failed = 0
    for label, name, text, broken in CASES:
        found = findings_for(name, text)
        if bool(found) != broken:
            failed += 1
            print(f"workflow-trust self-test: {label}: expected broken={broken}, got {found}")
    print("workflow-trust self-test: failed" if failed else "workflow-trust self-test: all passed")
    return 1 if failed else 0


def main(argv: list[str]) -> int:
    """Check every policy workflow and the coverage report. Return 0, 1, or 2."""
    if argv == ["--self-test"]:
        return self_test()
    if argv:
        print("usage: workflow_trust_check.py [--self-test]", file=sys.stderr)
        return 2
    findings: list[str] = []
    for name in (*POLICY_WORKFLOWS, REPORT_WORKFLOW):
        try:
            text = (WORKFLOWS / name).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as error:
            print(f"workflow-trust: cannot read {name}: {error}", file=sys.stderr)
            return 2
        findings.extend(findings_for(name, text))
    for finding in findings:
        print(f"workflow-trust: {finding}")
    if findings:
        return 1
    print(f"workflow-trust: {len(POLICY_WORKFLOWS) + 1} workflows hold their policies")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
