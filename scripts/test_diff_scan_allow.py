#!/usr/bin/env python3
"""Tests for scripts/diff_scan_allow.py.

Each test writes the scan inputs to a temporary directory and runs the same
main() that the First Defence workflow runs. Run: python3 scripts/test_diff_scan_allow.py

The comment bodies spell the allow command as plain text, so this file adds
no finding to the malicious-diff scan.
"""

import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import diff_scan_allow as f

OWNERS = "# Policy files\n/deny.toml                 @heyaibi\n/.github/CODEOWNERS    @heyaibi\n"
PUSHED = "2026-12-20T19:00:00Z"
EARLIER = "2026-12-20T18:50:00Z"
LATER = "2026-12-20T19:10:00Z"
HEAD = "3eec0301a5b6c7d8e9f00112233445566778899a"
EARLIER_HEAD = "481f87d0a5b6c7d8e9f00112233445566778899b"
ALLOW_TAMPER = f"/diff-scan allow codeowners-tamper {HEAD} reviewed the CODEOWNERS change"
TAMPER = {
    "rule": "codeowners-tamper",
    "severity": "high",
    "location": "CODEOWNERS",
    "title": "reassigns code ownership (CODEOWNERS)",
}
OTHER = {"rule": "curl-pipe-shell", "severity": "high", "location": "README.md", "title": "pipes a download into a shell"}


def comment(body, login="heyaibi", created=LATER, updated=None, kind="User"):
    return {
        "user": {"login": login, "type": kind},
        "body": body,
        "created_at": created,
        "updated_at": updated or created,
    }


def run(comments, hits=(TAMPER,), owners=OWNERS, runs=PUSHED + "\n", fail_on="high", head=HEAD):
    """Returns the exit code and the printed report of one run of main()."""
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        (base / "scan.json").write_text(json.dumps({"hits": list(hits)}), encoding="utf-8")
        (base / "owners").write_text(owners, encoding="utf-8")
        (base / "comments.json").write_text(json.dumps(comments), encoding="utf-8")
        (base / "runs.txt").write_text(runs, encoding="utf-8")
        argv = [
            "--findings", str(base / "scan.json"),
            "--codeowners", str(base / "owners"),
            "--comments", str(base / "comments.json"),
            "--runs", str(base / "runs.txt"),
            "--fail-on", fail_on,
        ]
        out = io.StringIO()
        with contextlib.redirect_stdout(out), mock.patch.dict("os.environ", {"PR_HEAD_SHA": head}):
            code = f.main(argv)
    return code, out.getvalue()


class CodeOwnerAllows(unittest.TestCase):
    def test_owner_comment_allows_the_named_rule(self):
        code, out = run([comment(ALLOW_TAMPER)])
        self.assertEqual(code, 0)
        self.assertIn("PASS", out)

    def test_allowed_finding_is_still_printed(self):
        code, out = run([comment(ALLOW_TAMPER)])
        self.assertIn("codeowners-tamper (CODEOWNERS)", out)
        self.assertIn("[allowed by heyaibi]", out)

    def test_owner_login_is_case_insensitive(self):
        code, _ = run([comment(ALLOW_TAMPER, login="HeyAIBI")])
        self.assertEqual(code, 0)

    def test_team_handle_is_not_an_owner_login(self):
        self.assertEqual(f.codeowners("/deny.toml @acme/security\n"), set())

    def test_commented_and_inline_owners_are_read_correctly(self):
        text = "# @ghost\n/a.rs @one # @two\n/b.rs @three\n"
        self.assertEqual(f.codeowners(text), {"one", "three"})


class NonOwnersAreIgnored(unittest.TestCase):
    def test_non_owner_comment_does_not_allow(self):
        code, out = run([comment(ALLOW_TAMPER, login="someone")])
        self.assertEqual(code, 1)
        self.assertNotIn("allowed by", out)

    def test_bot_comment_does_not_allow(self):
        code, _ = run([comment(ALLOW_TAMPER, login="heyaibi", kind="Bot")])
        self.assertEqual(code, 1)

    def test_bot_suffix_login_does_not_allow(self):
        code, _ = run([comment(ALLOW_TAMPER, login="github-actions[bot]")], owners="/x @github-actions[bot]\n")
        self.assertEqual(code, 1)

    def test_codeowners_added_by_the_pull_request_do_not_count(self):
        # The pull request adds newcomer to its own CODEOWNERS. Only the base
        # branch's file is passed to the script, and it does not name newcomer.
        base_owners = OWNERS
        code, out = run([comment(ALLOW_TAMPER, login="newcomer")], owners=base_owners)
        self.assertEqual(code, 1)
        self.assertNotIn("allowed by", out)


class StaleAndEditedAreIgnored(unittest.TestCase):
    def test_comment_before_the_head_push_is_stale(self):
        code, _ = run([comment(ALLOW_TAMPER, created=EARLIER)])
        self.assertEqual(code, 1)

    def test_comment_at_the_push_time_is_stale(self):
        code, _ = run([comment(ALLOW_TAMPER, created=PUSHED)])
        self.assertEqual(code, 1)

    def test_edited_comment_is_ignored(self):
        code, _ = run([comment(ALLOW_TAMPER, updated="2026-12-20T19:20:00Z")])
        self.assertEqual(code, 1)

    def test_a_new_run_of_the_same_commit_voids_earlier_comments(self):
        # The head commit ran at PUSHED, was replaced by other code that the owner
        # allowed at LATER, and was pushed again at 19:30. The comment judged the
        # other code, so it must not allow this commit. A re-run of a job keeps
        # the created_at of its run, so it adds no time here.
        code, _ = run([comment(ALLOW_TAMPER)], runs="2026-12-20T19:30:00Z\n" + PUSHED + "\n")
        self.assertEqual(code, 1)

    def test_a_comment_after_every_run_of_the_commit_allows(self):
        code, _ = run([comment(ALLOW_TAMPER, created="2026-12-20T19:40:00Z")], runs="2026-12-20T19:30:00Z\n" + PUSHED + "\n")
        self.assertEqual(code, 0)

    def test_no_run_time_means_no_allowance(self):
        code, _ = run([comment(ALLOW_TAMPER)], runs="")
        self.assertEqual(code, 1)

    def test_push_event_with_no_comments_allows_nothing(self):
        code, _ = run([], runs="", head="")
        self.assertEqual(code, 1)


class BoundToTheHeadCommit(unittest.TestCase):
    def test_comment_naming_an_earlier_commit_does_not_allow_the_head(self):
        # The owner read the scan log of EARLIER_HEAD; HEAD was pushed before the
        # comment was posted, so its run is older than the comment. The comment
        # judged other code and must not allow HEAD (#1092).
        body = f"/diff-scan allow codeowners-tamper {EARLIER_HEAD} reviewed the CODEOWNERS change"
        code, out = run([comment(body)])
        self.assertEqual(code, 1)
        self.assertNotIn("allowed by", out)

    def test_comment_without_a_commit_does_not_allow(self):
        code, _ = run([comment("/diff-scan allow codeowners-tamper reviewed the CODEOWNERS change")])
        self.assertEqual(code, 1)

    def test_a_short_prefix_of_the_head_does_not_allow(self):
        code, _ = run([comment(f"/diff-scan allow codeowners-tamper {HEAD[:12]} reviewed it")])
        self.assertEqual(code, 1)

    def test_upper_case_head_allows(self):
        code, _ = run([comment(f"/diff-scan allow codeowners-tamper {HEAD.upper()} reviewed it")])
        self.assertEqual(code, 0)

    def test_no_head_commit_allows_nothing(self):
        code, _ = run([comment(ALLOW_TAMPER)], head="")
        self.assertEqual(code, 1)

    def test_failure_prints_the_command_with_the_head_commit(self):
        code, out = run([])
        self.assertEqual(code, 1)
        self.assertIn(f"/diff-scan allow <rule-id> {HEAD} <reason>", out)


class CommandShapeIsChecked(unittest.TestCase):
    def test_wrong_rule_is_ignored(self):
        code, _ = run([comment(f"/diff-scan allow curl-pipe-shell {HEAD} reviewed")])
        self.assertEqual(code, 1)

    def test_one_rule_does_not_allow_another(self):
        code, out = run([comment(ALLOW_TAMPER)], hits=(TAMPER, OTHER))
        self.assertEqual(code, 1)
        self.assertIn("curl-pipe-shell (README.md)", out)

    def test_all_is_not_a_rule(self):
        code, _ = run([comment(f"/diff-scan allow all {HEAD} because the tree is fine")])
        self.assertEqual(code, 1)

    def test_reason_is_required(self):
        code, _ = run([comment(f"/diff-scan allow codeowners-tamper {HEAD}")])
        self.assertEqual(code, 1)
        code, _ = run([comment(f"/diff-scan allow codeowners-tamper {HEAD}    ")])
        self.assertEqual(code, 1)

    def test_quoted_line_is_not_a_command(self):
        code, _ = run([comment("> " + ALLOW_TAMPER)])
        self.assertEqual(code, 1)

    def test_command_on_a_later_line_counts(self):
        code, _ = run([comment("thanks for the check\n" + ALLOW_TAMPER)])
        self.assertEqual(code, 0)

    def test_reason_is_data_and_never_run(self):
        code, _ = run([comment(f"/diff-scan allow codeowners-tamper {HEAD} $(touch x) && rm -rf ~")])
        self.assertEqual(code, 0)


class ThresholdAndInputs(unittest.TestCase):
    def test_findings_below_the_threshold_do_not_fail(self):
        medium = dict(TAMPER, severity="medium")
        code, _ = run([], hits=(medium,))
        self.assertEqual(code, 0)

    def test_every_comment_page_is_read(self):
        text = json.dumps([comment(ALLOW_TAMPER)]) + json.dumps([comment("hello")])
        self.assertEqual(len(f.comment_list(text)), 2)

    def test_unreadable_input_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            missing = str(Path(tmp) / "missing.json")
            code = f.main(["--findings", missing, "--codeowners", missing, "--comments", missing, "--runs", missing])
        self.assertEqual(code, 2)


if __name__ == "__main__":
    unittest.main()
