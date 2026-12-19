#!/usr/bin/env python3
"""Fails when a pull request policy check reads code or data the pull request can edit.

A check that decides whether a pull request may merge must run its script and
read its allow-list from the base branch. The pull request can edit the checker
that checks it, so such a check passes itself. Each policy workflow below checks
out the base branch into the checkout at .policy-base, and
runs only from that copy. The path is cleared first: a symlink there, tracked by
the pull request, would send the base checkout into the pull request's tree.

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

import os
import re
import runpy
import subprocess
import sys
import tempfile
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
TRUSTED_CHECKOUT = ".policy-base"

# A script or allow-list path in a run step, with whatever prefix it is written with.
READ = re.compile(r"""[^\s"'=]*(?:scripts/[\w.-]+\.py|domain-allowlist\.txt)""")
# The one spelling that reads the base branch copy. Any other prefix reads the pull request.
TRUSTED = re.compile(r"\.policy-base/(?:scripts/[\w.-]+\.py|\.github/domain-allowlist\.txt)")
# A path-filter entry lists a file that changes the check; it reads nothing.
PATH_FILTER = re.compile(r"""^\s*-\s+["']?(?:scripts|\.github)/[^\s"']+["']?\s*$""")
BASE_REF = re.compile(r"(?m)^\s+ref: \$\{\{ github\.event\.pull_request\.base\.sha( \|\| github\.sha)? \}\}\s*$")
CLEAR = re.compile(r"(?m)^\s+(?:- )?run: rm -rf \.policy-base\s*$")
# The scripts a base branch copy runs against the checkout in the working directory.
CWD_SCRIPTS = ("git_hygiene_check.py", "golden_version_check.py", "lockfile_diff.py", "prompt_surface_diff.py")


def reads(line: str) -> list[str]:
    """The checker and allow-list paths a workflow line reads."""
    if line.lstrip().startswith("#") or PATH_FILTER.match(line):
        return []
    return READ.findall(line)


def read_findings(name: str, text: str) -> list[str]:
    """Each run line that reads a checker or an allow-list from the pull request checkout."""
    findings = []
    for number, line in enumerate(text.splitlines(), 1):
        if any(not TRUSTED.fullmatch(path) for path in reads(line)):
            findings.append(f"{name}:{number}: reads a checker or allow-list from the pull request checkout; use {TRUSTED_CHECKOUT}")
    return findings


def checkout_findings(name: str, text: str) -> list[str]:
    """Each job that reads the base copy clears its path and checks the base commit out there first."""
    findings = []
    users = 0
    for job in re.split(r"(?m)^(?=  [\w-]+:\s*$)", text.partition("\njobs:\n")[2]):
        steps = re.split(r"(?m)^(?=      - )", job)
        used = [i for i, step in enumerate(steps) if any(reads(line) for line in step.splitlines())]
        if not used:
            continue
        users += 1
        label = f"{name}: job {job.split(':', 1)[0].strip()}"
        checkouts = [i for i, step in enumerate(steps) if "uses: actions/checkout@" in step]
        base = [i for i in checkouts if re.search(r"(?m)^\s+path: \.policy-base\s*$", steps[i])]
        if not base or base[0] > used[0]:
            findings.append(f"{label}: no checkout of the base branch into {TRUSTED_CHECKOUT} before it is read")
            continue
        if any(not BASE_REF.search(steps[i]) for i in base):
            findings.append(f"{label}: the {TRUSTED_CHECKOUT} checkout does not take the base commit of the pull request")
        others = [i for i in checkouts if i < base[0] and i not in base]
        if others and not any(CLEAR.search(step) for step in steps[others[-1] + 1 : base[0]]):
            findings.append(f"{label}: {TRUSTED_CHECKOUT} is not cleared between the two checkouts")
    if not users:
        findings.append(f"{name}: no job reads a checker from {TRUSTED_CHECKOUT}")
    return findings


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
    download = report.partition("uses: actions/download-artifact@")[0].rpartition("      - ")[2] + report.partition("uses: actions/download-artifact@")[2].partition("      - ")[0]
    if "actions/download-artifact@" in report and "continue-on-error: true" not in download:
        findings.append(f"{name}: a missing run summary stops the report job; the download needs continue-on-error")
    return findings


def findings_for(name: str, text: str) -> list[str]:
    """Every policy finding for one workflow."""
    if name == REPORT_WORKFLOW:
        return report_findings(name, text)
    return read_findings(name, text) + checkout_findings(name, text)


def step_script(text: str, step: str) -> str:
    """The run block of one named step."""
    block = text.partition(f"- name: {step}\n")[2].partition("run: |\n")[2]
    lines = []
    for line in block.splitlines():
        if line and not line.startswith(" " * 10):
            break
        lines.append(line[10:])
    return "\n".join(lines)


def body_failures(text: str) -> list[str]:
    """Run the report body step: it must post with or without the run summary."""
    script = step_script(text, "Build the result body")
    cases = (
        # label, is a pull request, summary exists, text the body holds
        ("a pull request request without a summary", "true", False, "failed"),
        ("a pull request request with a summary", "true", True, "failed"),
        ("an issue request", "false", True, "a_failing_test"),
        ("a scheduled or issue run without a summary", "false", False, "No summary"),
    )
    failures = []
    for label, is_pr, summary, expected in cases:
        with tempfile.TemporaryDirectory() as work:
            if summary:
                directory = Path(work, "coverage-summary")
                directory.mkdir()
                (directory / "commit.txt").write_text("abc123\n", encoding="utf-8")
                (directory / "failing-tests.txt").write_text("a_failing_test\n", encoding="utf-8")
            env = dict(os.environ, VERDICT="fail", REQUEST="7", REQUEST_IS_PR=is_pr, RUN_URL="url", GITHUB_SHA="abc123", RUNNER_TEMP=work, GITHUB_OUTPUT=os.path.join(work, "out"))
            run = subprocess.run(["bash", "-c", script], cwd=work, env=env, capture_output=True, text=True, timeout=60, check=False)
            body = Path(work, "coverage-body.md")
            written = body.read_text(encoding="utf-8") if body.exists() else ""
            if run.returncode != 0 or expected not in written or (is_pr == "true" and "a_failing_test" in written):
                failures.append(f"{label}: exit {run.returncode}, body {written!r}")
    return failures


def root_failures() -> list[str]:
    """Run from a subdirectory, each checker still takes the whole checkout as its root."""
    failures = []
    before = Path.cwd()
    os.chdir(ROOT / "scripts")
    try:
        for name in CWD_SCRIPTS:
            root = runpy.run_path(str(ROOT / "scripts" / name), run_name="probe")["ROOT"]
            if root != ROOT:
                failures.append(f"{name}: from scripts/ takes {root} as the checkout")
    finally:
        os.chdir(before)
    return failures


def job(base_ref: str = "${{ github.event.pull_request.base.sha }}", clear: str = "rm -rf .policy-base", run: str = '".policy-base/scripts/dco_check.py"') -> str:
    """A synthetic policy workflow, sound unless an argument breaks it."""
    return (
        "on:\n  push:\n    paths:\n      - scripts/dco_check.py\njobs:\n  dco:\n    steps:\n"
        "      - uses: actions/checkout@v7\n"
        f"      - name: Clear\n        run: {clear}\n"
        f"      - uses: actions/checkout@v7\n        with:\n          ref: {base_ref}\n          path: .policy-base\n"
        f"      - name: Check\n        # python3 scripts/dco_check.py\n        run: python3 {run}\n"
    )


CASES = (
    ("a checker run from the base branch copy", "dco.yml", job(), False),
    ("a checker run from the pull request checkout", "dco.yml", job(run="scripts/dco_check.py"), True),
    ("a checker path starting with ./", "dco.yml", job(run='"./scripts/dco_check.py"'), True),
    ("a checker path under the workspace", "dco.yml", job(run='"$GITHUB_WORKSPACE/scripts/dco_check.py"'), True),
    ("a path that leaves the base copy", "dco.yml", job(run=".policy-base/../scripts/dco_check.py"), True),
    ("an allow-list read from the pull request checkout", "first-defence.yml", job(run='".policy-base/scripts/check_new_urls.py" ./.github/domain-allowlist.txt'), True),
    ("a base checkout without a ref", "dco.yml", job().replace("          ref: ${{ github.event.pull_request.base.sha }}\n", ""), True),
    ("a base checkout of the head", "dco.yml", job(base_ref="${{ github.sha }}"), True),
    ("no base checkout", "dco.yml", job().replace("path: .policy-base", "path: other"), True),
    ("a base path that is not cleared", "dco.yml", job(clear="true"), True),
    (
        "the report job reads a coverage output",
        "coverage-full.yml",
        "jobs:\n  coverage:\n    steps: []\n  report:\n    if: always() && needs.coverage.outputs.finished == 'true'\n    steps: []\n",
        True,
    ),
    (
        "a missing run summary stops the report",
        "coverage-full.yml",
        "jobs:\n  coverage:\n    steps: []\n  report:\n    if: always() && needs.coverage.result == 'success'\n    steps:\n      - name: Get\n        uses: actions/download-artifact@v8\n",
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
    failures = []
    for label, name, text, broken in CASES:
        found = findings_for(name, text)
        if bool(found) != broken:
            failures.append(f"{label}: expected broken={broken}, got {found}")
    failures += body_failures((WORKFLOWS / REPORT_WORKFLOW).read_text(encoding="utf-8"))
    failures += root_failures()
    for failure in failures:
        print(f"workflow-trust self-test: {failure}")
    print("workflow-trust self-test: failed" if failures else "workflow-trust self-test: all passed")
    return 1 if failures else 0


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
