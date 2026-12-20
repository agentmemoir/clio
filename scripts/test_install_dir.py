#!/usr/bin/env python3
"""Tests for the install-directory check in scripts/install.sh.

Why this exists
---------------
The installer writes the binary into a directory. When another account can
write to that directory, or owns it, that account can replace what the
installer writes, so `check_install_dir` refuses it before anything is
downloaded. A directory that does not exist yet is judged by the nearest one
that does. Links on the way there are resolved once, and the installer writes
through the resolved path (`INSTALL_PATH`), so a link retargeted after the
check cannot move the write.

Each case sources the installer through the `CLIO_INSTALL_LIB_ONLY=1` seam and
runs the check on one path, so no release, key or network is involved.

Run:
    python3 scripts/test_install_dir.py
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

INSTALLER = Path(__file__).resolve().parent / "install.sh"
SH = shutil.which("sh") or "/bin/sh"


class InstallDirTests(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory(prefix="clio-install-dir-")
        self.addCleanup(tmp.cleanup)
        # Resolved, so the expected physical paths below match `pwd -P`.
        self.base = Path(tmp.name).resolve()
        self.base.chmod(0o700)

    def check_install_dir(
        self, path: Path, prelude: str = ""
    ) -> subprocess.CompletedProcess[str]:
        """Source the installer and run its install-directory check on one path."""
        script = (
            f'. "$1"\nINSTALL_DIR="$2"\n{prelude}check_install_dir\n'
            'printf "%s\\n" "$INSTALL_PATH"\n'
        )
        env = dict(os.environ)
        env["CLIO_INSTALL_LIB_ONLY"] = "1"
        return subprocess.run(
            [SH, "-c", script, "sh", str(INSTALLER), str(path)],
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )

    def test_a_mode_other_users_can_write_to_is_refused(self) -> None:
        cases = (
            (0o700, False),
            (0o750, False),
            (0o755, False),
            (0o775, True),
            (0o777, True),
        )
        for mode, refused in cases:
            shared = self.base / f"mode-{mode:o}"
            shared.mkdir()
            shared.chmod(mode)
            done = self.check_install_dir(shared)
            self.assertEqual(
                done.returncode != 0,
                refused,
                f"mode {mode:o}: " + done.stdout + done.stderr,
            )

    def test_a_parent_component_is_refused(self) -> None:
        # `missing/..` is resolved only by `mkdir -p`, after the check, so the
        # check would judge `base` while the binary lands in `shared`.
        shared = self.base / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        done = self.check_install_dir(self.base / "missing" / ".." / "shared")
        self.assertNotEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("has a .. component", done.stderr)

    def test_stat_output_is_read_as_octal_or_refused(self) -> None:
        # macOS stat has no -c and spells the mode %Lp, so the digits arrive as
        # octal text either way, and output that is not a mode and an owner is
        # an error rather than a directory that passes.
        for mode, refused in (("700", False), ("775", True), ("not-a-mode", True)):
            prelude = (
                f"mode={mode}\n"
                'stat() { case "$1" in -c) return 1 ;;'
                ' -f) printf "0 %s %s\\n" "$mode" "$(id -u)" ;; esac; }\n'
            )
            done = self.check_install_dir(self.base / "directory", prelude)
            self.assertEqual(
                done.returncode != 0,
                refused,
                f"stat output {mode!r}: " + done.stdout + done.stderr,
            )

    def test_a_sticky_parent_others_can_write_to_is_accepted_at_mode_1077(self) -> None:
        # BSD stat spells 1077 as the special-bit digit 1 and the permission
        # digits 77, which have no leading zero. Joined unpadded they read as
        # 177, which has no sticky bit, so a parent the sticky bit protects is
        # refused. The stand-in stat answers for the parent the way BSD stat
        # does for mode 1077. A real 1077 directory cannot be used: its owner
        # bits are empty, so the check could not even enter it.
        team = self.base / "team"
        team.mkdir(mode=0o755)
        inst = team / "inst"
        inst.mkdir(mode=0o700)
        prelude = (
            f"team='{team}'\n"
            "stat() { if [ \"$3\" = \"$team\" ]; then\n"
            "  [ \"$1\" = -f ] || return 1\n"
            "  printf '%s\\n' \"$2\" | sed -e 's/%Mp/1/' -e 's/%Lp/77/' -e \"s/%u/$(id -u)/\"\n"
            "else command stat \"$@\"; fi; }\n"
        )
        done = self.check_install_dir(inst, prelude)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(done.stdout.strip(), str(inst))

    def test_a_directory_owned_by_another_account_is_refused(self) -> None:
        # The stand-in id answers an account that does not own the directory.
        other = os.getuid() + 1
        done = self.check_install_dir(self.base, f'id() {{ printf "{other}\\n"; }}\n')
        self.assertNotEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("is owned by another account", done.stderr)

    def test_a_parent_others_can_write_without_the_sticky_bit_is_refused(self) -> None:
        # Another account that can write to a directory above the install
        # directory can rename the install directory away and put its own in
        # its place. The sticky bit stops that rename.
        team = self.base / "team"
        (team / "alice" / "bin").mkdir(parents=True)
        for made in (team, team / "alice", team / "alice" / "bin"):
            made.chmod(0o755)
        for mode, refused in ((0o755, False), (0o775, True), (0o757, True), (0o1777, False)):
            team.chmod(mode)
            for path in (team / "alice" / "bin", team / "alice" / "bin" / "new"):
                done = self.check_install_dir(path)
                self.assertEqual(
                    done.returncode != 0,
                    refused,
                    f"{path} under mode {mode:o}: " + done.stdout + done.stderr,
                )
                if refused:
                    self.assertIn("without the sticky bit", done.stderr)
        team.chmod(0o755)

    def test_a_parent_owned_by_another_account_is_refused(self) -> None:
        # The stand-in stat answers another account for the directory above
        # the install directory only.
        team = self.base / "team"
        (team / "bin").mkdir(parents=True)
        for made in (team, team / "bin"):
            made.chmod(0o755)
        other = os.getuid() + 1
        prelude = (
            f'team="{team}"\n'
            'stat() { if [ "$3" = "$team" ]; then printf "755 %s\\n" '
            f'"{other}"; else command stat "$@"; fi; }}\n'
        )
        done = self.check_install_dir(team / "bin", prelude)
        self.assertNotEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn(f"{team} is owned by another account", done.stderr)

    def test_a_link_is_judged_by_the_directory_it_names(self) -> None:
        # BSD stat reports a link itself as 755 and GNU stat as 777, so only the
        # directory the link names gives the mode the binary is written under.
        for mode, refused in ((0o700, False), (0o777, True)):
            target = self.base / f"target-{mode:o}"
            target.mkdir()
            target.chmod(mode)
            link = self.base / f"link-{mode:o}"
            link.symlink_to(target)
            for path in (link, link / "bin"):
                done = self.check_install_dir(path)
                self.assertEqual(
                    done.returncode != 0,
                    refused,
                    f"{path} to mode {mode:o}: " + done.stdout + done.stderr,
                )


    def test_the_write_goes_to_the_resolved_directory_not_through_the_link(self) -> None:
        # A link another account controls can be retargeted after the check, so
        # the installer writes through the physical path the check judged.
        target = self.base / "target"
        target.mkdir(mode=0o700)
        link = self.base / "link"
        link.symlink_to(target)
        for path, expected in (
            (link, target),
            (link / "bin", target / "bin"),
            (link / "a" / "bin", target / "a" / "bin"),
        ):
            done = self.check_install_dir(path)
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertEqual(done.stdout.strip(), str(expected), done.stderr)

    def test_a_directory_an_acl_entry_lets_others_write_to_is_refused(self) -> None:
        # macOS grants write through ACL entries that the mode bits do not
        # show. The stand-in uname and ls answer the way macOS does, so this
        # runs on every host: a mode-755 directory with an "allow" entry for
        # writes is refused, as the directory itself and as a parent, and a
        # "deny" entry (a macOS home directory has one) passes.
        team = self.base / "team"
        (team / "bin").mkdir(parents=True)
        for made in (team, team / "bin"):
            made.chmod(0o755)
        for entry, refused in (
            ("group:everyone allow add_file,add_subdirectory,delete_child", True),
            ("user:other allow writesecurity", True),
            ("group:everyone allow list,search,readattr", False),
            ("group:everyone deny delete", False),
        ):
            prelude = (
                f"team='{team}'\nentry='{entry}'\n"
                "uname() { printf 'Darwin\\n'; }\n"
                'ls() { printf "drwxr-xr-x+ 2 u g 64 1 Jan 00:00 %s\\n" "$2"\n'
                '  if [ "$2" = "$team" ]; then printf " 0: %s\\n" "$entry"; fi; }\n'
            )
            for path in (team, team / "bin", team / "bin" / "new"):
                done = self.check_install_dir(path, prelude)
                self.assertEqual(
                    done.returncode != 0,
                    refused,
                    f"{path} with {entry!r}: " + done.stdout + done.stderr,
                )
                if refused:
                    self.assertIn("access control list entry", done.stderr)

    @unittest.skipUnless(sys.platform == "darwin", "macOS ls")
    def test_a_gnu_ls_first_on_path_does_not_refuse_a_plain_directory(self) -> None:
        # GNU ls (coreutils first on PATH) has no -e and exits 2; the system
        # ls then lists the entries, so a mode-755 directory with no ACL entry
        # is accepted instead of refused as unreadable.
        plain = self.base / "plain"
        plain.mkdir(mode=0o755)
        plain.chmod(0o755)
        prelude = "ls() { printf \"ls: invalid option -- 'e'\\n\" >&2; return 2; }\n"
        done = self.check_install_dir(plain, prelude)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)

    @unittest.skipUnless(sys.platform == "darwin", "macOS ACLs")
    def test_a_real_macos_acl_entry_that_lets_others_write_is_refused(self) -> None:
        team = self.base / "team"
        (team / "bin").mkdir(parents=True)
        for made in (team, team / "bin"):
            made.chmod(0o755)
        subprocess.run(
            ["chmod", "+a", "everyone allow add_file,delete_child", str(team)],
            check=True,
        )
        done = self.check_install_dir(team / "bin")
        self.assertNotEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn(f"{team} has an access control list entry", done.stderr)
        subprocess.run(["chmod", "-N", str(team)], check=True)
        done = self.check_install_dir(team / "bin")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


if __name__ == "__main__":
    unittest.main()
