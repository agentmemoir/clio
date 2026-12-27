#!/usr/bin/env python3
"""Fail when `server.json`, the MCP Registry metadata, does not describe the version in `Cargo.toml`.

Its `version` must be the workspace version, and its one package must be the MCPB bundle that the release of that version publishes. The file hash exists only once the release has built the bundle, so a `fileSha256` in the tree is refused: `scripts/mcpb_bundle.py` writes it into the copy attached to the release.

Exit codes: 0 the file agrees, 1 it does not.
"""

from __future__ import annotations

import json
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BUNDLE = "clio.mcpb"


def package(version: str) -> dict:
    """The package entry `server.json` must hold for this version."""
    return {
        "registryType": "mcpb",
        "identifier": f"https://github.com/agentmemoir/clio/releases/download/v{version}/{BUNDLE}",
        "transport": {"type": "stdio"},
    }


def problems(server: dict, version: str) -> list[str]:
    out = []
    if server.get("version") != version:
        out.append(f"server.json says {server.get('version')}, but Cargo.toml says {version}")
    if server.get("packages") != [package(version)]:
        out.append(f"`packages` in server.json must be exactly {json.dumps([package(version)])}")
    return out


def load() -> tuple[dict, str]:
    """`server.json` and the workspace version."""
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    server = json.loads((ROOT / "server.json").read_text(encoding="utf-8"))
    return server, manifest["workspace"]["package"]["version"]


def main() -> int:
    server, version = load()
    found = problems(server, version)
    for problem in found:
        print(f"server-version: {problem}")
    if found:
        return 1
    print(f"server-version: server.json names clio {version} and its bundle")
    return 0


if __name__ == "__main__":
    sys.exit(main())
