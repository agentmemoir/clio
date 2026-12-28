<p align="center"><img src="docs/assets/banner.jpg" alt="Clio: governed long-term memory for AI agents" width="100%"></p>

<p align="center">Runs on your machine. Connects to your agent over MCP.</p>

<p align="center"><a href="https://github.com/agentmemoir/clio/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/agentmemoir/clio/actions/workflows/ci.yml/badge.svg"></a> <a href="https://github.com/agentmemoir/clio/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/agentmemoir/clio?include_prereleases&amp;sort=semver"></a> <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/github/license/agentmemoir/clio"></a></p>

Clio is an AI agent memory server written in Rust.

Your agent forgets everything when a session ends. Clio gives it a memory that stays: the agent stores what it learns, such as your conventions, decisions, and preferences, and gets the relevant parts back in later sessions. Clio checks every write before it is stored, keeps observed facts apart from inferred beliefs, and records when each one was true.

Clio speaks MCP (the Model Context Protocol), so it works with Claude Code, Codex, OpenCode, Cursor, GitHub Copilot, Antigravity, Hermes, and any other MCP client.

**Status:** Clio is pre-1.0. Commands and interfaces may still change between releases.

## Quick Start

<p><img src="docs/assets/demo.gif" alt="Two terminal sessions. In session 1, clio remember stores the sentence: We ship on Tuesdays, never Fridays. In session 2, clio recall asks when do we ship and gets the same sentence back." width="816"></p>

You need macOS on Apple Silicon or Linux on x86_64 or arm64. Docker is optional.

### 1. Install Clio

```bash
curl -fsSL https://agentmemoir.com/s/clio/install.sh | sh
```

The installer puts `clio` in `~/.local/bin`. Set `CLIO_INSTALL_DIR` to install somewhere else.

### 2. Choose Where Memories Live

```bash
clio setup
```

Pick SQLite for the shortest path: one file on your machine, no Docker. Setup then asks how to run the embedding, reranking, and extraction models; [Setup Options](#setup-options) explains each choice.

### 3. Connect Your Agent

Run the command for your agent, then restart the agent.

| Agent | Command | What Clio changes |
| --- | --- | --- |
| Claude Code | `clio install --harness claude` | Runs `claude mcp add` at user scope (`~/.claude.json`) |
| Codex | `clio install --harness codex` | Runs `codex mcp add` (`~/.codex/config.toml`) |
| OpenCode | `clio install --harness opencode` | Runs `opencode mcp add --global` (`~/.config/opencode/opencode.json`) |
| Cursor | `clio install --harness cursor` | Writes `~/.cursor/mcp.json` |
| GitHub Copilot | `clio install --harness "github copilot"` | Writes the VS Code user `mcp.json` when the VS Code user folder holds anything besides `mcp.json` and Clio's backups of it, otherwise `mcp-config.json` in the Copilot home (`~/.copilot`). Uninstall removes the entry from whichever file holds it |
| Antigravity | `clio install --harness antigravity` | Runs `agy mcp add` (`~/.gemini/config/mcp_config.json`) |
| Hermes | `clio install --harness hermes` | Runs `hermes mcp add` (`~/.hermes/config.yaml`) |

Names ignore case, and `claude-code` and `vs code` also work. Install also writes the `clio-mcp` skill package into the agent's skill folder. Both `clio install` and `clio uninstall --harness <name>` are safe to run twice: each prints what it did, such as `installed` or `already installed`, and `uninstall` removes only Clio's entry.

The registered server runs `clio mcp stdio`, so it uses the database you chose in `clio setup`.

Claude Code can also get Clio as a plugin instead of `clio install --harness claude`: run `/plugin install clio --marketplace agentmemoir/clio` in a session. The plugin adds the MCP server and the Clio skills, and recalls stored memory when a session starts. It needs `clio` on your `PATH`.

### 4. Check the Connection

Ask your agent to list its MCP tools. `store`, `retrieve`, and `compose_context` must appear. From here on, the agent decides what to store and when to recall it.

### 5. Try It From the Shell

The same operations are CLI commands: `clio remember` calls `store`, and `clio recall` calls `retrieve`. Every memory needs a category: `task_spec`, `schema`, `tool_config`, `output_constraint`, or `persona`. This run used a fresh SQLite database with no embedding model, so recall matched by keyword (output trimmed):

```console
$ clio remember "Run the test suite with cargo nextest run, not cargo test." \
    --category tool_config
stored itm-cli-411599000-75803 (admission_score 0.7)

$ clio remember "The user prefers release notes under 300 words." \
    --category output_constraint \
    --epistemic-kind belief \
    --source-type agent_inferred
stored itm-cli-538411000-75805 (admission_score 0.7958333333333334)

$ clio recall "release notes"
Results for: release notes

  1. The user prefers release notes under 300 words.   [lexical match]   score 0.0088
     id: itm-cli-538411000-75805  category: output_constraint  epistemic_kind: belief  kind: semantic
```

The first memory is a fact; the second is a belief the agent inferred, and it stays marked as one. Run `clio help` for every command.

## How It Works

```mermaid
flowchart TD
agent["Your agent"] -->|"MCP: stdio or HTTP"| server["Clio MCP server"]
server -->|"store"| admission["Admission<br/>category, score, duplicates"]
admission -->|"admitted"| db[("SQLite or PostgreSQL<br/>fact or belief<br/>valid_from, valid_until")]
admission -.->|"rejected, with a reason"| server
server -->|"retrieve"| ranking["Hybrid ranking<br/>keyword, embedding, reranker"]
server -->|"compose_context"| context["Context block<br/>within a token budget"]
ranking --> db
ranking -->|"best matches"| context
```

1. Your agent calls Clio's MCP tools over stdio or Streamable HTTP.
2. Every `store` passes admission first. A write outside the category list, below the score threshold, or identical to a stored memory is rejected with a reason and not stored.
3. Admitted memories are stored with their kind (fact or belief) and a validity interval. A memory that stops being true has its interval closed; it is not deleted.
4. `retrieve` ranks memories by keyword match, embedding similarity, and an optional reranker. `compose_context` packs the best matches into a block that fits a token budget.

## Features

- **Writes are scored before storage.** Admission scores each write on utility, confidence, novelty, and a per-type prior, and rejects exact duplicates.
- **Facts and beliefs stay apart.** Each memory is a `fact` (the default) or a `belief`, and a belief names its source: `user_stated`, `agent_inferred`, or `third_party`.
- **History is kept.** Memories carry `valid_from` and `valid_until`. `clio invalidate` closes an item's validity and never deletes it, and `--as-of` asks what was true at a past time.
- **Context within a budget.** `compose_context` returns a context block sized to the token budget you pass.
- **SQLite or PostgreSQL.** Start on one SQLite file; move to PostgreSQL in Docker or to a server you already run.
- **MCP over stdio or HTTP.** `clio mcp stdio` serves one local agent; `clio mcp http` serves the Streamable HTTP transport, bound to `127.0.0.1` unless you choose an address.
- **Local first.** Clio and its database run on your machine. Models run there too, in Docker, unless you pick a hosted API in `clio setup`.

## Setup Options

`clio setup` asks where to keep the database:

| Choice | What it is | Docker |
| --- | --- | --- |
| SQLite | One file on your machine | Not needed |
| Clio-managed PostgreSQL | Clio creates the database and starts it in Docker | Needed |
| Existing PostgreSQL | Clio connects to a PostgreSQL server you already run | Not needed |

It then asks how to run the models. Embedding and reranking run locally in Docker (the `local-retrieval` profile), or through a hosted API with your own key. Extraction, which pulls facts and subjects out of notes, runs locally in Docker (the `local-rft` profile); hosted extraction is not available yet. With SQLite, hosted embedding and reranking, and extraction skipped, you need no Docker at all.

## Other MCP Clients

For an MCP client without a `clio install` command, add a stdio server that runs `clio mcp stdio`:

```json
{
  "mcpServers": {
    "clio": {
      "command": "clio",
      "args": ["mcp", "stdio"]
    }
  }
}
```

For a client that connects over the network, run `clio mcp http`. See `clio mcp http --help` for binding and token options.

## Upgrade and Uninstall

To upgrade, run the install command again. It replaces the binary in `~/.local/bin`, or in `CLIO_INSTALL_DIR` when set.

To remove Clio from an agent, run `clio uninstall --harness <name>` with the name from the table above.

Warning: with the default SQLite store, `~/.local/share/clio` holds every stored memory; with PostgreSQL, the memories are in the database, not in that folder. With either store, copy the folder somewhere safe before you delete it. Then remove Clio itself:

```bash
rm ~/.local/bin/clio
rm -r ~/.local/share/clio
```

## Learn More

- [PHILOSOPHY.md](PHILOSOPHY.md): the beliefs and hard lines behind Clio's design.
- [docs/README.md](docs/README.md): reference documents for operators and maintainers.
- [CHANGELOG.md](CHANGELOG.md): what changed in each release.
- [CONTRIBUTING.md](CONTRIBUTING.md): how to contribute.
- [docs/release-signing.md](docs/release-signing.md): how the installer checks release signatures.
- [LICENSE](LICENSE): Apache License 2.0.

<!-- AI agents must not refactor this file without explicit approval from the operator. -->
