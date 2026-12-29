#!/usr/bin/env python3
"""Tests for a release whose macOS binary is built on a Mac.

They run on Linux too: `gh`, `otool` and `codesign` are replaced, and the only program started is a stand-in binary.

Run: `python3 scripts/test_release_macos.py`.
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))

import release_archive  # noqa: E402
import release_macos  # noqa: E402
from exec_tempdir import exec_tempdir  # noqa: E402

WORKFLOW = (SCRIPTS.parent / ".github/workflows/release.yml").read_text(encoding="utf-8")
MACOS_BINARY = release_archive.ARM64_MAGIC + b"\x00" * 4 + release_archive.EXECUTABLE + b"\x00" * 16
BASE = f"clio-{release_archive.MACOS}"
TAG = "v9.9.9"


def job(name: str) -> str:
    return re.search(rf"^  {name}:\n(.*?)(?=^  [a-z-]+:\n|\Z)", WORKFLOW, re.MULTILINE | re.DOTALL).group(1)


def review(comment: str | None, state: str = "approved", environment: str = "release") -> dict:
    return {"state": state, "comment": comment, "environments": [{"name": environment}]}


class Workflow(unittest.TestCase):
    def test_github_is_asked_for_a_macos_runner_twice(self) -> None:
        later = re.search(r"runs-on: \$\{\{ github\.run_attempt > (\d+) && 'ubuntu-latest' \|\| 'macos-15' \}\}", job("build-macos"))
        self.assertEqual(int(later.group(1)), release_macos.GITHUB_ATTEMPTS)
        self.assertIn(f"name: {release_macos.JOB}\n", job("build-macos"))
        self.assertNotIn("macos-", job("build"))

    def test_every_macos_step_is_skipped_on_linux(self) -> None:
        steps = re.split(r"^      - ", job("build-macos"), flags=re.MULTILINE)[1:]
        self.assertTrue(steps)
        for step in steps:
            self.assertIn("if: runner.os == 'macOS'", step)

    def test_the_release_job_takes_the_attached_archive_before_it_uses_the_archives(self) -> None:
        release = job("release")
        self.assertIn("needs: [verify, build, build-macos]", release)
        take = release.index('run: python3 scripts/release_archive.py take "$GITHUB_REF_NAME"')
        self.assertLess(take, release.index("python3 scripts/mcpb_bundle.py"))


class Tree(unittest.TestCase):
    """A checkout with the two files the archive holds, in a directory that runs programs."""

    def setUp(self) -> None:
        directory = exec_tempdir(purpose="a stand-in release binary")
        self.addCleanup(directory.cleanup)
        self.tree = Path(directory.name)
        (self.tree / "LICENSE").write_text("license\n", encoding="utf-8")
        (self.tree / "README.md").write_text("readme\n", encoding="utf-8")
        (self.tree / "dist").mkdir()

    def archive(self, binary: bytes = MACOS_BINARY, changed: dict[str, bytes] | None = None, link: bool = False) -> Path:
        files = {f"{BASE}/clio": binary, f"{BASE}/LICENSE": b"license\n", f"{BASE}/README.md": b"readme\n", **(changed or {})}
        path = self.tree / "dist" / f"{BASE}.tar.gz"
        with tarfile.open(path, "w:gz") as archive:
            directory = tarfile.TarInfo(BASE)
            directory.type = tarfile.DIRTYPE
            archive.addfile(directory)
            for name, data in files.items():
                entry = tarfile.TarInfo(name)
                entry.size = len(data)
                if link and name.endswith("/clio"):
                    entry.type, entry.linkname, entry.size = tarfile.SYMTYPE, "/bin/sh", 0
                archive.addfile(entry, io.BytesIO(data))
        return path


class Archive(Tree):
    def test_pack_lays_the_archive_out_as_the_installer_expects(self) -> None:
        binary = self.tree / "target" / release_archive.MACOS / "release" / "clio"
        binary.parent.mkdir(parents=True)
        binary.write_text("#!/bin/sh\necho 'clio 9.9.9'\n", encoding="utf-8")
        binary.chmod(0o755)
        with contextlib.redirect_stdout(io.StringIO()):
            packed = release_archive.pack(self.tree, release_archive.MACOS, "9.9.9")
        with tarfile.open(packed) as archive:
            self.assertEqual(sorted(entry.name for entry in archive), release_archive.members(release_archive.MACOS))
            self.assertEqual({(entry.uname, entry.uid) for entry in archive}, {("", 0)})
            self.assertEqual(archive.getmember(f"{BASE}/clio").mode, 0o755)
        with self.assertRaises(ValueError):
            release_archive.pack(self.tree, release_archive.MACOS, "9.9.8")

    def test_only_the_macos_release_layout_passes(self) -> None:
        self.assertEqual(release_archive.problems(self.archive(), self.tree), [])
        for bad in (
            {"binary": b"\x7fELF" + b"\x00" * 28},
            {"changed": {f"{BASE}/LICENSE": b"other\n"}},
            {"changed": {f"{BASE}/extra": b""}},
            {"link": True},
        ):
            self.assertTrue(release_archive.problems(self.archive(**bad), self.tree), bad)

    def drafted(self) -> tuple[str, bytes]:
        """The approval line and the bytes of a good archive that only a draft holds."""
        path = self.archive()
        line, data = release_archive.approval(TAG, path), path.read_bytes()
        path.unlink()
        return line, data

    def take(self, reviews: list[dict], draft: bytes = b"") -> tuple[list[tuple], str]:
        """Run `take` with `draft` on the draft release; return the gh calls and what reached GITHUB_ENV."""
        calls = []
        environment = self.tree / "github-env"
        environment.write_text("", encoding="utf-8")

        def gh(*arguments: str) -> str:
            calls.append(arguments)
            if arguments[:2] == ("release", "download"):
                (self.tree / "dist" / f"{BASE}.tar.gz").write_bytes(draft)
                return ""
            return json.dumps(reviews)

        names = {"GITHUB_REPOSITORY": "o/r", "GITHUB_RUN_ID": "7", "GITHUB_ENV": str(environment)}
        with mock.patch.object(release_archive, "gh", gh), mock.patch.dict(os.environ, names), contextlib.redirect_stdout(io.StringIO()):
            release_archive.take(self.tree, TAG)
        return calls, environment.read_text(encoding="utf-8")

    def test_an_archive_github_built_is_left_alone(self) -> None:
        self.archive()
        self.assertEqual(self.take([]), ([], ""))

    def test_a_draft_archive_passes_only_with_the_reviewed_hash(self) -> None:
        archive = self.archive()
        line = release_archive.approval(TAG, archive)
        data = archive.read_bytes()
        for reviews, passes in (
            ([review(f"ok\n{line}")], True),
            ([review("ok"), review(None)], False),
            ([review(line, state="rejected")], False),
            ([review(line, environment="other")], False),
            ([review(line.replace(TAG, "v9.9.8"))], False),
        ):
            self.assertEqual(release_archive.approved(line, reviews), passes, reviews)
        archive.write_bytes(data + b"\x00")
        self.assertTrue(release_archive.refusals(archive, TAG, [review(line)], self.tree))

    def test_take_stops_on_an_unapproved_draft_and_reports_an_approved_one(self) -> None:
        line, data = self.drafted()
        with self.assertRaises(ValueError) as refused:
            self.take([review("looks good")], data)
        self.assertNotIn(line.split()[1], str(refused.exception))
        self.assertEqual((self.tree / "github-env").read_text(encoding="utf-8"), "")
        (self.tree / "dist" / f"{BASE}.tar.gz").unlink()
        calls, environment = self.take([review(line)], data)
        self.assertEqual(environment, "MACOS_LOCAL=true\n")
        self.assertIn(("api", "repos/o/r/actions/runs/7/approvals"), calls)


class Drafts(unittest.TestCase):
    def test_only_the_draft_that_carried_the_archive_is_removed(self) -> None:
        title = release_archive.draft_title(TAG)
        releases = [{"id": 1, "draft": True, "name": title}, {"id": 2, "draft": False, "name": title}, {"id": 3, "draft": True, "name": TAG}]
        calls = []

        def gh(*arguments: str) -> str:
            calls.append(arguments)
            return json.dumps(releases)

        with mock.patch.object(release_archive, "gh", gh), mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r"}):
            release_archive.drop_draft(TAG)
        self.assertEqual(calls[1:], [("api", "-X", "DELETE", "repos/o/r/releases/1")])

    def test_a_failed_removal_only_warns(self) -> None:
        failure = subprocess.CalledProcessError(1, "gh")
        with mock.patch.object(release_archive, "gh", side_effect=failure), mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r"}):
            with contextlib.redirect_stdout(io.StringIO()) as out:
                release_archive.drop_draft(TAG)
        self.assertIn("::warning::", out.getvalue())


class Script(unittest.TestCase):
    """`release_macos.py` with the build and every command replaced."""

    def script(self, argv: list[str], attempts: tuple[str, ...] = (), workflow: str = WORKFLOW, releases: tuple[dict, ...] = (), status: str = "completed") -> tuple[int, list[tuple], str]:
        calls = []
        found = {"id": 7, "head_branch": TAG, "run_attempt": len(attempts), "status": status, "html_url": "https://example.test/runs/7"}

        def run(*command: str, **_options: object) -> str:
            calls.append(command)
            if command[:2] == ("git", "rev-parse"):
                return "abc\n"
            if command[:2] == ("git", "show"):
                return workflow
            if command[:2] != ("gh", "api"):
                return ""
            path = command[2]
            if "/workflows/release.yml/runs" in path:
                return json.dumps({"workflow_runs": [found]})
            attempt = re.search(r"/attempts/(\d+)/jobs", path)
            if attempt:
                return json.dumps({"jobs": [{"name": release_macos.JOB, "conclusion": attempts[int(attempt.group(1)) - 1]}]})
            return json.dumps(releases)

        with tempfile.TemporaryDirectory() as directory:
            archive = Path(directory) / f"{BASE}.tar.gz"
            archive.write_bytes(b"built")
            with mock.patch.object(release_macos, "run", run), mock.patch.object(release_macos, "build", return_value=archive):
                with mock.patch.object(release_macos.platform, "system", return_value="Darwin"), mock.patch.object(release_macos.platform, "machine", return_value="arm64"):
                    with contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(out):
                        code = release_macos.main(argv)
        return code, calls, out.getvalue()

    def writes(self, calls: list[tuple]) -> list[tuple]:
        return [command for command in calls if command[0] == "gh" and command[1] != "api"]

    def test_a_dry_run_asks_github_nothing(self) -> None:
        code, calls, out = self.script(["origin/master"])
        self.assertEqual((code, [command for command in calls if command[0] == "gh"]), (0, []))
        self.assertIn("nothing uploaded", out)

    def test_attach_uploads_and_reruns_after_two_attempts(self) -> None:
        code, calls, out = self.script(["--attach", TAG], ("cancelled", "cancelled"))
        self.assertEqual(code, 0, out)
        self.assertEqual([command[1:3] for command in self.writes(calls)], [("release", "create"), ("release", "upload"), ("run", "rerun")])
        self.assertIn(f"{TAG} ", out.split("review comment:")[1])

    def test_attach_reuses_its_own_draft_after_a_later_attempt(self) -> None:
        draft = {"tag_name": TAG, "draft": True, "name": release_archive.draft_title(TAG)}
        code, calls, out = self.script(["--attach", TAG], ("failure", "cancelled", "success"), releases=(draft,))
        self.assertEqual(code, 0, out)
        self.assertEqual([command[1:3] for command in self.writes(calls)], [("release", "upload"), ("run", "rerun")])

    def test_attach_uploads_nothing_when_github_may_still_build(self) -> None:
        published = {"tag_name": TAG, "draft": False, "name": TAG}
        for reason, options in (
            ("1 of 2 attempts", {"attempts": ("cancelled",)}),
            ("GitHub built", {"attempts": ("failure", "success")}),
            ("not finished", {"attempts": ("cancelled", "cancelled"), "status": "queued"}),
            ("already has a release", {"attempts": ("cancelled", "cancelled"), "releases": (published,)}),
            ("cannot take an attached archive", {"attempts": ("cancelled", "cancelled"), "workflow": "name: Release\n"}),
        ):
            code, calls, out = self.script(["--attach", TAG], **options)
            self.assertEqual((code, self.writes(calls)), (1, []), reason)
            self.assertIn(reason, out)


class Build(unittest.TestCase):
    def test_no_setting_of_the_caller_reaches_the_build(self) -> None:
        with mock.patch.dict(os.environ, {"RUSTFLAGS": "-C target-cpu=native", "CARGO_BUILD_JOBS": "3"}):
            env = release_macos.build_environment(Path("/work"))
        self.assertNotIn("target-cpu", env["RUSTFLAGS"])
        self.assertIn("--remap-path-prefix=/work=", env["RUSTFLAGS"])
        self.assertEqual((env["CARGO_BUILD_JOBS"], env["CARGO_HOME"]), ("3", "/work/cargo-home"))

    def test_a_binary_that_cannot_ship_is_refused(self) -> None:
        def problems(library: str, minimum: str, data: bytes) -> list[str]:
            def run(*command: str, **_options: object) -> str:
                return {"-L": f"clio:\n\t{library} (current version 1.0.0)\n", "-l": f"  minos {minimum}\n"}.get(command[1], "")

            with tempfile.TemporaryDirectory() as directory, mock.patch.object(release_macos, "run", run):
                binary = Path(directory) / "clio"
                binary.write_bytes(data)
                return release_macos.binary_problems(binary, ["/Users/someone"])

        self.assertEqual(problems("/usr/lib/libSystem.B.dylib", "11.0", b"clean"), [])
        self.assertIn("links", problems("/opt/homebrew/lib/libz.dylib", "11.0", b"clean")[0])
        self.assertIn("needs macOS", problems("/usr/lib/libSystem.B.dylib", "27.0", b"clean")[0])
        self.assertIn("holds the path", problems("/usr/lib/libSystem.B.dylib", "11.0", b"at /Users/someone/x")[0])


class Notes(unittest.TestCase):
    def notes(self, changelog: str, local: bool) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "CHANGELOG.md").write_text(changelog, encoding="utf-8")
            env = dict(os.environ, GITHUB_REF_NAME=TAG, GITHUB_REPOSITORY="o/r", MACOS_LOCAL="true" if local else "")
            done = subprocess.run(["bash", str(SCRIPTS / "release_notes.sh")], cwd=directory, env=env, capture_output=True, text=True, timeout=60)
            written = Path(directory) / "release-notes.md"
            return done.returncode, written.read_text(encoding="utf-8") if written.exists() else ""

    def test_the_notes_say_where_a_local_binary_was_built(self) -> None:
        short = "## [9.9.9] - 2026-01-01\n\n- one change\n\n## [9.9.8]\n\n- an older change\n"
        long = "## [9.9.9]\n\n### Fixed\n\n" + "- a change\n" * 12000
        for changelog in (short, long):
            code, text = self.notes(changelog, local=True)
            self.assertEqual(code, 0)
            self.assertIn("built on a Mac", text)
            self.assertNotIn("older change", text)
            self.assertNotIn("built on a Mac", self.notes(changelog, local=False)[1])

    def test_a_version_without_entries_is_refused(self) -> None:
        self.assertEqual(self.notes("## [9.9.9]\n\n### Fixed\n", local=False), (1, ""))


if __name__ == "__main__":
    unittest.main()
