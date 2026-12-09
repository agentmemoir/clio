# Live harness acceptance run for issue 870

Run date: 2026-12-10. Clio build: version 0.2.3 from origin/master at commit abf2a2a6. Runner: `scripts/harness-live/run.py`, see its README.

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
