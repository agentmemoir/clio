#!/usr/bin/env python3
"""Checks that the release workflow publishes only a commit master and CI accepted.

A tag push starts `.github/workflows/release.yml`, and its release job signs the checksum manifest with the release key. A tag can name any commit, so the workflow itself must refuse a commit that is not on master or that CI has not passed, and the job that holds the key must run in a deployment environment, where protection rules and an environment-scoped secret can apply.

This check reads the workflow lines and states those properties as keys and text that must be present:

- one job, the gate, checks out the whole history, runs `git merge-base --is-ancestor` against `origin/master`, and asks the Actions API for a successful push run of `ci.yml` and of `scoped-coverage.yml` on that commit;
- every other job reaches the gate through `needs:`, so nothing builds or publishes before it passes;
- the gate job has no `if:` or `continue-on-error`, and no other job has a job-level `if:` that could run it after the gate fails;
- every job that reads the signing secret or holds `contents: write` or `write-all` declares `environment:`, and the job that reads the secret declares `environment: release`;
- the job that reads the signing secret runs the environment check step before the step that reads the secret, holds `actions: read`, and has no `if:` or `continue-on-error`; the check step's script is a literal block of exactly the three lines in `ENVIRONMENT_SCRIPT`, so a `|| true`, a faked answer, or a folded block does not count, and the step sets no `shell:`;
- the workflow never tells the reader to keep the signing key as a repository secret.

Comment lines are ignored, so a guard written only in a comment does not count.

It parses no YAML, because a full parse needs a library and every script here runs on the standard library alone. It reads the structure a reader would: a job is a two-space key under `jobs:`, a step starts with a six-space list dash, and a block scalar owns the lines indented deeper than its key. A key is matched as YAML spells it: quoted or not, after a list dash or not, with or without space before the colon. `needs:` is read in its inline forms, and `environment:` as a value or a nested `name:`. It proves that the guards are written, not that they work on a runner.

With `--environment`, it reads the answers of `GET /repos/{owner}/{repo}/environments/release` and of that environment's `deployment-branch-policies`, and fails unless the environment requires a reviewer, does not let admins bypass its protection rules (`can_admins_bypass` false), and allows deployments only from tags that match `v*`. The passing verdict states whether the reviewer may approve a run they started (`prevent_self_review`); that setting is reported, not required, because with one reviewer who also tags, requiring it would block every release. An empty or unreadable answer is a finding, so a missing environment or a token without `actions: read` stops the release.

Usage:
  python3 scripts/release_gate_check.py
  python3 scripts/release_gate_check.py --self-test
  python3 scripts/release_gate_check.py --environment ENVIRONMENT_JSON POLICIES_JSON

Exit codes:
  0  the release workflow holds every guard, or the environment is protected
  1  at least one finding
  2  usage error
  3  the workflow could not be read
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

EXIT_OK = 0
EXIT_FINDINGS = 1
EXIT_USAGE = 2
EXIT_UNREADABLE = 3

USAGE = "usage: release_gate_check.py | --self-test | --environment ENVIRONMENT_JSON POLICIES_JSON"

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

def key(name: str, indent: str = r"\s*") -> re.Pattern[str]:
    """A mapping key as YAML spells it: after an optional list dash, quoted or not, with optional space before the colon. Group 2 is its value."""
    return re.compile(rf"""^{indent}(?:-\s+)?(["']?){re.escape(name)}\1\s*:(?:\s+(.*?))?\s*$""")


JOB_KEY = re.compile(r"""^  (["']?)([A-Za-z0-9_-]+)\1\s*:\s*$""")
NEEDS = key("needs", "    ")
JOB_IF = key("if", "    ")
ENVIRONMENT = key("environment", "    ")
ENVIRONMENT_NAME = key("name", "      ")
SHELL = key("shell")
ACTIONS_READ = re.compile(r"""^\s*(["']?)actions\1\s*:\s*read\s*$""")
#: A key that gives a job a write token: `contents: write` or `permissions: write-all`.
WRITE = re.compile(r"""^\s*(["']?)(contents|permissions)\1\s*:\s*(write|write-all)\s*$""")
STEP = re.compile(r"^      - ")
RUN = re.compile(r"""^(\s*(?:-\s+)?)(["']?)run\2\s*:\s*(.*?)\s*$""")
SECRET = "CLIO_RELEASE_SIGNING_KEY"
#: Keys that let a step pass or be skipped when its check fails, each with the name a finding shows.
SWITCHES = (("continue-on-error", key("continue-on-error")), ("if:", key("if")))
#: The whole script of the step that refuses an unprotected `release` environment before signing.
ENVIRONMENT_SCRIPT = (
    'environment="$(gh api "repos/$GITHUB_REPOSITORY/environments/release")" || environment=\'\'',
    'policies="$(gh api "repos/$GITHUB_REPOSITORY/environments/release/deployment-branch-policies")" || policies=\'\'',
    'python3 scripts/release_gate_check.py --environment "$environment" "$policies"',
)

NO_REVIEWER = "the `release` environment requires no reviewer, so a release signs with nobody approving it"
NO_TAG_RULE = "the `release` environment does not limit deployments to tags that match `v*`, so a run from another branch or tag can sign"
ADMIN_BYPASS = "the `release` environment lets repository admins bypass its protection rules (`can_admins_bypass` is not false), so an admin can deploy with no reviewer approving it"
UNREADABLE = "cannot read the `release` environment or its deployment rules; the job token needs `actions: read`, and the environment must exist"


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
            current = match.group(2)
            found[current] = []
        elif current is not None:
            found[current].append(line)
    return found


def needs(lines: list[str]) -> list[str]:
    for line in lines:
        match = NEEDS.match(line)
        if match and match.group(2):
            return [name.strip() for name in match.group(2).strip("[]").split(",") if name.strip()]
    return []


def switches(lines: list[str]) -> list[str]:
    return [word for word, pattern in SWITCHES if any(pattern.match(line) for line in lines)]


def _scalar(value: str | None) -> str:
    return (value or "").split(" #")[0].strip().strip("\"'")


def environment_name(lines: list[str]) -> str | None:
    """The job's `environment:`, written as a value or as a nested `name:`; None when the job has none."""
    for index, line in enumerate(lines):
        match = ENVIRONMENT.match(line)
        if not match:
            continue
        if match.group(2):
            return _scalar(match.group(2))
        for nested in lines[index + 1 :]:
            if nested.strip() and not nested.startswith("      "):
                break
            found = ENVIRONMENT_NAME.match(nested)
            if found:
                return _scalar(found.group(2))
        return ""
    return None


def steps(lines: list[str]) -> list[list[str]]:
    """The job's steps, each from its six-space list dash to the next one or to the first shallower line."""
    found: list[list[str]] = []
    open_step = False
    for line in lines:
        if STEP.match(line):
            found.append([line])
            open_step = True
        elif open_step and (not line.strip() or line.startswith("        ")):
            found[-1].append(line)
        else:
            open_step = False
    return found


def environment_check(step: list[str]) -> bool:
    """Whether the step's `run:` is a literal block that holds exactly `ENVIRONMENT_SCRIPT`."""
    for index, line in enumerate(step):
        match = RUN.match(line)
        if not match:
            continue
        if match.group(3) != "|":
            return False
        column = len(match.group(1))
        body: list[str] = []
        for inner in step[index + 1 :]:
            if inner.strip() and len(inner) - len(inner.lstrip()) <= column:
                break
            if inner.strip():
                body.append(inner.strip())
        return tuple(body) == ENVIRONMENT_SCRIPT
    return False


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
        out += [f"job {gate}: `{word}` can let the gate pass or be skipped when its check fails" for word in switches(table[gate])]

    def reaches(name: str, seen: frozenset[str] = frozenset()) -> bool:
        if name == gate:
            return True
        return any(dep not in seen and reaches(dep, seen | {name}) for dep in needs(table.get(name, [])))

    for name, lines in table.items():
        if gate is not None and name != gate and not reaches(name):
            out.append(f"job {name}: does not need {gate}, so it runs before the gate passes")
        if name != gate and any(JOB_IF.match(line) for line in lines):
            out.append(f"job {name}: a job-level `if:` can run it after the gate fails")
        body = "\n".join(lines)
        environment = environment_name(lines)
        if (SECRET in body or any(WRITE.match(line) for line in lines)) and environment is None:
            out.append(f"job {name}: holds the signing secret or a write token with no `environment:`")
        elif SECRET in body and environment != "release":
            out.append(f"job {name}: runs in environment `{environment}`, not `release`, so the release protection rules do not apply to it")
        if SECRET in body:
            out += signing_findings(name, lines)
    if re.search(r"repository secret", text, re.IGNORECASE):
        out.append("the workflow tells the reader to keep the signing key as a repository secret; it belongs to the `release` environment")
    return out


def signing_findings(name: str, lines: list[str]) -> list[str]:
    """What the job that reads the signing key lacks to refuse an unprotected environment before it signs."""
    job_steps = steps(lines)
    check = next((index for index, step in enumerate(job_steps) if environment_check(step)), None)
    secret = next((index for index, step in enumerate(job_steps) if SECRET in "\n".join(step)), None)
    out: list[str] = []
    if check is None or secret is None or check > secret:
        out.append(f"job {name}: does not run the environment check step, a literal `run: |` block of exactly `ENVIRONMENT_SCRIPT`, before the step that reads the signing key, so it can sign in an unprotected environment")
    elif any(SHELL.match(line) for line in job_steps[check]):
        out.append(f"job {name}: the environment check step sets `shell:`, which can change whether its refusal fails the step")
    if not any(ACTIONS_READ.match(line) for line in lines):
        out.append(f"job {name}: has no `actions: read`, so it cannot read the release environment's protection rules")
    out += [f"job {name}: `{word}` can let it sign when the environment check fails" for word in switches(lines)]
    return out


def _object(text: str) -> dict | None:
    try:
        value = json.loads(text)
    except ValueError:
        return None
    return value if isinstance(value, dict) else None


def environment_findings(environment: str, policies: str) -> list[str]:
    """What the `release` environment lacks, read from the API answers for it and for its deployment policies."""
    settings = _object(environment)
    if settings is None:
        return [UNREADABLE]
    out: list[str] = []
    rules = settings.get("protection_rules")
    rules = rules if isinstance(rules, list) else []
    if not any(isinstance(rule, dict) and rule.get("type") == "required_reviewers" and rule.get("reviewers") for rule in rules):
        out.append(NO_REVIEWER)
    if settings.get("can_admins_bypass") is not False:
        out.append(ADMIN_BYPASS)
    branch_rule = settings.get("deployment_branch_policy")
    if not (isinstance(branch_rule, dict) and branch_rule.get("custom_branch_policies") is True):
        return out + [NO_TAG_RULE]
    listed = _object(policies)
    if listed is None:
        return out + [UNREADABLE]
    items = listed.get("branch_policies")
    items = items if isinstance(items, list) else []
    if not items or any(not isinstance(item, dict) or (item.get("type"), item.get("name")) != ("tag", "v*") for item in items):
        out.append(NO_TAG_RULE)
    return out


def environment_summary(environment: str) -> str:
    """The passing verdict, which states whether the reviewer may approve a run they started (`prevent_self_review`)."""
    rules = (_object(environment) or {}).get("protection_rules")
    blocked = isinstance(rules, list) and any(isinstance(rule, dict) and rule.get("type") == "required_reviewers" and rule.get("prevent_self_review") is True for rule in rules)
    return f"a reviewer is required, admins cannot bypass it, and only `v*` tags may deploy; the reviewer {'may not' if blocked else 'may'} approve a run they started"


def environment_report(environment: str, policies: str) -> int:
    problems = environment_findings(environment, policies)
    for problem in problems:
        print(f"release environment: {problem}")
    if problems:
        return EXIT_FINDINGS
    print(f"release environment: {environment_summary(environment)}")
    return EXIT_OK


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
      actions: read
    steps:
      - name: Refuse an unprotected release environment
        run: |
          environment="$(gh api "repos/$GITHUB_REPOSITORY/environments/release")" || environment=''
          policies="$(gh api "repos/$GITHUB_REPOSITORY/environments/release/deployment-branch-policies")" || policies=''
          python3 scripts/release_gate_check.py --environment "$environment" "$policies"
      - env:
          KEY: ${{ secrets.CLIO_RELEASE_SIGNING_KEY }}
"""

#: The step in `GATED` that refuses an unprotected environment.
ENV_STEP = """      - name: Refuse an unprotected release environment
        run: |
          environment="$(gh api "repos/$GITHUB_REPOSITORY/environments/release")" || environment=''
          policies="$(gh api "repos/$GITHUB_REPOSITORY/environments/release/deployment-branch-policies")" || policies=''
          python3 scripts/release_gate_check.py --environment "$environment" "$policies"
"""

#: The first line of the environment check's script, which a faked answer replaces.
BODY_LINE = ENV_STEP.splitlines(keepends=True)[2]

#: The API answer for a `release` environment that requires a reviewer and admits custom deployment rules.
PROTECTED = {
    "can_admins_bypass": False,
    "protection_rules": [{"type": "required_reviewers", "prevent_self_review": False, "reviewers": [{"type": "User", "reviewer": {"login": "release-reviewer"}}]}],
    "deployment_branch_policy": {"protected_branches": False, "custom_branch_policies": True},
}


def _environment_cases() -> list[tuple[str, str, str, list[str]]]:
    def env(**changes: object) -> str:
        return json.dumps({**PROTECTED, **changes})

    def listed(*rules: tuple[str, str]) -> str:
        return json.dumps({"total_count": len(rules), "branch_policies": [{"type": kind, "name": name} for kind, name in rules]})

    tags = listed(("tag", "v*"))
    return [
        ("protected environment", env(), tags, []),
        ("admins may bypass", env(can_admins_bypass=True), tags, ["bypass"]),
        ("admin bypass not stated", json.dumps({key: value for key, value in PROTECTED.items() if key != "can_admins_bypass"}), tags, ["bypass"]),
        ("no reviewer", env(protection_rules=[]), tags, ["requires no reviewer"]),
        ("reviewer rule with nobody", env(protection_rules=[{"type": "required_reviewers", "reviewers": []}]), tags, ["requires no reviewer"]),
        ("wait timer only", env(protection_rules=[{"type": "wait_timer", "wait_timer": 5}]), tags, ["requires no reviewer"]),
        ("any branch may deploy", env(deployment_branch_policy=None), tags, ["tags that match `v*`"]),
        ("protected branches only", env(deployment_branch_policy={"protected_branches": True, "custom_branch_policies": False}), tags, ["tags that match `v*`"]),
        ("a branch may deploy too", env(), listed(("tag", "v*"), ("branch", "master")), ["tags that match `v*`"]),
        ("any tag may deploy", env(), listed(("tag", "*")), ["tags that match `v*`"]),
        ("no deployment rule listed", env(), listed(), ["tags that match `v*`"]),
        ("environment unreadable", "", tags, ["cannot read"]),
        ("environment answer not an object", "[]", tags, ["cannot read"]),
        ("deployment rules unreadable", env(), "", ["cannot read"]),
        ("environment created by the job", json.dumps({"protection_rules": [], "deployment_branch_policy": None}), "", ["requires no reviewer", "bypass", "tags that match `v*`"]),
    ]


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
        ("environment not checked", GATED.replace(ENV_STEP, ""), ["job release: does not run"]),
        ("environment checked after signing", GATED.replace(ENV_STEP, "") + ENV_STEP, ["job release: does not run"]),
        ("environment check skipped", GATED.replace(ENV_STEP, ENV_STEP.replace("        run: |\n", "        if: false\n        run: |\n")), ["`if:` can let it sign"]),
        ("environment check may fail", GATED.replace(ENV_STEP, ENV_STEP.replace("        run: |\n", "        continue-on-error: true\n        run: |\n")), ["`continue-on-error` can let it sign"]),
        ("environment not readable", GATED.replace("      contents: write\n      actions: read\n", "      contents: write\n"), ["has no `actions: read`"]),
        ("spaced if on a gate step", GATED.replace("      - run: |\n", "      - if : false\n        run: |\n"), ["`if:`"]),
        ("quoted if on a gate step", GATED.replace("      - run: |\n", "      - 'if': false\n        run: |\n"), ["`if:`"]),
        ("spaced if on the environment check", GATED.replace(ENV_STEP, ENV_STEP.replace("        run: |\n", "        if : false\n        run: |\n")), ["`if:` can let it sign"]),
        ("spaced if on the release job", GATED.replace("  release:\n    needs: [build]\n", "  release:\n    needs: [build]\n    if : always()\n"), ["job release: a job-level", "`if:` can let it sign"]),
        ("environment check result discarded", GATED.replace('"$policies"\n', '"$policies" || true\n'), ["job release: does not run"]),
        ("environment answer faked", GATED.replace(BODY_LINE, "          environment='{}'\n"), ["job release: does not run"]),
        ("environment check folded", GATED.replace(ENV_STEP, ENV_STEP.replace("run: |", "run: >")), ["job release: does not run"]),
        ("environment check with its own shell", GATED.replace(ENV_STEP, ENV_STEP.replace("        run: |\n", "        shell: bash {0}\n        run: |\n")), ["`shell:`"]),
        ("signing job in another environment", GATED.replace("    environment: release\n", "    environment: other\n"), ["job release: runs in environment `other`"]),
        ("environment named in mapping form", GATED.replace("    environment: release\n", "    environment:\n      name: release\n"), []),
        ("spaced write permission without environment", GATED.replace("  build:\n    needs: verify\n", "  build:\n    needs: verify\n    permissions:\n      contents : write\n"), ["job build: holds the signing secret"]),
        ("no jobs", "on: push\n", ["no jobs found"]),
    ]
    checks = [(name, findings(text), expected) for name, text, expected in cases]
    checks += [(name, environment_findings(environment, policies), expected) for name, environment, policies, expected in _environment_cases()]
    no_self_review = json.dumps({**PROTECTED, "protection_rules": [{**PROTECTED["protection_rules"][0], "prevent_self_review": True}]})
    checks += [("self-review allowed", [environment_summary(json.dumps(PROTECTED))], ["reviewer may approve"]), ("self-review blocked", [environment_summary(no_self_review)], ["reviewer may not approve"])]
    failures = 0
    for name, got, expected in checks:
        ok = len(got) == len(expected) and all(any(want in line for line in got) for want in expected)
        if not ok:
            failures += 1
            print(f"FAIL {name}: expected {expected}, got {got}")
    print(f"release_gate_check self-test: {len(checks) - failures}/{len(checks)} passed")
    return EXIT_FINDINGS if failures else EXIT_OK


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return _self_test()
    if len(argv) == 3 and argv[0] == "--environment":
        return environment_report(argv[1], argv[2])
    if argv:
        print(USAGE, file=sys.stderr)
        return EXIT_USAGE
    return report(WORKFLOW)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
