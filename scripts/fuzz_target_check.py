#!/usr/bin/env python3
"""Checks that every cargo-fuzz build names the target triple it builds for.

cargo-fuzz builds each fuzz target for `--target`, and without that flag it uses the triple its own binary was compiled for (`current_platform::CURRENT_PLATFORM`, read in cargo-fuzz `src/options.rs` and `src/utils.rs`). On the fuzz nightly runner that default was `x86_64-unknown-linux-musl`, which has no standard library there, so every target failed to build (run 50976803726).

This check refuses a `cargo fuzz` run, build, check, coverage, cmin or tmin that names no `--target`. It reads the workflows, the Makefile, `mk/*.mk` and `scripts/*.sh`. A line that ends in a backslash joins the line after it, and a command ends at `&&`, `||` or `;`. Only the words before a standalone `--` are read, because the words after it belong to libFuzzer. A whole-line comment is not a call.

It is a file of its own on purpose. `toolchain_pin_check.py` answers whether the runner installs the pinned compiler, which is another question, and `mk/scripts.mk` keeps one question per checker. It checks that the flag is present, not that its value is the runner's triple, and it does not resolve a variable that holds the flag.

Usage:
  python3 scripts/fuzz_target_check.py
  python3 scripts/fuzz_target_check.py --self-test

Exit codes:
  0  every cargo-fuzz build names a target
  1  at least one finding, each naming the file and line
  2  usage error
  3  the workflow directory could not be read, so the clean parts of the run do not cover it
"""

from __future__ import annotations

import re
import sys
import tempfile
from pathlib import Path

EXIT_OK = 0
EXIT_FINDINGS = 1
EXIT_USAGE = 2
EXIT_UNREADABLE = 3

USAGE = "usage: fuzz_target_check.py | --self-test"

WORKFLOW_DIR = ".github/workflows"

# Read when present. A checkout without a shell script or a make include still passes.
OPTIONAL_GLOBS = ("Makefile", "mk/*.mk", "scripts/*.sh")

# The cargo-fuzz subcommands that build a fuzz target, so each one needs a triple.
CALL = re.compile(r"\bcargo(?:-fuzz|\s+(?:\+\S+\s+)?fuzz)\s+(?:run|build|check|coverage|cmin|tmin)\b")

# The flag as a whole word. `--target-dir` does not match.
TARGET_FLAG = re.compile(r"(?:^|\s)--target(?:=|\s|$)")

# A standalone `--` ends cargo-fuzz's own options; the words after it go to libFuzzer.
ARGS_END = re.compile(r"(?:^|\s)--(?:\s|$)")

# A shell operator that ends one command on a line.
COMMAND_END = re.compile(r"&&|\|\||;")


def command_lines(text: str) -> list[tuple[int, str]]:
    """Each command line with its first line number. A line that ends in a backslash joins the next line."""
    lines: list[tuple[int, str]] = []
    parts: list[str] = []
    start = 0
    for number, raw in enumerate(text.splitlines(), start=1):
        if not parts:
            if raw.lstrip().startswith("#"):
                continue
            start = number
        line = raw.rstrip()
        if line.endswith("\\"):
            parts.append(line[:-1])
            continue
        parts.append(line)
        lines.append((start, " ".join(parts)))
        parts = []
    if parts:
        lines.append((start, " ".join(parts)))
    return lines


def unnamed_calls(text: str) -> list[tuple[int, str]]:
    """Each cargo-fuzz build call that names no --target, with the line it starts on."""
    found: list[tuple[int, str]] = []
    for number, line in command_lines(text):
        for command in COMMAND_END.split(line):
            for call in CALL.finditer(command):
                options = ARGS_END.split(command[call.start():], maxsplit=1)[0]
                if not TARGET_FLAG.search(options):
                    found.append((number, command.strip()))
    return found


class Scan:
    def __init__(self) -> None:
        self.findings: list[str] = []
        self.unreadable: list[str] = []
        self.read: list[str] = []

    def exit_code(self) -> int:
        if self.unreadable:
            return EXIT_UNREADABLE
        return EXIT_FINDINGS if self.findings else EXIT_OK


def scan(root: Path) -> Scan:
    result = Scan()
    workflow_dir = root / WORKFLOW_DIR
    workflows = sorted(workflow_dir.glob("*.yml")) + sorted(workflow_dir.glob("*.yaml"))
    if not workflows:
        result.unreadable.append(f"{WORKFLOW_DIR}: no workflow file could be listed")
    optional = [path for pattern in OPTIONAL_GLOBS for path in sorted(root.glob(pattern))]
    for path in workflows + optional:
        relative = path.relative_to(root).as_posix()
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError as error:
            result.unreadable.append(f"{relative}: {error.strerror or error}")
            continue
        result.read.append(relative)
        for number, command in unnamed_calls(text):
            result.findings.append(f"{relative}:{number}: {command}")
    return result


def report(root: Path) -> int:
    result = scan(root)
    for path in result.unreadable:
        print(f"fuzz-target: COULD NOT READ {path}", file=sys.stderr)
    for finding in result.findings:
        print(f"fuzz-target: FINDING {finding}")
    code = result.exit_code()
    if code == EXIT_UNREADABLE:
        print(
            f"fuzz-target: {len(result.unreadable)} path(s) could not be read, so the rest of this run does not cover them",
            file=sys.stderr,
        )
    elif code == EXIT_FINDINGS:
        print(
            f"fuzz-target: {len(result.findings)} finding(s). cargo-fuzz builds for its own binary's triple when --target is missing, so name the runner's triple, for example --target x86_64-unknown-linux-gnu"
        )
    else:
        print(f"fuzz-target: every cargo-fuzz build names a target ({len(result.read)} file(s) read)")
    return code


RUN_OLD = """on: [push]
jobs:
  fuzz:
    steps:
      - name: Run each target for five minutes
        env:
          RUSTC_BOOTSTRAP: "1"
        run: |
          for target in backup_container backup_container_tar json_bound_diff; do
            cargo fuzz run --fuzz-dir fuzz "$target" -- -max_total_time=300
          done
"""

RUN_FIXED = """on: [push]
jobs:
  fuzz:
    steps:
      - name: Run each target for five minutes
        env:
          RUSTC_BOOTSTRAP: "1"
        run: |
          for target in backup_container backup_container_tar json_bound_diff; do
            cargo fuzz run --fuzz-dir fuzz --target x86_64-unknown-linux-gnu "$target" -- -max_total_time=300
          done
"""


def _workflow(*run_lines: str) -> str:
    body = "".join(f"          {line}\n" for line in run_lines)
    return "on: [push]\njobs:\n  fuzz:\n    steps:\n      - name: Fuzz\n        run: |\n" + body


def _write(base: Path, label: str, files: dict[str, str]) -> Path:
    root = base / label
    for relative, text in files.items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    return root


def _cases() -> list[tuple[str, int, dict[str, str]]]:
    wf = ".github/workflows/fuzz.yml"
    return [
        ("the nightly step as it was, with no --target, is a finding", EXIT_FINDINGS, {wf: RUN_OLD}),
        ("the nightly step with --target names a target", EXIT_OK, {wf: RUN_FIXED}),
        ("--target=VALUE names a target", EXIT_OK, {wf: _workflow('cargo fuzz run --fuzz-dir fuzz --target=x86_64-unknown-linux-gnu "$target"')}),
        ("--target-dir is not --target", EXIT_FINDINGS, {wf: _workflow('cargo fuzz run --target-dir target "$target"')}),
        ("a --target after -- is libFuzzer's, not cargo-fuzz's", EXIT_FINDINGS, {wf: _workflow('cargo fuzz run "$target" -- --target=x')}),
        ("cargo fuzz build with no --target is a finding", EXIT_FINDINGS, {wf: _workflow("cargo fuzz build --fuzz-dir fuzz")}),
        ("a --target on a continued line names a target", EXIT_OK, {wf: _workflow("cargo fuzz run \\", '  --target x86_64-unknown-linux-gnu "$target"')}),
        ("a Makefile recipe is read too", EXIT_FINDINGS, {wf: RUN_FIXED, "Makefile": "fuzz:\n\tcargo fuzz run fuzz_target\n"}),
        ("a commented-out call is not a call", EXIT_OK, {wf: _workflow('# cargo fuzz run "$target"')}),
        ("a missing workflow directory is not a pass", EXIT_UNREADABLE, {"Makefile": "all:\n"}),
    ]


def _self_test() -> int:
    failures = 0
    total = 0
    with tempfile.TemporaryDirectory(prefix="fuzz-target-") as scratch:
        base = Path(scratch)
        for name, want, files in _cases():
            total += 1
            got = scan(_write(base, f"case-{total}", files)).exit_code()
            ok = got == want
            print(f"self-test {'ok' if ok else 'FAIL'}: {name} (exit {got}, want {want})")
            failures += 0 if ok else 1

        # The finding must name the line of the call, not only the file.
        total += 1
        want_line = next(n for n, raw in enumerate(RUN_OLD.splitlines(), start=1) if "cargo fuzz run" in raw)
        got_lines = [number for number, _ in unnamed_calls(RUN_OLD)]
        ok = got_lines == [want_line]
        print(f"self-test {'ok' if ok else 'FAIL'}: a finding names the line of the call (reported {got_lines}, want [{want_line}])")
        failures += 0 if ok else 1
    if failures:
        print(f"self-test: {failures} of {total} failed")
        return EXIT_FINDINGS
    print(f"self-test: all passed ({total} cases)")
    return EXIT_OK


def main(argv: list[str]) -> int:
    if "--self-test" in argv:
        return _self_test()
    if "-h" in argv or "--help" in argv:
        print(__doc__.strip())
        return EXIT_OK
    if argv:
        print(USAGE, file=sys.stderr)
        return EXIT_USAGE
    return report(Path(__file__).resolve().parent.parent)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
