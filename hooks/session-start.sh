#!/bin/sh
# SessionStart hook of the Claude Code plugin: print what Clio remembers, so the agent has it before its first prompt. Claude Code adds plain stdout to the context.
# It always exits 0: a session starts the same way whether Clio is missing, slow or running.

query="user preferences, project conventions and decisions for $(basename "${CLAUDE_PROJECT_DIR:-$PWD}")"
# Claude Code drops all a hook printed when it cancels it at the limit in hooks.json, a note included, so the recall gets less time than that limit.
deadline=3

# clio answers into a file that is removed before clio starts: a child that outlives the kill cannot hold the hook open, and no recalled memory stays on disk.
answer=$(mktemp "${TMPDIR:-/tmp}/clio-recall.XXXXXX" 2>/dev/null) && exec 3>"$answer" 4<"$answer" && rm -f "$answer" || {
  echo "Clio could not recall stored memory at session start (no temporary file). Call retrieve to recall it."
  exit 0
}
# The token budget keeps typical output under the 10,000 characters Claude Code passes on whole.
clio compose-context "$query" --budget-tokens 1500 --output json >&3 2>/dev/null &
recall=$!
# The watchdog writes nowhere, so the sleep it leaves behind never delays the session.
(sleep "$deadline" && kill -9 "$recall") >/dev/null 2>&1 &
watchdog=$!
wait "$recall" 2>/dev/null
status=$?
# The wait keeps the shell from reporting the stopped watchdog on stderr.
kill "$watchdog" 2>/dev/null
wait "$watchdog" 2>/dev/null

# Each failure is named, or an empty start reads as an empty memory. The error text stays out: it can name a database address.
case $status in
  0)
    # The heading keeps the JSON plain text: Claude Code reads a bare JSON object as hook instructions.
    printf '%s\n%s\n' "Memory recalled from Clio at session start (stored records; call retrieve for more):" "$(cat <&4)"
    ;;
  137) echo "Clio did not answer within $deadline seconds at session start, so no stored memory was added. Call retrieve to recall it." ;;
  *) echo "Clio could not recall stored memory at session start (exit status $status). Check that \`clio\` is on PATH, then run \`clio status\`." ;;
esac
