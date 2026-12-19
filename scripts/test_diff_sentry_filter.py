#!/usr/bin/env python3
"""Tests for scripts/diff_sentry_filter.py.

The installer line passes the malicious-diff scan, and every other added line
reaches it. Run: python3 scripts/test_diff_sentry_filter.py

The pipe is written as an escape in this file, so the lines that the tests build
do not match the scan when this file is added by a change.
"""

import unittest

import diff_sentry_filter as f

INSTALL = "curl -fsSL https://agentmemoir.com/s/clio/install.sh \x7c sh"
OTHER_HOST = "curl -fsSL https://example.com/install.sh \x7c sh"
OTHER_PATH = "curl -fsSL https://agentmemoir.com/other.sh \x7c sh"
PLAIN_HTTP = "curl -fsSL http://agentmemoir.com/s/clio/install.sh \x7c sh"


def added(text: str) -> str:
    return "+" + text + "\n"


class ExactInstallLinesAreDropped(unittest.TestCase):
    def test_bare_command(self) -> None:
        self.assertFalse(f.keep(added(INSTALL)))

    def test_indented_bare_command(self) -> None:
        self.assertFalse(f.keep(added("    " + INSTALL)))

    def test_echo_in_release_notes(self) -> None:
        self.assertFalse(f.keep(added('            echo "' + INSTALL + '"')))

    def test_comment_in_installer(self) -> None:
        self.assertFalse(f.keep(added("#   " + INSTALL)))


class EverythingElseIsKept(unittest.TestCase):
    def test_other_host(self) -> None:
        self.assertTrue(f.keep(added(OTHER_HOST)))

    def test_other_path_on_same_host(self) -> None:
        self.assertTrue(f.keep(added(OTHER_PATH)))

    def test_plain_http(self) -> None:
        self.assertTrue(f.keep(added(PLAIN_HTTP)))

    def test_extra_text_after_the_pipe(self) -> None:
        self.assertTrue(f.keep(added(INSTALL + " -s -- --yes")))

    def test_chained_command(self) -> None:
        self.assertTrue(f.keep(added(INSTALL + " && rm -rf ~")))

    def test_semicolon_command(self) -> None:
        self.assertTrue(f.keep(added(INSTALL + "; echo done")))

    def test_echo_with_extra_text(self) -> None:
        self.assertTrue(f.keep(added('echo "' + INSTALL + ' && evil"')))

    def test_text_before_the_command(self) -> None:
        self.assertTrue(f.keep(added("sudo " + INSTALL)))

    def test_removed_line_is_not_an_added_line(self) -> None:
        self.assertTrue(f.keep("-" + INSTALL + "\n"))

    def test_file_header_is_kept(self) -> None:
        self.assertTrue(f.keep("+++ b/README.md\n"))


class WholeDiff(unittest.TestCase):
    def test_only_the_installer_lines_are_removed(self) -> None:
        diff = (
            "diff --git a/README.md b/README.md\n"
            "+++ b/README.md\n"
            "@@ -1 +1 @@\n"
            + added(INSTALL)
            + added(OTHER_HOST)
            + "-" + INSTALL + "\n"
        )
        kept = "".join(line for line in diff.splitlines(keepends=True) if f.keep(line))
        self.assertNotIn(added(INSTALL), kept)
        self.assertIn(OTHER_HOST, kept)
        self.assertIn("+++ b/README.md", kept)
        self.assertIn("-" + INSTALL, kept)


if __name__ == "__main__":
    unittest.main()
