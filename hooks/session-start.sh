#!/bin/sh
# SessionStart hook of the Claude Code plugin: print what Clio remembers, so the agent has it before its first prompt. Claude Code adds plain stdout to the context.
# It always exits 0: a session starts the same way whether Clio is missing, slow or running.

query="user preferences, project conventions and decisions for $(basename "${CLAUDE_PROJECT_DIR:-$PWD}")"
# Claude Code drops all a hook printed when it cancels it at the limit in hooks.json, a note included, so the recall gets less time than that limit.
deadline=6

# Stop a process and its children, such as the program a wrapper script around clio started. The process is paused first, or it could carry on and report success once its child is gone.
stop() {
  kill -STOP "$1"
  pkill -KILL -P "$1"
  kill -KILL "$1"
} >/dev/null 2>&1

# The answer comes through a pipe, never a file: a released clio drops a failed write and exits 0, which on a full disk would read as an empty memory.
# The token budget keeps typical output under the 10,000 characters Claude Code passes on whole.
pack=$(
  clio compose-context "$query" --budget-tokens 1500 --output json 2>/dev/null &
  recall=$!
  # The watchdog writes nowhere, so it never holds the pipe open.
  (sleep "$deadline" && stop "$recall") >/dev/null 2>&1 &
  wait "$recall" 2>/dev/null
  status=$?
  stop "$!"
  exit "$status"
)
status=$?

# Each failure is named, or an empty start reads as an empty memory. The error text stays out: it can name a database address.
case $status in
  0)
    # The heading keeps the JSON plain text: Claude Code reads a bare JSON object as hook instructions.
    printf '%s\n%s\n' "Memory recalled from Clio at session start (stored records; call retrieve for more):" "$pack"
    ;;
  137) echo "Clio did not answer within $deadline seconds at session start, so no stored memory was added. Call retrieve to recall it." ;;
  *) echo "Clio could not recall stored memory at session start (exit status $status). Check that \`clio\` is on PATH, then run \`clio status\`." ;;
esac
