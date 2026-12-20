#!/usr/bin/env python3
"""Decides which malicious-diff scan findings a pull request comment allows.

A code owner allows a finding by commenting on the pull request:

    /diff-scan allow <rule-id> <reason>

An allowance counts only when all of these hold:

- its author is a user named as an owner in CODEOWNERS. The script reads the
  base branch's file only, so a CODEOWNERS file that the pull request edits
  never counts;
- it names the rule id of the finding on a line of its own. A reason is
  required, and "all" is not a rule id;
- it was created after the head commit's latest run of the workflow. GitHub
  records that time, so a new push voids every earlier allowance, also a push
  that brings back a commit which ran before. A re-run of a job keeps the time
  of its run;
- it was not edited after it was posted, and its author is not a bot.

An allowed finding is still printed, and it stops failing the scan. The comment
text is read as data and compared with rule ids. It is never run.

Usage:

    python3 scripts/diff_scan_allow.py --findings scan.json \
        --codeowners .github/CODEOWNERS --comments comments.json --runs runs.txt

Inputs:
  --findings    the scanner's --json output
  --codeowners  the CODEOWNERS file of the base branch
  --comments    the pull request's comments, as gh api --paginate prints them
  --runs        the created_at time of each run of the head commit, one per line

Exit codes: 0 no finding at or above --fail-on is left unallowed, 1 one is,
2 an input could not be read.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from datetime import datetime
from pathlib import Path

SEVERITIES = ("info", "low", "medium", "high", "critical")
TIME_FORMAT = "%Y-%m-%dT%H:%M:%SZ"
ALLOW = re.compile(r"/diff-scan allow ([a-z0-9][a-z0-9-]*) (\S.*)")
NOT_A_RULE = ("all",)


def codeowners(text: str) -> set[str]:
    """The user logins that a CODEOWNERS file names as owners, in lower case."""
    owners: set[str] = set()
    for line in text.splitlines():
        words = line.split()
        if not words or words[0].startswith("#"):
            continue
        for word in words[1:]:
            if word.startswith("#"):
                break
            # A team handle such as @org/team is not a user login.
            if word.startswith("@") and len(word) > 1 and "/" not in word:
                owners.add(word[1:].lower())
    return owners


def json_values(text: str) -> list:
    """Every JSON value in a text. gh api --paginate prints one array per page."""
    decoder = json.JSONDecoder()
    values = []
    rest = text.lstrip()
    while rest:
        value, end = decoder.raw_decode(rest)
        values.append(value)
        rest = rest[end:].lstrip()
    return values


def comment_list(text: str) -> list[dict]:
    """All comments of every page."""
    comments: list[dict] = []
    for page in json_values(text):
        if not isinstance(page, list):
            raise ValueError("a comments page is not a list")
        comments.extend(page)
    return comments


def latest_run(text: str) -> datetime | None:
    """The latest run time of the head commit. Each push or reopen makes a new run."""
    times = [datetime.strptime(line.strip(), TIME_FORMAT) for line in text.splitlines() if line.strip()]
    return max(times) if times else None


def allowances(comments: list[dict], owners: set[str], pushed_at: datetime | None) -> dict[str, str]:
    """Each rule id that a valid comment allows, mapped to the login that allowed it."""
    allowed: dict[str, str] = {}
    if pushed_at is None:
        return allowed
    for comment in comments:
        user = comment.get("user") or {}
        login = str(user.get("login") or "")
        if user.get("type") == "Bot" or login.endswith("[bot]") or login.lower() not in owners:
            continue
        if datetime.strptime(comment["created_at"], TIME_FORMAT) <= pushed_at:
            continue
        if comment.get("updated_at") != comment["created_at"]:
            continue
        for line in (comment.get("body") or "").splitlines():
            match = ALLOW.fullmatch(line.strip())
            if match and match.group(1) not in NOT_A_RULE:
                allowed.setdefault(match.group(1), login)
    return allowed


def report(hits: list[dict], allowed: dict[str, str], fail_on: str) -> int:
    """Prints every finding. Returns 1 when a finding at or above fail_on is not allowed."""
    floor = SEVERITIES.index(fail_on)
    failing = 0
    for hit in hits:
        rule, severity = hit["rule"], hit["severity"]
        by = allowed.get(rule)
        mark = f"  [allowed by {by}]" if by else ""
        print(f"  [{severity:<8}] {rule} ({hit['location']}): {hit['title']}{mark}")
        if by is None and SEVERITIES.index(severity) >= floor:
            failing += 1
    if failing:
        print(f"FAIL: {failing} finding(s) at or above {fail_on} are not allowed.")
        return 1
    print(f"PASS: no finding at or above {fail_on} is left unallowed.")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Decide which scan findings a pull request comment allows.")
    parser.add_argument("--findings", required=True, type=Path)
    parser.add_argument("--codeowners", required=True, type=Path)
    parser.add_argument("--comments", required=True, type=Path)
    parser.add_argument("--runs", required=True, type=Path)
    parser.add_argument("--fail-on", default="high", choices=SEVERITIES)
    args = parser.parse_args(argv)
    try:
        hits = json.loads(args.findings.read_text(encoding="utf-8"))["hits"]
        owners = codeowners(args.codeowners.read_text(encoding="utf-8"))
        comments = comment_list(args.comments.read_text(encoding="utf-8"))
        pushed_at = latest_run(args.runs.read_text(encoding="utf-8"))
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"::error::cannot read the scan inputs: {error}", file=sys.stderr)
        return 2
    return report(hits, allowances(comments, owners, pushed_at), args.fail_on)


if __name__ == "__main__":
    sys.exit(main())
