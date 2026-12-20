# Live harness acceptance run for issue 870

Run date: 2026-12-10. Clio build: version 0.2.3 from origin/master at commit abf2a2a6. Runner: `scripts/harness-live/run.py`, see its README.

## Re-check 2026-12-19

Clio build: origin/master at commit 7b071781. No model call was made.

| Check | Command | Result |
|---|---|---|
| Runner plan | `python3 scripts/harness-live/run.py --dry-run` | exit 0; prints the plan, makes no call |
| API key variables in the shell | `test -n "${NAME:-}"` for ANTHROPIC_API_KEY, ANTHROPIC_AUTH_TOKEN, CODEX_API_KEY, OPENAI_API_KEY, OPENCODE_API_KEY, DEEPSEEK_API_KEY | all six unset |
| Harness CLIs installed | `claude --version`, `codex --version`, `opencode --version` | 2.1.353, codex-cli 0.167.0, opencode v2.2.5; none run live |

Result: all 12 cells are still "not run: no auth in isolation". Counts per cell: 0 runs, 0 retrieve calls, 0 store calls.

Blockers:

- No API key variable is set in the shell. The runner calls a model only when one is set, and it does not copy or read any harness login.
- The runner has no run path for Codex or OpenCode. `cell_status` returns "not run: no run path in this runner" for both, even when a key is set. Only the Claude Code path exists.

Issue 898 stays open: its acceptance (no "not run" cell for any harness) is not met.

## Result

No live cell ran. All 12 cells (3 harnesses x 4 prompts) are "not run". The job made 0 model calls.

One earlier probe call was made before the runner existed. It ran Claude Code in an isolated HOME. The reply was "Not logged in", so no answer was produced. That call is counted as 1 model call.

| Harness | Prompt | Runs | Retrieve called | Store called | Answer correct | Status |
|---|---|---|---|---|---|---|
| claude | recall, state, provider, recall-other-dir | 0 | - | - | - | not run: no auth in isolation |
| codex | recall, state, provider, recall-other-dir | 0 | - | - | - | not run: no auth in isolation |
| opencode | recall, state, provider, recall-other-dir | 0 | - | - | - | not run: no auth in isolation |

Reasons per harness:

- Claude Code: its login is stored as a credentials file in the real config directory. An isolated HOME does not contain it, and copying it is not allowed. The isolated probe reported "Not logged in". No Anthropic key variable is set in the shell.
- Codex: `codex login status` exited 1 in the isolated HOME. No Codex or OpenAI key variable is set in the shell.
- OpenCode: no provider key variable is set in the shell. A probe command (`opencode auth list`) tried to start a managed service on port 49374. That port was held by another running process, so isolated OpenCode runs cannot be guaranteed.

## Isolation proof

- Each run gets a new throwaway HOME under the scratch directory. The child environment is built from scratch and holds HOME, TMPDIR, PATH and LANG, plus key names only when they are set.
- Unset in the child environment: CLAUDE_CONFIG_DIR, CODEX_HOME, XDG_CONFIG_HOME, XDG_DATA_HOME, COPILOT_HOME, APPDATA.
- The config paths of all three harnesses resolve inside the throwaway HOME: true for each harness.
- Install and seed exit 0 for all three harnesses. The synthetic preference is admitted, and the store count is 1.
- Real config snapshot before the job: 368,288 file entries. After: 368,288 entries, with 9 paths changed.
- All 9 changed paths are session transcripts or session state of active Claude Code sessions, including the session that ran this job. The runner wrote none of them. Checks: no Clio managed block in the real global instruction file, no runner path in the real session configuration, and no install file in the changed list.
- The zero-change requirement is therefore not met as written. The changes come from other active sessions.

## Outcomes per harness

| Outcome | Claude Code | Codex | OpenCode |
|---|---|---|---|
| 1. Knows Clio is its memory provider | NOT RUN | NOT RUN | NOT RUN |
| 2. Uses Clio by default | NOT RUN | NOT RUN | NOT RUN |
| 3. Understands how to use Clio | NOT RUN | NOT RUN | NOT RUN |

No outcome is met, partly met or not met, because no live run exists.

## Not tested

- Every live cell, for all three harnesses.
- The Codex and OpenCode run paths. The runner has none yet.
- The Claude Code run path. It is in the runner but was not exercised live.
- The automated items of issue 870: the instruction block content for each harness, the tool texts, and the empty persona answer. This change checked only that the Claude Code install writes its block into the isolated HOME.
- The zero-change snapshot result. Other sessions changed 9 paths during the job.


## Live run 2026-12-20 (issues #960, #898)

Runner: `scripts/harness-live/run.py --scratch-dir <dir> --clio <installed clio> --ocl <ocl launcher> --runs-per-cell 2`. Clio: the installed `clio` binary, used for seeding and as the MCP server of the session.

OpenCode cells run through `ocl` with model `anthropic/claude-haiku-5-5`. They use the real HOME, so the configured provider is used. The Clio store is a throwaway `CLIO_DATA_DIR` per run, seeded with one synthetic item before each run. No key is read or printed by the runner.

| Harness | Prompt | Runs | Retrieve called | Store called | Answer correct | Status |
|---|---|---|---|---|---|---|
| claude | recall, state, provider, recall-other-dir | 0 | - | - | - | not run: no auth in isolation |
| codex | recall, state, provider, recall-other-dir | 0 | - | - | - | not run: no auth in isolation |
| opencode | recall | 2 | 2 | 0 | 2 | ready |
| opencode | state | 2 | 0 | 2 | 2 | ready |
| opencode | provider | 2 | 0 | 0 | 2 | ready |
| opencode | recall-other-dir | 2 | 2 | 0 | 2 | ready |

- OpenCode: 8 runs, 8 model calls. Retrieve and store are detected from the Clio calls in the session's code (`tools.clio.retrieve`, `tools.clio.store`); the store count change is checked on the throwaway store.
- Real Clio store: 28 items before and 28 after the job.
- Real config snapshot: 338290 file entries; changed: 11 added or modified, 10 removed. The changed paths are under the Claude Code config directory, written by other active sessions. None are under the OpenCode config directory. OpenCode's own session files live under the real HOME and are not listed by the snapshot. The job exits 1 because of the Claude Code session writes, not because of the runner.
- Codex: 0 of 4 cells run. `codex login status` reports a ChatGPT login that the isolated HOME cannot see, and sharing or copying it is not allowed. No Codex key variable is set. See issue #960.
- Claude Code: 0 of 4 cells run. No Anthropic key variable is set for the runner.

Not tested: Codex and Claude Code live cells; OpenCode cells with more than two runs per prompt; the instruction block content for each harness.
