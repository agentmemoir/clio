"""Fail when the golden CLI help fixture names a version Cargo.toml does not.

A version bump in `Cargo.toml` selects no Rust test, so a stale banner in
`crates/clio/tests/fixtures/golden_cli_help.json` is found by the twice-daily
whole-workspace run and by nothing else (issue 852). This check reads the
manifest version and every stdout line of the fixture that starts with
`clio — clio `, and refuses a fixture that names another version.

When no banner is found, the run fails too: a fixture whose shape moved would
otherwise pass as if it had been compared. The capture command is printed with
every finding, because the fixture is refreshed by capture, never by hand.

Usage:
  python3 scripts/golden_version_check.py
  python3 scripts/golden_version_check.py --self-test

Exit codes:
  0  every banner names the manifest version
  1  a banner names another version, or no banner was found
  2  a file could not be read, or a usage error
"""

from __future__ import annotations

import json
import sys
import tomllib
from pathlib import Path

# The checkout under check, from the working directory: a base-branch copy of this script runs from elsewhere.
ROOT = next((d for d in (Path.cwd(), *Path.cwd().parents) if (d / ".git").exists()), Path.cwd())
MANIFEST = ROOT / "Cargo.toml"
FIXTURE = ROOT / "crates" / "clio" / "tests" / "fixtures" / "golden_cli_help.json"
BANNER = "clio — clio "
RECAPTURE = (
    "re-capture on one commit:\n"
    "  cargo build -p clio --release --locked --message-format=json\n"
    "  CLIO_GOLDEN_CAPTURE=1 cargo nextest run -p clio --test "
    "golden_repeatability_test capture_mode_writes_the_fixture_only_when_asked"
)
USAGE = "usage: golden_version_check.py | --self-test"


def manifest_version(path: Path) -> str:
    """The `[workspace.package]` version in a Cargo manifest."""
    version = tomllib.loads(path.read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    if not isinstance(version, str) or not version:
        raise ValueError(f"{path}: [workspace.package] version is not a string")
    return version


def banner_versions(entries: list[dict]) -> list[str]:
    """Every version named by a `clio — clio ` stdout line, in fixture order."""
    return [
        line[len(BANNER) :].strip()
        for entry in entries
        for line in (entry.get("stdout") or "").splitlines()
        if line.startswith(BANNER)
    ]


def stale(fixture: str, version: str, manifest: str) -> str:
    """A finding for a banner that names another version."""
    return f"{fixture}: banner says clio {version}, but Cargo.toml says {manifest}"


def shape(fixture: str) -> str:
    """A finding for a fixture that holds no banner line."""
    return f"{fixture}: no stdout line starts with {BANNER!r}; the fixture shape moved"


def problems(manifest: str, found: list[str], fixture: str) -> list[str]:
    """The ways the fixture's banners disagree with the manifest."""
    if not found:
        return [shape(fixture)]
    return [stale(fixture, version, manifest) for version in dict.fromkeys(found) if version != manifest]


def entries(*versions: str) -> list[dict]:
    """Synthetic fixture entries, one `help` capture per version."""
    return [
        {"argv": ["help"], "exit": 0, "stdout": f"{BANNER}{version}\n\nUsage:\n"} for version in versions
    ]


def self_test() -> int:
    """Run the check's own cases: current passes, stale and shapeless fail."""
    fixture = "fixture.json"
    cases = [
        ("two current banners", "0.2.1", entries("0.2.1", "0.2.1"), []),
        ("a stale banner", "0.2.2", entries("0.2.1"), [stale(fixture, "0.2.1", "0.2.2")]),
        ("a stale banner beside a current one", "0.2.1", entries("0.2.2", "0.2.1"), [stale(fixture, "0.2.2", "0.2.1")]),
        ("no banner", "0.2.1", [{"argv": ["help"], "exit": 0, "stdout": "Usage:\n"}], [shape(fixture)]),
        ("an entry with no stdout", "0.2.1", [{"argv": ["help"], "exit": 1}], [shape(fixture)]),
    ]
    failed = 0
    for label, manifest, sample, expected in cases:
        got = problems(manifest, banner_versions(sample), fixture)
        if got != expected:
            failed += 1
            print(f"golden-version self-test: {label}: expected {expected}, got {got}")
    if len(banner_versions(entries("0.2.1", "0.2.2"))) != 2:
        failed += 1
        print("golden-version self-test: a banner line was not collected")
    print("golden-version self-test: failed" if failed else "golden-version self-test: all passed")
    return 1 if failed else 0


def main(argv: list[str]) -> int:
    """Compare the fixture banners with the manifest version. Return 0, 1, or 2."""
    if argv == ["--self-test"]:
        return self_test()
    if argv:
        print(USAGE, file=sys.stderr)
        return 2
    try:
        manifest = manifest_version(MANIFEST)
        entries_read = json.loads(FIXTURE.read_text(encoding="utf-8"))["entries"]
        found = banner_versions(entries_read)
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError, json.JSONDecodeError, KeyError, TypeError) as error:
        print(f"golden-version: cannot read the manifest or the fixture: {error}", file=sys.stderr)
        return 2
    found_problems = problems(manifest, found, FIXTURE.relative_to(ROOT).as_posix())
    if found_problems:
        for problem in found_problems:
            print(f"golden-version: {problem}")
        print(RECAPTURE)
        return 1
    print(f"golden-version: {len(found)} banner line(s) name clio {manifest}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
