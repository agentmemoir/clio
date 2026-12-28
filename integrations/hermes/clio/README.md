# Clio memory provider for Hermes Agent

This plugin makes [Clio](https://github.com/agentmemoir/clio) the memory provider of Hermes Agent. Before each turn, Hermes recalls from Clio with your prompt. The model also gets two tools, `clio_recall` and `clio_remember`. Every write goes through the Clio admission gate, and a rejected write returns its reason.

The plugin does not store your conversation. Only a call to `clio_remember` writes.

## Requirements

- Hermes Agent 1.1.0 or later.
- The `clio` command on `PATH` or in `~/.local/bin`. See the [Clio install steps](https://github.com/agentmemoir/clio#readme).

## Set up

1. Install Clio and run `clio setup`.
2. Copy this directory to `$HERMES_HOME/plugins/clio`.
3. Run `hermes memory setup` and select `clio`.

The one setting is the memory bank, `default` when you set none. Hermes saves it in `$HERMES_HOME/clio.json`. Give each profile its own bank to keep their memories apart.

If `clio install --harness hermes` added Clio to Hermes as an MCP server, run `clio uninstall --harness hermes`. With both, the model sees two sets of memory tools.

## What the plugin does on your machine

- It runs the local `clio` command. It starts no background process and makes no network request of its own.
- Your prompt (the first 4000 characters) is the recall query. The prompt and each saved statement are command arguments, so other users of the same machine can see them in the process list while the command runs.
- Clio can call the embedding, reranking and extraction services that you set in `clio setup`. If those are online services, text goes to them.
- Clio keeps its store outside `HERMES_HOME`, so `hermes backup` does not include it. Back it up with `clio backup`.
