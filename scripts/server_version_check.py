#!/usr/bin/env python3
"""Fail when `server.json`, the MCP Registry metadata, names another version than `Cargo.toml`.

Exit codes: 0 the versions agree, 1 they differ.
"""

from __future__ import annotations

import json
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def main() -> int:
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    server = json.loads((ROOT / "server.json").read_text(encoding="utf-8")).get("version")
    if server != manifest:
        print(f"server-version: server.json says {server}, but Cargo.toml says {manifest}")
        return 1
    print(f"server-version: server.json names clio {manifest}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
