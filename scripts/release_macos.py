#!/usr/bin/env python3
"""Build the macOS release archive on this Mac, and attach it to the draft release of a tag.

Use it when the release run of a tag asked GitHub for a macOS runner twice and got no binary (CONTRIBUTING.md). Without `--attach` it builds and checks REF and uploads nothing.

The build takes the files of the commit alone, uses the toolchain of `rust-toolchain.toml`, and starts from an empty cargo home and a clean environment, so no setting of this account reaches the binary. It refuses a binary that links a library outside macOS, needs a newer macOS than the runner build, or holds a path of this account.

It reads no signing key: `release.yml` signs the archive with the rest of the release, after a reviewer quotes the hash this script prints in the approval comment.

Usage:
  python3 scripts/release_macos.py REF
  python3 scripts/release_macos.py --attach vX.Y.Z

Exit codes: 0 done, 1 refused or failed, 2 usage error.
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tomllib
from pathlib import Path

import release_archive
from exec_tempdir import make_exec_dir

ROOT = Path(__file__).resolve().parents[1]
#: How often a release asks GitHub for a macOS runner; `release.yml` builds nothing on a later attempt.
GITHUB_ATTEMPTS = 2
JOB = f"clio-{release_archive.MACOS}"
#: The minimum macOS that rustc gives this target, so a runner build has it too.
MINIMUM_MACOS = "11.0"
BUILD_TIMEOUT = 45 * 60


def run(*command: str, cwd: Path = ROOT, env: dict[str, str] | None = None, timeout: int = 600) -> str:
    return subprocess.run(command, cwd=cwd, env=env, check=True, stdout=subprocess.PIPE, text=True, timeout=timeout).stdout


def gh_json(path: str) -> object:
    return json.loads(run("gh", "api", f"repos/{{owner}}/{{repo}}/{path}"))


def build_environment(work: Path) -> dict[str, str]:
    """Everything the build sees. The remap keeps this account's paths out of the binary."""
    remap = f"{work}=/clio-build"
    env = {
        "HOME": os.environ["HOME"],
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        "TMPDIR": str(work),
        "CARGO_HOME": str(work / "cargo-home"),
        "RUSTFLAGS": f"-C strip=symbols --remap-path-prefix={remap}",
        "CFLAGS": f"-ffile-prefix-map={remap}",
        "CXXFLAGS": f"-ffile-prefix-map={remap}",
        "MACOSX_DEPLOYMENT_TARGET": MINIMUM_MACOS,
    }
    # A caller may limit the jobs on a busy Mac; the number does not change the binary.
    if jobs := os.environ.get("CARGO_BUILD_JOBS"):
        env["CARGO_BUILD_JOBS"] = jobs
    return env


def binary_problems(binary: Path, private: list[str]) -> list[str]:
    """Why the built binary must not ship; empty when it may."""
    run("codesign", "--verify", "--strict", str(binary))
    linked = [line.split()[0] for line in run("otool", "-L", str(binary)).splitlines()[1:] if line.strip()]
    found = [f"links {library}, which a user's Mac need not have" for library in linked if not library.startswith(("/usr/lib/", "/System/Library/"))]
    minimum = re.findall(r"^\s*minos (\S+)$", run("otool", "-l", str(binary)), re.MULTILINE)
    if minimum != [MINIMUM_MACOS]:
        found.append(f"needs macOS {minimum}, not {MINIMUM_MACOS}")
    data = binary.read_bytes()
    found += [f"holds the path {text}" for text in private if text.encode() in data]
    return [f"{binary.name} {problem}" for problem in found]


def build(commit: str, destination: Path) -> Path:
    """Build, check and pack `commit`, and return the archive copied into `destination`."""
    rustup = shutil.which("rustup")
    if rustup is None:
        raise ValueError("rustup is not on PATH")
    scratch = make_exec_dir()
    if not scratch:
        raise ValueError("no temporary directory here can run a program")
    try:
        # Resolved, because the compiler sees the real path and the remap must match it.
        work = Path(scratch).resolve()
        tree = work / "tree"
        files = subprocess.run(["git", "archive", commit], cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout
        with tarfile.open(fileobj=io.BytesIO(files)) as source:
            source.extractall(tree, filter="data")
        version = tomllib.loads((tree / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
        env = build_environment(work)
        # The toolchain's own cargo: a `cargo` on PATH may be a wrapper.
        cargo = Path(run(rustup, "which", "cargo", cwd=tree, env=env).strip())
        env["PATH"] = f"{cargo.parent}:{env['PATH']}"
        print(f"building clio {version} at {commit}", flush=True)
        subprocess.run([str(cargo), "build", "--locked", "--release", "--bin", "clio", "--target", release_archive.MACOS], cwd=tree, env=env, check=True, timeout=BUILD_TIMEOUT)
        binary = tree / "target" / release_archive.MACOS / "release" / "clio"
        packed = release_archive.pack(tree, release_archive.MACOS, version)
        found = binary_problems(binary, [env["HOME"], str(work)]) + release_archive.problems(packed, tree)
        if found:
            raise ValueError("\n".join(found))
        destination.mkdir(parents=True, exist_ok=True)
        return Path(shutil.copy(packed, destination))
    finally:
        shutil.rmtree(scratch, ignore_errors=True)


def attempt_refusal(conclusions: list[str | None], status: str) -> str | None:
    """Why the run may not take a local archive yet. `conclusions` holds the macOS job's conclusion in each attempt so far, at most `GITHUB_ATTEMPTS` of them."""
    if status != "completed":
        return "the release run has not finished"
    if "success" in conclusions:
        return "GitHub built the macOS archive: re-run the failed jobs"
    if len(conclusions) < GITHUB_ATTEMPTS:
        return f"the run has had {len(conclusions)} of {GITHUB_ATTEMPTS} attempts: re-run the failed jobs first"
    return None


def releasable(tag: str, commit: str) -> tuple[dict, bool]:
    """The release run of `tag` and whether its draft exists; raises unless the run may take a local archive."""
    if "release_archive.py take" not in run("git", "show", f"{commit}:.github/workflows/release.yml"):
        raise ValueError(f"the release workflow of {tag} cannot take an attached archive: release a new version")
    runs = gh_json(f"actions/workflows/release.yml/runs?head_sha={commit}&event=push")["workflow_runs"]
    found = next((item for item in runs if item["head_branch"] == tag), None)
    if found is None:
        raise ValueError(f"no release run of {tag} at {commit}")
    conclusions = [
        job["conclusion"]
        for attempt in range(1, min(found["run_attempt"], GITHUB_ATTEMPTS) + 1)
        for job in gh_json(f"actions/runs/{found['id']}/attempts/{attempt}/jobs?per_page=100")["jobs"]
        if job["name"] == JOB
    ]
    refusal = attempt_refusal(conclusions, found["status"])
    if refusal:
        raise ValueError(refusal)
    releases = [item for item in gh_json("releases?per_page=100") if item["tag_name"] == tag]
    title = release_archive.draft_title(tag)
    if any(not item["draft"] or item["name"] != title for item in releases):
        raise ValueError(f"{tag} already has a release or another draft")
    return found, bool(releases)


def attach(tag: str, archive: Path, release_run: dict, drafted: bool) -> None:
    """Put the archive on the draft and re-run the failed jobs."""
    if not drafted:
        run("gh", "release", "create", tag, "--draft", "--verify-tag", "--title", release_archive.draft_title(tag), "--notes", "Carries the macOS archive built by scripts/release_macos.py. The release run removes this draft.")
    run("gh", "release", "upload", tag, str(archive), "--clobber")
    run("gh", "run", "rerun", str(release_run["id"]), "--failed")
    print(f"attached. Approve the `release` deployment at {release_run['html_url']} with this line as the review comment:\n\n    {release_archive.approval(tag, archive)}\n")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("ref", help="the commit to build; with --attach, the release tag")
    parser.add_argument("--attach", action="store_true", help="attach the archive to the draft release of the tag")
    args = parser.parse_args(argv)
    if (platform.system(), platform.machine()) != ("Darwin", "arm64"):
        print("release_macos: run this on an Apple silicon Mac", file=sys.stderr)
        return 1
    try:
        commit = run("git", "rev-parse", "--verify", f"{args.ref}^{{commit}}").strip()
        release = releasable(args.ref, commit) if args.attach else None
        archive = build(commit, ROOT / "target" / "release-macos")
        print(f"checks passed: {archive}\nsha256 {hashlib.sha256(archive.read_bytes()).hexdigest()}")
        if release is None:
            print("nothing uploaded")
        else:
            attach(args.ref, archive, *release)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"release_macos: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
