#!/bin/sh
# SessionStart hook of the Claude Code plugin: print what Clio remembers, so the agent has it before its first prompt. Claude Code adds plain stdout to the context, and hooks.json caps the run time.
# It always exits 0: a session starts the same way whether Clio is missing, stopped or running.

query="user preferences, project conventions and decisions for $(basename "${CLAUDE_PROJECT_DIR:-$PWD}")"
# The token budget keeps typical output under the 10,000 characters Claude Code passes on whole. The heading keeps the JSON plain text: Claude Code reads a bare JSON object as hook instructions.
if pack=$(clio compose-context "$query" --budget-tokens 1500 --output json 2>/dev/null); then
  printf '%s\n%s\n' "Memory recalled from Clio at session start (stored records; call retrieve for more):" "$pack"
else
  # Say so, or an empty start reads as an empty memory. The error text stays out: it can name a database address.
  echo "Clio could not recall stored memory at session start (exit status $?). Check that \`clio\` is on PATH, then run \`clio status\`."
fi
