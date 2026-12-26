#!/usr/bin/env python3
"""Self-test for the ownership and selection half of scripts/quick.py.

Split out of quick_selftest.py to keep each file under the 450-line limit. Every
case uses a fixture: a fake lookup, or a throwaway crate in a temporary directory.

    python3 scripts/quick_selftest_ownership.py
"""

from __future__ import annotations

import contextlib
import io
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import integration_targets  # noqa: E402
import owned_accept  # noqa: E402
import owned_scanner  # noqa: E402
import owned_tests as owned  # noqa: E402
import quick  # noqa: E402
import scoped_runner as runner  # noqa: E402
from quick_terms import Term  # noqa: E402


def fake_lookup(table: dict[str, owned.OwnedSelection]):
    def lookup(rel: str) -> owned.OwnedSelection:
        if rel not in table:
            raise owned.ResolutionError(f"{rel} is not reachable from any crate root")
        return table[rel]

    return lookup


class SelectionTests(unittest.TestCase):
    def test_each_file_selects_only_the_test_modules_it_declares(self) -> None:
        lookup = fake_lookup(
            {
                "crates/c/src/lib.rs": owned.OwnedSelection("crates/c/src/lib.rs", None, ["tests"]),
                "crates/c/src/p.rs": owned.OwnedSelection("crates/c/src/p.rs", None, ["p::tests"]),
                "crates/c/src/q.rs": owned.OwnedSelection("crates/c/src/q.rs", None, []),
                "crates/c/tests/t.rs": owned.OwnedSelection("crates/c/tests/t.rs", "t", [""]),
            }
        )
        cases = {
            "crates/c/src/lib.rs": Term("c", modules=("tests",)),
            "crates/c/src/p.rs": Term("c", modules=("p::tests",)),
            "crates/c/tests/t.rs": Term("c", binary="t"),
        }
        for rel, expected in cases.items():
            self.assertEqual(quick.term_for(rel, "c", lookup)[0], expected, rel)
        for rel in ("crates/c/src/q.rs", "crates/c/src/new.rs"):
            term, note = quick.term_for(rel, "c", lookup)
            self.assertIsNone(term, rel)
            self.assertTrue(note.startswith(f"no test selected: {rel} owns no test module"), note)
        helper = "crates/c/tests/common/mod.rs"
        term, note = quick.term_for(helper, "c", fake_lookup({helper: owned.OwnedSelection(helper, None, [])}))
        self.assertIsNone(term)
        self.assertEqual(note, f"no test selected: {helper} is a test file with no test of its own")

    def test_a_file_that_owns_no_test_module_never_widens_the_selection(self) -> None:
        packages = [{"name": "c", "dir": "crates/c", "deps": set(), "targets": []}]
        lookup = fake_lookup(
            {
                "crates/c/src/p.rs": owned.OwnedSelection("crates/c/src/p.rs", None, ["p::tests"]),
                "crates/c/src/q.rs": owned.OwnedSelection("crates/c/src/q.rs", None, []),
            }
        )
        found = quick.select(["crates/c/src/p.rs", "crates/c/src/q.rs"], packages, lookup)
        self.assertEqual(found.terms, [Term("c", modules=("p::tests",))])
        self.assertIn("no test selected: crates/c/src/q.rs owns no test module", found.notes)
        self.assertEqual(quick.select(["crates/c/src/q.rs"], packages, lookup).terms, [])

    def test_merging_unites_modules_and_a_wide_term_absorbs_the_rest(self) -> None:
        merged = quick.merge([Term("p", modules=("a",)), Term("p", modules=("b",)), Term("q")])
        self.assertEqual(merged, [Term("p", modules=("a", "b")), Term("q")])
        absorbed = quick.merge([Term("p", modules=("a",)), Term("p", reason="why"), Term("p", binary="t")])
        self.assertEqual(absorbed, [Term("p", reason="why")])

    def test_a_clio_mcp_change_selects_the_golden_help_test_it_reaches(self) -> None:
        packages = [
            {
                "name": "clio",
                "dir": "crates/clio",
                "deps": set(),
                "targets": ["clio"],
                "tests": ["golden_repeatability_test"],
            },
            {"name": "clio-mcp", "dir": "crates/clio-mcp", "deps": set(), "targets": [], "tests": []},
        ]
        rel = "crates/clio-mcp/src/schema_read_defs.rs"
        lookup = fake_lookup({rel: owned.OwnedSelection(rel, None, ["schema_read_defs::schema_read_defs_tests"])})
        found = quick.select([rel], packages, lookup)
        self.assertIn(Term("clio", binary="golden_repeatability_test"), found.terms)
        self.assertEqual(sorted({term.package for term in found.terms}), ["clio", "clio-mcp"])
        self.assertIn("golden_repeatability_test", quick.target_flags(found.terms, packages))
        self.assertIn(f"{rel} -> clio: test target golden_repeatability_test", " ".join(found.notes))
        other = "crates/clio-mcp/tests/integration.rs"
        untouched = quick.select(
            [other], packages, fake_lookup({other: owned.OwnedSelection(other, "integration", [""])})
        )
        self.assertEqual(sorted({term.package for term in untouched.terms}), ["clio-mcp"])

    def test_a_file_no_package_owns_fails_closed(self) -> None:
        packages = [{"name": "c", "dir": "crates/c", "deps": set(), "targets": []}]
        with self.assertRaises(runner.RunError):
            quick.select(["elsewhere/x.rs"], packages, fake_lookup({}))


class AcceptanceScopeTests(unittest.TestCase):
    def test_only_release_note_paths_skip_the_runner_lookup(self) -> None:
        self.assertFalse(owned_accept._needs_runner(("CHANGELOG.md",)))
        self.assertFalse(owned_accept._needs_runner(("changelog.d/issue.md",)))
        self.assertFalse(
            owned_accept._needs_runner(("CHANGELOG.md", "changelog.d/issue.md"))
        )

    def test_rust_config_script_and_workflow_changes_run_the_lookup(self) -> None:
        for path in (
            "crates/clio/src/lib.rs",
            "Cargo.toml",
            ".config/nextest.toml",
            "scripts/owned_tests.py",
            ".github/workflows/ci.yml",
        ):
            with self.subTest(path=path):
                self.assertTrue(owned_accept._needs_runner((path,)))

    def test_mixed_unknown_and_empty_diffs_run_the_lookup(self) -> None:
        self.assertTrue(
            owned_accept._needs_runner(("CHANGELOG.md", "crates/clio/src/lib.rs"))
        )
        self.assertTrue(owned_accept._needs_runner(None))
        self.assertTrue(owned_accept._needs_runner(()))

    def test_git_event_skips_changelog_only_and_runs_mixed_diff(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw).resolve()

            def git(*args: str) -> str:
                proc = subprocess.run(
                    ["git", "-C", str(root), *args],
                    check=True,
                    capture_output=True,
                    text=True,
                )
                return proc.stdout.strip()

            git("init", "--quiet")
            git("config", "user.name", "Owned acceptance test")
            git("config", "user.email", "owned-acceptance@example.com")
            git("config", "commit.gpgsign", "false")
            changelog = root / "CHANGELOG.md"
            changelog.write_text("Release history\n", encoding="utf-8")
            git("add", "CHANGELOG.md")
            git("commit", "--quiet", "-m", "base")
            base_sha = git("rev-parse", "HEAD")

            note = root / "changelog.d" / "issue.md"
            note.parent.mkdir()
            note.write_text("Fixed release-note lookup cost.\n", encoding="utf-8")
            git("add", "changelog.d/issue.md")
            git("commit", "--quiet", "-m", "changelog only")
            changelog_head = git("rev-parse", "HEAD")

            event_path = root / "event.json"
            event_path.write_text(
                json.dumps({"pull_request": {"base": {"sha": base_sha}}}),
                encoding="utf-8",
            )
            env = {
                "GITHUB_EVENT_PATH": str(event_path),
                "GITHUB_EVENT_NAME": "pull_request",
                "GITHUB_SHA": changelog_head,
            }
            skipped_output = io.StringIO()
            with mock.patch.object(owned_accept, "ROOT", root), mock.patch.dict(
                owned_accept.os.environ, env, clear=True
            ), mock.patch.object(
                owned_accept,
                "runner_test_modules",
                side_effect=AssertionError("changelog-only diff ran the lookup"),
            ):
                self.assertEqual(
                    owned_accept._ci_changed_paths(), ("changelog.d/issue.md",)
                )
                with contextlib.redirect_stdout(skipped_output):
                    self.assertEqual(owned_accept.accept_against_runner(), 0)
            self.assertIn(
                "acceptance: skipped (release notes only)", skipped_output.getvalue()
            )

            rust_source = root / "crates" / "clio" / "src" / "lib.rs"
            rust_source.parent.mkdir(parents=True)
            rust_source.write_text("// Rust change\n", encoding="utf-8")
            git("add", "crates/clio/src/lib.rs")
            git("commit", "--quiet", "-m", "mixed change")
            mixed_head = git("rev-parse", "HEAD")
            env["GITHUB_SHA"] = mixed_head
            mixed_output = io.StringIO()
            with mock.patch.object(owned_accept, "ROOT", root), mock.patch.dict(
                owned_accept.os.environ, env, clear=True
            ), mock.patch.object(
                owned_accept, "runner_test_modules", return_value=({}, {})
            ) as lookup, mock.patch.object(
                owned_accept, "workspace_crates", return_value={}
            ), mock.patch.object(owned_accept, "declared_targets", return_value={}):
                self.assertEqual(
                    owned_accept._ci_changed_paths(),
                    ("changelog.d/issue.md", "crates/clio/src/lib.rs"),
                )
                with contextlib.redirect_stdout(mixed_output):
                    self.assertEqual(owned_accept.accept_against_runner(), 0)
                lookup.assert_called_once_with()
            self.assertNotIn(
                "acceptance: skipped (release notes only)", mixed_output.getvalue()
            )

    def test_missing_ci_event_keeps_the_full_lookup(self) -> None:
        with mock.patch.dict(owned_accept.os.environ, {}, clear=True):
            paths = owned_accept._ci_changed_paths()

        self.assertIsNone(paths)
        self.assertTrue(owned_accept._needs_runner(paths))

    def test_malformed_ci_event_keeps_the_full_lookup(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            event_path = Path(raw) / "event.json"
            event_path.write_text("not-json", encoding="utf-8")
            with mock.patch.dict(
                owned_accept.os.environ,
                {
                    "GITHUB_EVENT_PATH": str(event_path),
                    "GITHUB_EVENT_NAME": "pull_request",
                    "GITHUB_SHA": "a" * 40,
                },
                clear=True,
            ):
                paths = owned_accept._ci_changed_paths()

        self.assertIsNone(paths)
        self.assertTrue(owned_accept._needs_runner(paths))

    def test_git_diff_failure_keeps_the_full_lookup(self) -> None:
        base_sha = "a" * 40
        with tempfile.TemporaryDirectory() as raw:
            event_path = Path(raw) / "event.json"
            event_path.write_text(
                f'{{"pull_request":{{"base":{{"sha":"{base_sha}"}}}}}}',
                encoding="utf-8",
            )
            with mock.patch.dict(
                owned_accept.os.environ,
                {
                    "GITHUB_EVENT_PATH": str(event_path),
                    "GITHUB_EVENT_NAME": "pull_request",
                    "GITHUB_SHA": "b" * 40,
                },
                clear=True,
            ), mock.patch.object(
                owned_accept.subprocess,
                "run",
                return_value=mock.Mock(returncode=1, stdout=b""),
            ):
                paths = owned_accept._ci_changed_paths()

        self.assertIsNone(paths)
        self.assertTrue(owned_accept._needs_runner(paths))

    def test_ci_diff_disables_rename_detection(self) -> None:
        base_sha = "a" * 40
        head_sha = "b" * 40
        with tempfile.TemporaryDirectory() as raw:
            event_path = Path(raw) / "event.json"
            event_path.write_text(
                f'{{"pull_request":{{"base":{{"sha":"{base_sha}"}}}}}}',
                encoding="utf-8",
            )
            with mock.patch.dict(
                owned_accept.os.environ,
                {
                    "GITHUB_EVENT_PATH": str(event_path),
                    "GITHUB_EVENT_NAME": "pull_request",
                    "GITHUB_SHA": head_sha,
                },
                clear=True,
            ), mock.patch.object(
                owned_accept.subprocess,
                "run",
                return_value=mock.Mock(
                    returncode=0,
                    stdout=b"crates/clio/src/lib.rs\0changelog.d/issue.md\0",
                ),
            ) as run:
                paths = owned_accept._ci_changed_paths()

        self.assertEqual(
            paths, ("crates/clio/src/lib.rs", "changelog.d/issue.md")
        )
        command = run.call_args.args[0]
        self.assertIn("--no-renames", command)
        self.assertIn(base_sha, command)
        self.assertIn(head_sha, command)

    def test_push_event_uses_the_before_sha(self) -> None:
        base_sha = "c" * 40
        head_sha = "d" * 40
        with tempfile.TemporaryDirectory() as raw:
            event_path = Path(raw) / "event.json"
            event_path.write_text(f'{{"before":"{base_sha}"}}', encoding="utf-8")
            with mock.patch.dict(
                owned_accept.os.environ,
                {
                    "GITHUB_EVENT_PATH": str(event_path),
                    "GITHUB_EVENT_NAME": "push",
                    "GITHUB_SHA": head_sha,
                },
                clear=True,
            ), mock.patch.object(
                owned_accept.subprocess,
                "run",
                return_value=mock.Mock(returncode=0, stdout=b"CHANGELOG.md\0"),
            ) as run:
                paths = owned_accept._ci_changed_paths()

        self.assertEqual(paths, ("CHANGELOG.md",))
        command = run.call_args.args[0]
        self.assertIn(base_sha, command)
        self.assertIn(head_sha, command)


class PathAttributeTests(unittest.TestCase):
    """The real lookup on a throwaway crate, so a `#[path]` rename is followed."""

    def test_a_path_attribute_overrides_the_name_the_file_suggests(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw).resolve()
            src = root / "crates" / "fake" / "src"
            src.mkdir(parents=True)
            (src / "lib.rs").write_text("mod foo;\nmod bar;\n")
            (src / "foo.rs").write_text(
                'pub fn f() {}\n#[cfg(test)]\n#[path = "foo_odd_tests.rs"]\nmod odd;\n'
            )
            (src / "foo_odd_tests.rs").write_text("#[test]\nfn t() {}\n")
            (src / "bar.rs").write_text("pub fn g() {}\n")
            crates = {"fake": root / "crates" / "fake"}
            owned.walk_crate.cache_clear()
            with mock.patch.object(owned, "ROOT", root), mock.patch.object(
                integration_targets, "ROOT", root
            ), mock.patch.object(owned, "workspace_crates", lambda: crates):
                by_source, _ = quick.term_for("crates/fake/src/foo.rs", "fake")
                by_test_file, _ = quick.term_for("crates/fake/src/foo_odd_tests.rs", "fake")
                owns_nothing, _ = quick.term_for("crates/fake/src/bar.rs", "fake")
            owned.walk_crate.cache_clear()
        self.assertEqual(by_source, Term("fake", modules=("foo::odd",)))
        self.assertEqual(by_test_file, Term("fake", modules=("foo::odd",)))
        self.assertIsNone(owns_nothing)


class OwnershipTests(unittest.TestCase):
    """The real lookup on a throwaway crate: a file selects only the tests it owns."""

    def test_a_crate_root_selects_only_the_test_modules_it_gates(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw).resolve()
            src = root / "crates" / "fake" / "src"
            src.mkdir(parents=True)
            # `foo` is a plain declaration, so lib.rs must not select its test.
            (src / "lib.rs").write_text(
                "mod foo;\n#[cfg(test)]\nmod gated;\n"
                "#[cfg(test)]\nmod inline_tests {\n#[test]\nfn t() {}\n}\n"
                "mod plain_inline {\n#[test]\nfn p() {}\n}\n"
            )
            (src / "foo.rs").write_text("pub fn f() {}\n#[test]\nfn own() {}\n")
            (src / "gated.rs").write_text("#[test]\nfn g() {}\n")
            crates = {"fake": root / "crates" / "fake"}
            owned.walk_crate.cache_clear()
            with mock.patch.object(owned, "ROOT", root), mock.patch.object(
                integration_targets, "ROOT", root
            ), mock.patch.object(owned, "workspace_crates", lambda: crates):
                crate_root, _ = quick.term_for("crates/fake/src/lib.rs", "fake")
                foo, _ = quick.term_for("crates/fake/src/foo.rs", "fake")
            owned.walk_crate.cache_clear()
        self.assertEqual(crate_root, Term("fake", modules=("gated", "inline_tests")))
        self.assertEqual(foo, Term("fake", modules=("foo",)))

    def test_an_integration_target_claims_every_module_that_holds_a_test(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            target = Path(raw).resolve() / "suite"
            target.mkdir()
            (target / "main.rs").write_text("mod plain;\nmod helper;\n")
            (target / "plain.rs").write_text("#[test]\nfn t() {}\n")
            (target / "helper.rs").write_text("pub fn h() {}\n")
            modules = integration_targets.modules_in_target(target / "main.rs")
        self.assertEqual(modules, ["plain"])

    def test_a_test_gate_with_an_operating_system_is_a_test_gate(self) -> None:
        self.assertTrue(owned_scanner._is_gated('cfg(all(test, target_os = "linux"))'))
        self.assertFalse(owned_scanner._is_gated("cfg(not(test))"))
        self.assertTrue(owned_scanner._is_gated('cfg(all(feature = "x", test))'))
        self.assertFalse(owned_scanner._is_gated("cfg(all(unix, not(test)))"))
        self.assertFalse(owned_scanner._is_gated('cfg(all(feature = "test"))'))

    def test_a_raw_string_is_one_literal_in_every_form(self) -> None:
        # A raw string has no escapes and may hold comment markers or quotes. Before
        # the fix, a backslash before its closing quote, or a quote inside a hashed
        # literal, ended it early: a comment after it was kept, and text inside it
        # was read as a comment. The single-hash form was already right.
        cases = (
            ('const P: &str = r"C:\\";\n// mod gone;\nmod kept;\n', ["mod kept;"], ["mod gone;"]),
            ('const P: &str = br"C:\\";\n// mod gone;\nmod kept;\n', ["mod kept;"], ["mod gone;"]),
            ('const P: &str = cr"C:\\";\n// mod gone;\nmod kept;\n', ["mod kept;"], ["mod gone;"]),
            ('const S: &str = r##"a "# // b"##; mod kept;\n', ['r##"a "# // b"##; mod kept;'], []),
            ('const S: &str = r##"a "# /* b"##;\nmod kept;\n/* real */\n', ['r##"a "# /* b"##;', "mod kept;"], []),
            ('const S: &str = r#"a "b // c"#; mod kept;\n', ['r#"a "b // c"#; mod kept;'], []),
            ('// r##" opens nothing\nmod kept;\n', ["mod kept;"], ['r##"']),
            ('pub mod r#type;\n// mod gone;\nmod kept;\n', ["pub mod r#type;", "mod kept;"], ["mod gone;"]),
        )
        for source, keep, drop in cases:
            out = owned_scanner.strip_comments(source)
            with self.subTest(source=source):
                for text in keep:
                    self.assertIn(text, out)
                for text in drop:
                    self.assertNotIn(text, out)


if __name__ == "__main__":
    unittest.main()
