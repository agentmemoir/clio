#!/usr/bin/env python3
"""The decisions behind the required check `pr-ok` of .github/workflows/ci.yml.

A required check must report on every pull request, so the pull_request trigger has no path filter. `--changes` matches the changed files against the `paths` list of the push trigger, the one list, and prints `relevant=true` or `relevant=false` for the other jobs. `--verdict` reads the `needs` context from NEEDS and fails unless every job succeeded, or was skipped because no listed path changed.

    python3 scripts/ci_gate.py --changes | --verdict | --self-test

Exit codes: 0 passed, 1 the verdict or the self-test failed, 2 usage or unreadable input.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "ci.yml"
DETECT = "changes"
PUSH_PATHS = re.compile(r"^  push:\n(?:    .*\n)*?    paths:\n((?:      .*\n)+)(?=(?:[ \t]*(?:#.*)?\n)*(?:  )?\w)", re.MULTILINE)
ITEM = re.compile(r"      - '([^'*?\[!+]+(?:/\*\*)?)'")


def push_paths(workflow: str) -> list[str]:
    """The push trigger's paths. A pattern this reader cannot match is an error, not a miss."""
    found = PUSH_PATHS.search(workflow)
    if found is None:
        raise ValueError("no `paths` list found under the push trigger")
    patterns = []
    for line in found.group(1).splitlines():
        item = ITEM.fullmatch(line)
        if item is None:
            raise ValueError(f"unsupported line in the push `paths` list: {line.strip()}")
        patterns.append(item.group(1))
    return patterns


def relevant(files: list[str], patterns: list[str]) -> bool:
    """True when a changed file is on the list. `dir/**` matches everything under dir."""
    return any(
        name.startswith(pattern[:-2]) if pattern.endswith("/**") else name == pattern
        for name in files
        for pattern in patterns
    )


def changed_files(base: str) -> list[str]:
    """The files the pull request changes. A rename counts under both names."""
    command = ["git", "diff", "--name-only", "--no-renames", "-z", f"origin/{base}...HEAD"]
    out = subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True).stdout
    return [name for name in out.split("\0") if name]


def failures(needs: dict) -> list[str]:
    """Why the gate fails; empty when it passes."""
    detect = needs.get(DETECT, {})
    answer = detect.get("outputs", {}).get("relevant")
    if detect.get("result") != "success" or answer not in ("true", "false"):
        return [f"{DETECT}: result {detect.get('result')}, relevant={answer}"]
    allowed = ("success",) if answer == "true" else ("success", "skipped")
    return [
        f"{name}: {job.get('result')} (relevant={answer})"
        for name, job in needs.items()
        if name != DETECT and job.get("result") not in allowed
    ]


def wiring(workflow: str) -> list[str]:
    """The ways ci.yml lets a job escape the gate, or the gate not report."""
    head, _, body = workflow.partition("\njobs:\n")
    parts = re.split(r"(?m)^  ([\w-]+):\n", body)
    jobs = dict(zip(parts[1::2], parts[2::2]))
    gate = jobs.pop("pr-ok", "")
    needs = re.search(r"(?m)^    needs: \[(.*)\]$", gate)
    problems = []
    if "    paths" in head.partition("  pull_request:\n")[2].partition("\nenv:")[0]:
        problems.append("the pull_request trigger has a path filter")
    if "\n    if: always()\n" not in gate:
        problems.append("pr-ok does not run always()")
    if needs is None or set(needs.group(1).split(", ")) != set(jobs):
        problems.append("pr-ok does not need every other job")
    condition = f"    needs: {DETECT}\n    if: needs.{DETECT}.outputs.relevant == 'true'\n"
    problems += [f"{name}: not gated on {DETECT}" for name, job in jobs.items() if name != DETECT and condition not in job]
    return problems


def self_test() -> int:
    workflow = WORKFLOW.read_text()
    patterns = push_paths(workflow)

    def needs(answer: str = "true", detect: str = "success", **results: str) -> dict:
        jobs = {name: {"result": results.get(name, "success" if answer == "true" else "skipped")} for name in ("a", "b")}
        return {DETECT: {"result": detect, "outputs": {"relevant": answer} if answer else {}}, **jobs}

    cases = [
        ("all success", needs(), True),
        ("a failure", needs(a="failure"), False),
        ("cancelled", needs(b="cancelled"), False),
        ("cancelled with no relevant change", needs("false", b="cancelled"), False),
        ("skipped with no relevant change", needs("false"), True),
        ("skipped with a relevant change", needs(a="skipped"), False),
        ("detection failed", needs("", "failure", a="skipped", b="skipped"), False),
        ("detection cancelled", needs("false", "cancelled"), False),
        ("detection gave no answer", needs("", a="skipped", b="skipped"), False),
        ("no detection job", {"a": {"result": "success"}}, False),
    ]
    failed = [label for label, given, passes in cases if (not failures(given)) != passes]
    for files, expected in (
        (["docs/quick-setup.md", "README.md"], False),
        (["docs/Cargo.toml"], False),
        (["README.md", "crates/clio/src/lib.rs"], True),
        (["Cargo.toml"], True),
        ([".github/workflows/dco.yml"], True),
    ):
        if relevant(files, patterns) != expected:
            failed.append(f"path match {files}")
    for bad in ("      - 'crates/*.rs'\n", '      - "sql/**"\n'):
        try:
            push_paths(f"  push:\n    paths:\n{bad}  pull_request:\n")
        except ValueError:
            continue
        failed.append(f"unsupported pattern accepted: {bad.strip()}")
    failed += wiring(workflow)
    for label in failed:
        print(f"ci-gate self-test: {label}")
    print("ci-gate self-test: failed" if failed else "ci-gate self-test: all passed")
    return 1 if failed else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if argv == ["--changes"]:
        # A push has no base branch, and its trigger already applied the list.
        base = os.environ.get("GITHUB_BASE_REF", "")
        matched = not base or relevant(changed_files(base), push_paths(WORKFLOW.read_text()))
        print(f"relevant={'true' if matched else 'false'}")
        return 0
    if argv == ["--verdict"]:
        problems = failures(json.loads(os.environ["NEEDS"]))
        for problem in problems:
            print(f"::error::pr-ok: {problem}")
        return 1 if problems else 0
    print("usage: ci_gate.py --changes | --verdict | --self-test", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
