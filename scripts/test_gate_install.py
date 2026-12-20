#!/usr/bin/env python3
"""Tests for scripts/gate-install.sh: the shim it links and the verdict it gives.

The shared helpers live in scripts/gate_install_support.py, which says what the installer checks, why these tests exist, and how to run this suite. The cases that ask a shell which profile to read live in scripts/test_gate_install_profiles.py.
"""

from __future__ import annotations

import os
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from gate_install_support import (  # noqa: E402
    BASH,
    SYSTEM_PATH,
    install_tree,
    make_controlled_path,
    make_timeout_bin,
    run_installer,
    stub_tool,
)


class GateInstallTests(unittest.TestCase):
    def setUp(self) -> None:
        self.base, self.dest, self.earlier, self.home = install_tree(self)

    def test_a_shadowed_shim_reports_not_active_and_exits_non_zero(self) -> None:
        # `earlier` precedes `dest`, so both names resolve to the stand-ins and
        # the shim the installer just linked can never run.
        stub_tool(self.earlier, "cargo")
        stub_tool(self.earlier, "make")
        result = run_installer(
            self.dest,
            os.pathsep.join(
                (
                    str(make_timeout_bin(self.base)),
                    str(self.earlier),
                    SYSTEM_PATH,
                    str(self.dest),
                )
            ),
            home=self.home,
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0, output)
        self.assertIn("NOT ACTIVE", output)
        self.assertIn("make", output)
        # The old message reported success for this exact state.
        self.assertNotIn("PATH already contains", output)

    def test_a_shim_first_on_path_is_active_and_exits_zero(self) -> None:
        result = run_installer(
            self.dest,
            os.pathsep.join(
                (
                    str(self.dest),
                    str(make_timeout_bin(self.base)),
                    SYSTEM_PATH,
                    str(self.earlier),
                )
            ),
            home=self.home,
        )
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, output)
        self.assertIn("shim is active", output)

    def test_a_sibling_directory_under_dest_is_not_the_shim(self) -> None:
        # The old prefix test accepted any executable beneath `dest`, so a
        # different program at `dest/tools/make` read as the shim. Only a
        # symlink whose target is the installed shim counts.
        sibling = self.dest / "tools"
        sibling.mkdir()
        for name in ("cargo", "make"):
            stub = sibling / name
            stub.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            stub.chmod(0o755)
        result = run_installer(
            self.dest,
            os.pathsep.join(
                (
                    str(make_timeout_bin(self.base)),
                    str(sibling),
                    SYSTEM_PATH,
                    str(self.dest),
                )
            ),
            home=self.home,
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0, output)
        self.assertIn("NOT ACTIVE", output)

    def test_an_unset_shell_does_not_break_the_install(self) -> None:
        # SHELL may be absent. The installer must still run. On macOS the
        # launching `sh` refills SHELL from the passwd database, so which shell
        # is chosen is not observable here; the install must simply succeed.
        result = run_installer(
            self.dest,
            os.pathsep.join(
                (
                    str(self.dest),
                    str(make_timeout_bin(self.base)),
                    SYSTEM_PATH,
                    str(self.earlier),
                )
            ),
            home=self.home,
            drop_shell=True,
        )
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, output)
        self.assertIn("shim is active", output)

    def test_an_unresolvable_login_shell_falls_back_to_bin_sh(self) -> None:
        # Force the account lookup to fail: `id`, `getent`, and `dscl` are
        # stubs that exit 1, and SHELL is unusable. The last resort is /bin/sh;
        # no profile on its PATH adds `dest`, so the install must report
        # NOT ACTIVE and exit non-zero instead of reading the shim as active.
        fakebin = self.base / "noid"
        fakebin.mkdir()
        for tool in ("id", "getent", "dscl"):
            stub = fakebin / tool
            stub.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
            stub.chmod(0o755)
        result = run_installer(
            self.dest,
            os.pathsep.join(
                (str(make_timeout_bin(self.base)), str(fakebin), SYSTEM_PATH)
            ),
            home=self.home,
            shell="/no/such/shell",
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0, output)
        self.assertIn("NOT ACTIVE", output)

    def test_a_login_hit_with_an_interactive_shadow_names_the_divergence(self) -> None:
        # A login profile can add `dest` while the interactive profile puts a
        # real tool first. The login shell counts, so the install stays active,
        # but the shell the user runs gates in does not see the shim; that must
        # be named rather than hidden behind a bare "active in a login shell".
        if BASH is None:
            self.skipTest("no bash to act as the login and interactive shell")
        stub_tool(self.earlier, "cargo")
        stub_tool(self.earlier, "make")
        (self.home / ".profile").write_text(
            f'export PATH="{self.dest}:$PATH"\n', encoding="utf-8"
        )
        (self.home / ".bashrc").write_text(
            f'export PATH="{self.earlier}:$PATH"\n', encoding="utf-8"
        )
        result = run_installer(
            self.dest, make_controlled_path(self.base), home=self.home, shell=BASH
        )
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, output)
        self.assertIn("not active in the interactive shell", output)

    def test_a_regular_file_at_dest_make_is_reported_and_fails(self) -> None:
        # A foreign regular file placed directly at dest/<name>, not a symlink,
        # must not be clobbered or read as the shim. The installer reports the
        # existing file and exits non-zero.
        foreign = self.dest / "make"
        content = "#!/bin/sh\nexit 0\n"
        foreign.write_text(content, encoding="utf-8")
        foreign.chmod(0o755)
        result = run_installer(
            self.dest,
            os.pathsep.join((str(self.dest), SYSTEM_PATH, str(self.earlier))),
            home=self.home,
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0, output)
        self.assertEqual(foreign.read_text(encoding="utf-8"), content)
        self.assertIn("exists and is not a symlink", output)

    def test_a_missing_dest_is_created_without_group_or_other_write(self) -> None:
        # Under umask 002 a plain `mkdir -p` creates a group-writable directory,
        # so another account in the group could replace the shims.
        dest = self.base / "new" / "bin"
        old = os.umask(0o002)
        try:
            result = run_installer(
                dest,
                os.pathsep.join((str(dest), SYSTEM_PATH, str(self.earlier))),
                home=self.home,
            )
        finally:
            os.umask(old)
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, output)
        for created in (dest.parent, dest):
            self.assertEqual(created.stat().st_mode & 0o777, 0o755, created)
        self.assertTrue((dest / "cargo").is_symlink(), output)

    def test_a_dest_group_or_other_can_write_is_refused(self) -> None:
        # Judged directly when it exists, and by its nearest existing parent
        # when it does not.
        for writable, dest in (
            (self.dest, self.dest),
            (self.earlier, self.earlier / "missing" / "bin"),
        ):
            for mode in (0o775, 0o757):
                with self.subTest(dest=dest, mode=oct(mode)):
                    writable.chmod(mode)
                    result = run_installer(
                        dest,
                        os.pathsep.join((str(dest), SYSTEM_PATH)),
                        home=self.home,
                    )
                    output = result.stdout + result.stderr
                    self.assertNotEqual(result.returncode, 0, output)
                    self.assertIn("writable by group or other", output)
                    self.assertFalse((dest / "cargo").is_symlink(), output)
                    self.assertFalse(dest.exists() and dest != writable, output)
            writable.chmod(0o755)

    def test_a_parent_others_can_write_without_the_sticky_bit_is_refused(self) -> None:
        # Another account that can write to a directory above dest can rename
        # dest away and put its own in its place. The sticky bit stops that.
        team = self.base / "team"
        dest = team / "alice" / "bin"
        dest.mkdir(parents=True)
        for made in (team, dest.parent, dest):
            made.chmod(0o755)
        for mode, refused in ((0o775, True), (0o1777, False)):
            with self.subTest(mode=oct(mode)):
                team.chmod(mode)
                result = run_installer(
                    dest, os.pathsep.join((str(dest), SYSTEM_PATH)), home=self.home
                )
                output = result.stdout + result.stderr
                self.assertEqual(result.returncode != 0, refused, output)
                self.assertEqual((dest / "cargo").is_symlink(), not refused, output)
                if refused:
                    self.assertIn("without the sticky bit", output)
        team.chmod(0o755)

    def test_a_dest_parent_an_acl_entry_lets_others_write_to_is_refused(self) -> None:
        # macOS grants write through ACL entries that the mode bits do not
        # show. The stand-in uname and ls first on PATH answer the way macOS
        # does for a mode-755 parent, so this runs on every host.
        team = self.base / "team"
        dest = team / "alice" / "bin"
        dest.mkdir(parents=True)
        for made in (team, dest.parent, dest):
            made.chmod(0o755)
        fake = self.base / "aclbin"
        fake.mkdir(mode=0o755)
        (fake / "uname").write_text("#!/bin/sh\nprintf 'Darwin\\n'\n", encoding="utf-8")
        for entry, refused in (
            ("group:everyone allow add_file,delete_child", True),
            ("group:everyone deny delete", False),
        ):
            with self.subTest(entry=entry):
                (fake / "ls").write_text(
                    "#!/bin/sh\n"
                    'printf "drwxr-xr-x+ 2 u g 64 1 Jan 00:00 %s\\n" "$2"\n'
                    f'[ "$2" = "{team}" ] && printf " 0: %s\\n" "{entry}"\n'
                    "exit 0\n",
                    encoding="utf-8",
                )
                for tool in ("uname", "ls"):
                    (fake / tool).chmod(0o755)
                for name in ("cargo", "make"):
                    (dest / name).unlink(missing_ok=True)
                result = run_installer(
                    dest,
                    os.pathsep.join((str(fake), str(dest), SYSTEM_PATH)),
                    home=self.home,
                )
                output = result.stdout + result.stderr
                self.assertEqual((dest / "cargo").is_symlink(), not refused, output)
                if refused:
                    self.assertNotEqual(result.returncode, 0, output)
                    self.assertIn(f"{team} has an access control list entry", output)

    @unittest.skipUnless(sys.platform == "darwin", "macOS ls")
    def test_a_gnu_ls_first_on_path_does_not_refuse_a_plain_dest(self) -> None:
        # GNU ls (coreutils first on PATH) has no -e and exits 2; the system
        # ls then lists the entries, so a dest with no ACL entry gets its shims.
        dest = self.base / "plain" / "bin"
        dest.mkdir(parents=True)
        for made in (dest.parent, dest):
            made.chmod(0o755)
        fake = self.base / "gnuls"
        fake.mkdir(mode=0o755)
        (fake / "ls").write_text(
            "#!/bin/sh\nprintf \"ls: invalid option -- 'e'\\n\" >&2\nexit 2\n",
            encoding="utf-8",
        )
        (fake / "ls").chmod(0o755)
        result = run_installer(
            dest,
            os.pathsep.join((str(fake), str(dest), SYSTEM_PATH)),
            home=self.home,
        )
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, output)
        self.assertTrue((dest / "cargo").is_symlink(), output)

    def test_a_dest_with_a_parent_component_is_refused(self) -> None:
        # `missing/..` is resolved only by `mkdir -p`, after the check, so the
        # check would judge `base` while the shims land in `shared`.
        shared = self.base / "shared"
        shared.mkdir(mode=0o755)
        shared.chmod(0o777)
        dest = self.base / "missing" / ".." / "shared"
        result = run_installer(
            dest, os.pathsep.join((str(dest), SYSTEM_PATH)), home=self.home
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0, output)
        self.assertIn("has a .. component", output)
        self.assertFalse((shared / "cargo").is_symlink(), output)
        self.assertFalse((self.base / "missing").exists(), output)
        shared.chmod(0o755)


if __name__ == "__main__":
    unittest.main()
