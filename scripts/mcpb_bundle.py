#!/usr/bin/env python3
"""Build the MCPB bundle of a release from its three archives, and the `server.json` that names it.

Reads `clio-<target>.tar.gz` for every target in the given directory and writes two files beside them:

- `clio.mcpb`, a zip with `manifest.json` (MCPB manifest specification 0.3), the licence, the launcher `mcpb_launch.sh`, and the binary of every target;
- `server.json`, the repository's file with the bundle's SHA-256 as `fileSha256`, which is the file to publish to the MCP Registry.

The same archives always give the same bundle bytes.

Usage: python3 scripts/mcpb_bundle.py DIST
Exit codes: 0 built, 1 `server.json` does not describe this version, or an archive is missing or holds no binary, 2 usage error.
"""

from __future__ import annotations

import hashlib
import json
import sys
import tarfile
import zipfile
from pathlib import Path

import server_version_check

TARGETS = ("aarch64-apple-darwin", "x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl")
LAUNCHER = "server/launch.sh"


def manifest(server: dict) -> dict:
    return {
        "manifest_version": "0.3",
        "name": "clio",
        "display_name": "Clio",
        "version": server["version"],
        "description": server["description"],
        "author": {"name": "Agent Memoir", "url": "https://agentmemoir.com/"},
        "repository": {"type": "git", "url": server["repository"]["url"]},
        "license": "Apache-2.0",
        "server": {
            "type": "binary",
            "entry_point": LAUNCHER,
            "mcp_config": {"command": "/bin/sh", "args": ["${__dirname}/" + LAUNCHER, "mcp", "stdio"]},
        },
        "tools_generated": True,
        "compatibility": {"platforms": ["darwin", "linux"]},
    }


def binary(dist: Path, target: str) -> bytes:
    """The `clio` binary in the archive of one target."""
    path = dist / f"clio-{target}.tar.gz"
    with tarfile.open(path, "r:gz") as archive:
        member = archive.getmember(f"clio-{target}/clio")
        if not member.isreg() or member.size == 0:
            raise ValueError(f"{path}: {member.name} is not a file with content")
        return archive.extractfile(member).read()


def build(dist: Path, server: dict) -> str:
    """Write the bundle and the filled `server.json` into `dist`, and return the bundle's SHA-256."""
    files = [
        ("manifest.json", 0o644, (json.dumps(manifest(server), indent=2) + "\n").encode()),
        ("LICENSE", 0o644, (server_version_check.ROOT / "LICENSE").read_bytes()),
        (LAUNCHER, 0o755, (server_version_check.ROOT / "scripts/mcpb_launch.sh").read_bytes()),
        *((f"server/clio-{target}", 0o755, binary(dist, target)) for target in TARGETS),
    ]
    bundle = dist / server_version_check.BUNDLE
    with zipfile.ZipFile(bundle, "w") as archive:
        for name, mode, content in files:
            # ZipInfo's default date is constant, which keeps the bytes reproducible.
            info = zipfile.ZipInfo(name)
            info.create_system = 3  # Unix, so the mode below is read as one
            info.external_attr = (0o100000 | mode) << 16
            archive.writestr(info, content, zipfile.ZIP_DEFLATED)
    digest = hashlib.sha256(bundle.read_bytes()).hexdigest()
    filled = {**server, "packages": [{**server["packages"][0], "fileSha256": digest}]}
    (dist / "server.json").write_text(json.dumps(filled, indent=2) + "\n", encoding="utf-8")
    return digest


def main(argv: list[str]) -> int:
    if len(argv) != 1:
        print("usage: mcpb_bundle.py DIST", file=sys.stderr)
        return 2
    server, version = server_version_check.load()
    found = server_version_check.problems(server, version)
    if found:
        print("\n".join(found), file=sys.stderr)
        return 1
    try:
        digest = build(Path(argv[0]), server)
    except (OSError, KeyError, ValueError, tarfile.TarError) as error:
        print(f"mcpb: {error}", file=sys.stderr)
        return 1
    print(f"mcpb: {server_version_check.BUNDLE} {version} sha256 {digest}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
