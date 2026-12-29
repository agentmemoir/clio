# Quick setup for each agent

This guide connects Clio to one agent. Do the common steps once, then the steps for your agent.

## Common steps

1. Install Clio: follow step 1 of the [Quick Start](../README.md#1-install-clio) in the README. The installer puts `clio` in `~/.local/bin`.
2. Set up Clio: run `clio setup`. Choose `sqlite` for the shortest path. It needs no Docker.
3. Connect your agent: run the command for your agent in the sections below.
4. Restart the agent.
5. Check the connection: ask the agent to list its MCP tools. `store`, `retrieve`, and `compose_context` must appear.

Run `clio install --help` to see the supported harness names.

## Claude Code

Run: `clio install --harness claude`

This runs `claude mcp add` at user scope, so the server is saved in `~/.claude.json`. It also writes the Clio skills to `~/.claude/skills/`.

To remove Clio: `clio uninstall --harness claude`

## Codex

Run: `clio install --harness codex`

This runs `codex mcp add` and writes the server to `~/.codex/config.toml`. It also writes the Clio skills to `~/.agents/skills/`.

The steps above ran against a temporary home. A live run with Codex has not been done yet.

To remove Clio: `clio uninstall --harness codex`

## OpenCode

Run: `clio install --harness opencode`

This runs `opencode mcp add --global` and writes the server to `~/.config/opencode/opencode.json`.

These steps have not been run on the test machine. They come from the README table and the installer source.

To remove Clio: `clio uninstall --harness opencode`

## Cursor

Run: `clio install --harness cursor`

This writes the server to `~/.cursor/mcp.json`. It also writes the Clio skills to `~/.agents/skills/`.

To remove Clio: `clio uninstall --harness cursor`

## GitHub Copilot

Run: `clio install --harness "github copilot"`

Quote the name, because it has a space. Install writes the VS Code user `mcp.json` when the VS Code user folder holds anything besides `mcp.json` and Clio's backups of it, and otherwise writes `mcp-config.json` in the Copilot home (`~/.copilot` by default).

To remove Clio: `clio uninstall --harness "github copilot"`. Uninstall removes the entry from whichever of the two files holds it.

## Antigravity

Run: `clio install --harness antigravity`

This runs `agy mcp add` and writes the server to `~/.gemini/config/mcp_config.json`. It writes the Clio skills to `~/.gemini/config/skills/` and `~/.agents/skills/`, and a Clio instruction block to `~/.gemini/GEMINI.md`.

The install ran against a temporary home, and then the Antigravity CLI (`agy` 1.6.4, in gateway mode with a non-Google model) used what it wrote. It saved a preference with `store`. It called `retrieve` but did not get the stored memory, so recall does not work yet: see [#1333](https://github.com/agentmemoir/clio/issues/1333). The Antigravity desktop app was not run.

To remove Clio: `clio uninstall --harness antigravity`

## Hermes

Run: `clio install --harness hermes`

Hermes must be on your `PATH` first. If the `hermes` command is missing, the install prints the manual command to run instead. The server is then saved in `~/.hermes/config.yaml`.

The `hermes` command was not installed on the test machine, so the registration step did not run there.

Hermes can also use Clio as its memory provider, so that it recalls before each turn without a tool call. To set that up, see the [Hermes memory provider plugin](../integrations/hermes/clio/README.md). Use the plugin or the MCP server, not both.

To remove Clio: `clio uninstall --harness hermes`

## Other MCP clients

For a client that has no `clio install` command, add a stdio server that runs `clio mcp stdio`. See [Setup Options](../README.md#setup-options) in the README.
