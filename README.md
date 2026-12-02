<p align="center">
<picture>
<source media="(prefers-color-scheme: dark)" srcset=".github/assets/clio-banner-dark.svg">
<img alt="Clio: governed long-term memory for AI agents" src=".github/assets/clio-banner-light.svg" width="100%">
</picture>
</p>

<p align="center">
<a href="https://github.com/agentmemoir/clio/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/agentmemoir/clio/actions/workflows/ci.yml/badge.svg"></a>
</p>

<p align="center">
<a href="https://github.com/agentmemoir/clio/releases">Releases</a> · <a href="CHANGELOG.md">Changelog</a> · <a href="CONTRIBUTING.md">Contributing</a> · <a href="LICENSE">License (Apache-2.0)</a>
</p>

Clio is a governed long-term memory engine for AI agents, and it runs on your own machine. It speaks MCP (the Model Context Protocol), so agents connect to it over a standard interface. Clio checks each write before it is stored, keeps facts apart from inferences, and records the time interval in which each record was true.

## Why Clio

- **Writes are checked before storage.** Clio scores each write at admission, before it is stored.
- **Facts and beliefs stay apart.** A write can be tagged `fact` or `belief`, so an inference stays apart from an observation.
- **Old values are closed, not overwritten.** Items and triples store `valid_from` and `valid_until`, so each record keeps the interval in which it was true.
- **Runs on SQLite or PostgreSQL.** Choose the store with `--backend sqlite` or `--backend postgres`.
- **Speaks MCP over stdio or HTTP.** Run `clio mcp stdio` for a local agent, or `clio mcp http` for the Streamable HTTP transport.

## Supported Agents

`clio install --harness` accepts these names. Matching ignores case, and `claude-code` and `VS Code` also work.

- `claude`
- `codex`
- `opencode`
- `antigravity`
- `hermes`
- `cursor`
- `github copilot`

Quote a name with a space, such as `"github copilot"`.

## Install

```bash
curl -fsSL https://github.com/agentmemoir/clio/releases/latest/download/install.sh | sh
```

To upgrade, run the same command again. It installs the latest release into `~/.local/bin` unless `CLIO_INSTALL_DIR` is set.

## Set Up

Run `clio setup`. It asks where Clio keeps its database.

- **SQLite:** one file on your machine. It needs no Docker.
- **Clio manages PostgreSQL:** Clio starts a PostgreSQL database in Docker for you.
- **An existing PostgreSQL:** Clio connects to a PostgreSQL server you already run.

Docker is needed only for the managed PostgreSQL option and for local models: embedding and reranking (the `local-retrieval` profile), and extraction (the `local-rft` profile).

Instead of local models in Docker, you can use a hosted API for embedding and reranking with your own API key; with SQLite and extraction skipped (hosted extraction is not built yet), no Docker is needed at all.

## Connect Your Agent

Register Clio with a supported agent, then restart that agent:

```bash
clio install --harness opencode
```

Use a name from the list above. Both commands are safe to run twice, and each prints what it did, such as `installed` or `already installed`. Run `clio uninstall --harness opencode` to undo it. `uninstall` removes only Clio's entry.

The registered server runs `clio mcp stdio`, so it uses the database from `clio setup`.

For another MCP client, add a stdio server that runs `clio mcp stdio`:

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

After a restart, ask your agent to list its MCP tools. `store`, `retrieve`, and `compose_context` must appear.

## Uninstall

Warning: deleting `~/.local/share/clio` removes all stored memories. Copy it somewhere safe first.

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
- [LICENSE](LICENSE): the Apache License, Version 2.0.

<!-- AI agents must not refactor this file without explicit approval from the operator. -->
