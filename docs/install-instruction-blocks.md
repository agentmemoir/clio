# Install instruction blocks

`clio install --harness <name>` adds a `clio-memory` block to the global instruction file of four harnesses. The block tells the agent that Clio is its memory provider, which tool to call first for a recall question, and how to report a store result.

`clio uninstall --harness <name>` removes the block. `clio uninstall --skill-only` does not change the block.

## Files

| Harness | File | Notes |
| --- | --- | --- |
| Claude Code | `~/.claude/CLAUDE.md` | Under `CLAUDE_CONFIG_DIR` when that is set. |
| Codex | `~/.codex/AGENTS.md` | Under `CODEX_HOME` when that is set. If `AGENTS.override.md` in the same folder holds text, Codex reads that file instead. Install then prints a warning and still writes `AGENTS.md`. |
| OpenCode | `~/.config/opencode/AGENTS.md` | Under `XDG_CONFIG_HOME` when that is an absolute path. |
| Antigravity | `~/.gemini/GEMINI.md` | Antigravity reads at most 24,000 bytes from this file. Install refuses to write a file that would be larger, and the file stays unchanged. |

Cursor, GitHub Copilot and Hermes have no global instruction file that Clio writes. Install writes no instruction file for them.

## Behaviour

- The block sits between `<!-- clio:begin clio-memory -->` and `<!-- clio:end clio-memory -->` lines. Clio does not change text outside those lines.
- A second install leaves the file byte-identical.
- Uninstall removes the block and the blank line before it. Uninstall restores the original bytes of a file that existed before install. A file that Clio created stays, empty.
- A file with a begin marker and no end marker, a duplicate marker, or an end marker before its begin marker is not changed. The install prints the error and exits with code 1. The other harnesses are not affected.
- The block is written after the MCP registration step, even when that step reports an error. The exit code is then 1.
- Each install line shows what happened to the block: created, updated, unchanged, removed, or not present, with the file path.
