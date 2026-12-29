#!/usr/bin/env python3
"""Pack the release archive of one target, and take a macOS archive that was built on a Mac.

`release.yml` packs all three targets with `pack`, and `release_macos.py` packs a Mac build with the same code, so both are laid out alike. The archive holds no user or group name of the host that packed it.

A release asks GitHub for a macOS runner twice. After that the macOS archive comes from the draft release of the tag. Anyone with write access can replace a file in a draft, so `take` refuses the archive unless a review comment that approved the `release` deployment of this run quotes the tag and the archive's hash. Only a required reviewer can write one. `drop-draft` removes the draft once the release is published.

Usage, from the root of the built or tagged tree:
  python3 scripts/release_archive.py pack TARGET VERSION
  python3 scripts/release_archive.py take TAG          in the release job, which sets GH_TOKEN
  python3 scripts/release_archive.py drop-draft TAG

Exit codes: 0 done, 1 refused, 2 usage error.
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import subprocess
import sys
import tarfile
from pathlib import Path

MACOS = "aarch64-apple-darwin"
#: A 64-bit little-endian Mach-O for arm64, and the file type `MH_EXECUTE` at byte 12.
ARM64_MAGIC = b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01"
EXECUTABLE = b"\x02\x00\x00\x00"


def members(target: str) -> list[str]:
    base = f"clio-{target}"
    return [base, f"{base}/LICENSE", f"{base}/README.md", f"{base}/clio"]


def pack(tree: Path, target: str, version: str) -> Path:
    """Run the built binary of `target`, require it to report `version`, and write `dist/clio-<target>.tar.gz` under `tree`."""
    binary = tree / "target" / target / "release" / "clio"
    reported = subprocess.run([str(binary), "version"], capture_output=True, text=True, check=True, timeout=60).stdout.strip()
    if reported != f"clio {version}":
        raise ValueError(f"{binary} reports `{reported}`, not `clio {version}`")
    out = tree / "dist" / f"clio-{target}.tar.gz"
    out.parent.mkdir(exist_ok=True)
    with tarfile.open(out, "w:gz") as archive:
        directory = tarfile.TarInfo(f"clio-{target}")
        directory.type, directory.mode = tarfile.DIRTYPE, 0o755
        archive.addfile(directory)
        for source, mode in ((binary, 0o755), (tree / "LICENSE", 0o644), (tree / "README.md", 0o644)):
            data = source.read_bytes()
            entry = tarfile.TarInfo(f"clio-{target}/{source.name}")
            entry.size, entry.mode, entry.mtime = len(data), mode, int(source.stat().st_mtime)
            archive.addfile(entry, io.BytesIO(data))
    print(f"{out.name}: {reported}")
    return out


def problems(path: Path, tree: Path) -> list[str]:
    """Why `path` is not the macOS release archive of `tree`; empty when it is."""
    base = f"clio-{MACOS}"
    try:
        with tarfile.open(path, "r:gz") as archive:
            entries = archive.getmembers()
            if sorted(entry.name for entry in entries) != members(MACOS):
                return [f"{path.name} holds {sorted(entry.name for entry in entries)}, not {members(MACOS)}"]
            if not all(entry.isdir() if entry.name == base else entry.isreg() for entry in entries):
                return [f"{path.name} holds a link or a special file"]
            found = [f"{path.name}: {name} differs from the tagged tree" for name in ("LICENSE", "README.md") if archive.extractfile(f"{base}/{name}").read() != (tree / name).read_bytes()]
            head = archive.extractfile(f"{base}/clio").read(16)
    except (OSError, tarfile.TarError) as error:
        return [f"{path.name} cannot be read: {error}"]
    if head[:8] != ARM64_MAGIC or head[12:16] != EXECUTABLE:
        found.append(f"{path.name}: clio is not an arm64 macOS executable")
    return found


def approval(tag: str, path: Path) -> str:
    """The line a reviewer puts in the approval comment to accept this archive for this tag."""
    return f"{tag} {hashlib.sha256(path.read_bytes()).hexdigest()}"


def approved(line: str, reviews: list[dict]) -> bool:
    """Whether a review of the run approved the `release` environment and quoted `line`."""
    return any(review["state"] == "approved" and line in (review["comment"] or "") and any(item["name"] == "release" for item in review["environments"]) for review in reviews)


def refusals(path: Path, tag: str, reviews: list[dict], tree: Path) -> list[str]:
    # The expected line is not printed: a reviewer who copied it from this log would approve whatever the draft holds.
    if not approved(approval(tag, path), reviews):
        return [f"{path.name} is not approved: re-run this job and approve the deployment with the line that scripts/release_macos.py printed as the comment"]
    return problems(path, tree)


def draft_title(tag: str) -> str:
    """The name of the draft release that carries a locally built archive."""
    return f"local macOS archive for {tag}"


def gh(*arguments: str) -> str:
    return subprocess.run(["gh", *arguments], check=True, stdout=subprocess.PIPE, text=True, timeout=600).stdout


def take(tree: Path, tag: str) -> None:
    """Leave the archive GitHub built alone; without one, download the draft's and require its approval."""
    archive = tree / "dist" / f"clio-{MACOS}.tar.gz"
    if archive.exists():
        return
    try:
        gh("release", "download", tag, "--pattern", archive.name, "--dir", str(archive.parent))
    except subprocess.CalledProcessError as error:
        raise ValueError(f"this run built no macOS archive and no draft of {tag} holds one. Run scripts/release_macos.py --attach {tag}") from error
    reviews = json.loads(gh("api", f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{os.environ['GITHUB_RUN_ID']}/approvals"))
    found = refusals(archive, tag, reviews, tree)
    if found:
        raise ValueError("\n".join(found))
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as environment:
        environment.write("MACOS_LOCAL=true\n")
    print(f"took the locally built archive: {approval(tag, archive)}")


def drop_draft(tag: str) -> None:
    """Remove the drafts of `draft_title`. The release is public by now, so a failure only warns."""
    repository = os.environ["GITHUB_REPOSITORY"]
    try:
        for release in json.loads(gh("api", f"repos/{repository}/releases?per_page=100")):
            if release["draft"] and release["name"] == draft_title(tag):
                gh("api", "-X", "DELETE", f"repos/{repository}/releases/{release['id']}")
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"::warning::could not remove the draft of {tag}: {error}")


def main(argv: list[str]) -> int:
    tree = Path.cwd()
    try:
        if len(argv) == 3 and argv[0] == "pack":
            pack(tree, argv[1], argv[2])
        elif len(argv) == 2 and argv[0] == "take":
            take(tree, argv[1])
        elif len(argv) == 2 and argv[0] == "drop-draft":
            drop_draft(argv[1])
        else:
            print("usage: release_archive.py pack TARGET VERSION | take TAG | drop-draft TAG", file=sys.stderr)
            return 2
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"release archive: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
