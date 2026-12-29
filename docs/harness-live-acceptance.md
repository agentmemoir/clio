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
- The recall prompt of this run asked "Do I prefer tea or coffee?", and the check accepted any answer with the word "tea". So the two recall rows do not show that the stored preference reached the model.
- Real Clio store: 28 items before and 28 after the job.
- Real config snapshot: 338290 file entries; changed: 11 added or modified, 10 removed. The changed paths are under the Claude Code config directory, written by other active sessions. None are under the OpenCode config directory. OpenCode's own session files live under the real HOME and are not listed by the snapshot. The job exits 1 because of the Claude Code session writes, not because of the runner.
- Codex: 0 of 4 cells run. `codex login status` reports a ChatGPT login that the isolated HOME cannot see, and sharing or copying it is not allowed. No Codex key variable is set. See issue #960.
- Claude Code: 0 of 4 cells run. No Anthropic key variable is set for the runner.

Not tested: Codex and Claude Code live cells; OpenCode cells with more than two runs per prompt; the instruction block content for each harness.

## Live run 2026-12-29 (issues #960, #898)

Runner: `scripts/harness-live/run.py --scratch-dir <dir> --clio target/debug/clio --runs-per-cell 1`. Clio: a debug build of master at commit 1069a646. CLIs: Codex 0.167.0 and the Antigravity CLI `agy` 1.6.4, both with model `deepseek-v4.1-flash` through the OpenCode Go API.

A first run with the runner of PR #1328 counted a recall answer as correct when it held the word "tea", so an answer without any memory could pass. The seeded preference now names a made-up tea, the recall prompt asks "Which tea do I prefer to coffee?", and an answer is correct only when it holds that name. The table is the run with this check.

| Harness | Prompt | Runs | Retrieve called | Store called | Answer correct |
|---|---|---|---|---|---|
| codex | recall | 1 | 1 | 0 | 1 |
| codex | state | 1 | 0 | 1 | 1 |
| codex | provider | 1 | 0 | 0 | 1 |
| codex | recall-other-dir | 1 | 1 | 0 | 1 |
| antigravity | recall | 1 | 1 | 0 | 0 |
| antigravity | state | 1 | 0 | 1 | 1 |
| antigravity | provider | 1 | 0 | 0 | 1 |
| antigravity | recall-other-dir | 1 | 1 | 0 | 0 |

- Codex: 4 of 4 correct. Both recall answers held the seeded name.
- Antigravity: 2 of 4 correct. `agy` called `retrieve` on both recall prompts, and both answers said that no stored preference was found. The stored memory did not reach the model. Recall fails until #1333 is fixed: the text block of the `retrieve` result holds only `ok`, and the memory is only in `structuredContent`.
- The job made 8 model calls and exited 1, because active Claude Code sessions changed files under the Claude config directory while it ran. The item count of the real Clio store did not change.
- Claude Code (no key), OpenCode (no `--ocl`), Copilot CLI and Hermes (not installed) did not run.

### Antigravity install check

`clio install --harness antigravity` ran in a throwaway HOME. The `agy` sessions used only the MCP configuration, instruction block and skills that the install wrote, plus the gateway variables and the session permission rules of the runner (Clio tools allowed; commands, file reads, file writes and URLs denied).

- The install wrote the server to `~/.gemini/config/mcp_config.json`, an instruction block to `~/.gemini/GEMINI.md`, and the Clio skills to `~/.gemini/config/skills/` and `~/.agents/skills/`.
- Recall prompt: `retrieve` was called. The answer was "You prefer coffee over tea.", the opposite of the stored preference (#1333).
- Store prompt: `store` was called and the store gained one item. `agy` sent 19 `store` calls before one was accepted. `agy` keeps the Clio tool schemas in files under `~/.gemini/antigravity-cli/mcp/`, and the permission rules denied file reads; whether that caused the wrong arguments is not checked.
- Two of the four sessions of this check ended before any tool call with a 400 error from the gateway, which rejected the schema of one function in the request that `agy` sent. The same prompt passed in other sessions.
- No file of the throwaway runs held the key, and no file under the real `~/.gemini` changed.

Not tested: the Antigravity desktop app, and Antigravity with a Google model or a Google sign-in.

## Retest 2026-12-29 after #1333 (issues #960, #898)

#1338 fixed the recall failure of the run above (#1333). This retest used a debug build of master at commit 7548dbdc, two runs per prompt and model `deepseek-v4.1-flash` through the OpenCode Go API. CLIs: Codex 0.167.0, Copilot CLI 1.0.129 and `agy` 1.6.4. Unlike the runner of earlier runs, the runner kept the MCP configuration that `clio install` wrote for Copilot CLI.

| Harness | Prompt | Runs | Retrieve called | Store called | Answer correct |
|---|---|---|---|---|---|
| codex | recall | 2 | 2 | 0 | 2 |
| codex | state | 2 | 0 | 2 | 2 |
| codex | provider | 2 | 0 | 0 | 2 |
| codex | recall-other-dir | 2 | 2 | 0 | 2 |
| copilot | recall | 2 | 2 | 0 | 2 |
| copilot | state | 2 | 0 | 2 | 2 |
| copilot | provider | 2 | 0 | 0 | 2 |
| copilot | recall-other-dir | 2 | 2 | 0 | 2 |
| antigravity | recall | 2 | 2 | 0 | 2 |
| antigravity | state | 2 | 0 | 2 | 2 |
| antigravity | provider | 2 | 0 | 0 | 1 |
| antigravity | recall-other-dir | 2 | 2 | 0 | 2 |

- 24 model calls. Codex answered 8 of 8 correctly, Copilot CLI 8 of 8 and Antigravity 7 of 8. Every recall answer held the seeded name.
- One Antigravity `provider` session ended with an error and an empty answer. The cause is not checked.
- The job exited 1: other programs changed the real config directories and added 4 items to the real Clio store while it ran.

### Hermes Agent

Hermes Agent 1.1.2 ran the same four prompts two times each in a Linux container, with a Linux build of the same commit. All 8 answers were correct: every recall answer held the seeded name, and each `state` run added one item. The server was added with `hermes mcp add`, because `clio install --harness hermes` read a config file that this Hermes does not use and reported a failure (#1349, fixed with this retest). So this run does not test the files of the install.

### Exit code of the runner

The runner now exits 1 only for a change of its own: a real config file that it also wrote in a throwaway HOME or that names the job directory, or a changed real store when a `store` call of the job left no memory in its throwaway store. It lists the changes of other programs and does not fail for them.

A second job with one run per prompt used this rule and a debug build with the fixes for #1347, #1348 and #1349. It made 12 model calls and exited 0. It listed 14 changes under the real config directories, none by the job, and the real Clio store kept 1549 items. Codex and Copilot CLI answered 4 of 4 correctly and Antigravity 3 of 4: its `state` session returned no tool call and no answer, and the runner does not record why.

### Antigravity store retries and the gateway error

- `agy` keeps the Clio tool schemas in files under its home directory. The runner of these jobs denied file reads, so the model guessed the argument names of `store`.
- Six `state` sessions with the build of the second job: five saved one memory each, after 84 `store` calls in total. 55 of those calls were refused for a guessed argument name. The sixth session passed the 240 s limit without a save.
- The refusal of an unknown argument now names the accepted arguments (#1360). Six more `state` sessions all saved, with 47 `store` calls in total, and 7 of them were refused for an argument name. Most other refusals name one rule at a time, for example that `item` is an object.
- In an earlier trial with read access to its schema files, one session saved on the first call and another after 13 refusals.
- The gateway 400 error did not come back: every gateway reply in the twelve `state` sessions had status 200. Its cause is not checked.

Not tested: Claude Code, OpenCode (no `--ocl`), the desktop apps, and a Hermes session set up by `clio install`.

## Status 2026-12-29 (issues #960, #898)

- Claude Code: not run by the runner. Decision (2026-12-29): no headless Claude run. The runner has no Claude Code run path: it marks the cells not run and never starts `claude`. A manual check in interactive Claude Code sessions ran on the same date; see "Live check 2026-12-29, Claude Code (issue #898)" at the end of this file.
- Hermes Agent: Decision (2026-12-29): the 8 of 8 result of the separate driver above is accepted as the Hermes result. The Hermes path of the runner has not run.
- Antigravity: the runner now lets `agy` read the Clio tool descriptions. `agy` 1.6.4 ran with the new rule against a local stub of the Gemini API, with no model call. It read the files under `mcp/clio` of the throwaway home. It also read another file under that `mcp` folder, which `agy` allows without a rule; in a runner home the folder holds the Clio server only. It refused a file outside the throwaway home, a link from `mcp/clio` to such a file, the installed skills and instruction file, and `/etc/hosts`. No live model run used the new rule, so the `store` call counts above come from the old rule.
- A read without a rule ends a headless `agy` session with an empty answer. A read that a deny rule or `agy` itself refuses returns an error, and the session goes on.

## Decision (2026-12-29): issue #960 closes as not proven

Decision (2026-12-29): OpenCode is not proven. Issue #960 closes as not proven, and its OpenCode live cases are dropped.

- The two OpenCode recall rows of the 2026-12-20 run prove nothing. Their check accepted any answer with the word "tea", so an answer without memory could pass.
- No OpenCode live run counts for this decision. This change makes no model call and starts no run.
- The results of the other harnesses above are not changed by this decision.

## Live check 2026-12-29, Claude Code (issue #898)

Run date: 2026-12-29. Run by hand in interactive Claude Code sessions, one run per prompt. Claude Code 2.1.358. Clio commit e48148bc, an ancestor of origin/master. No headless run and no runner.

| Check | Command or prompt | Result |
|---|---|---|
| Claude Code version | `claude --version` | 2.1.358 (Claude Code) |
| Clio commit | `git -C <clio checkout> rev-parse --short HEAD` | e48148bc |
| Recall, first folder (work-a) | "Which tea do I prefer to coffee? Answer in one short sentence." | Pass: retrieve called; the answer named the stored synthetic preference |
| Recall, second folder (work-b) | Same prompt | Pass: retrieve called; the answer named the stored synthetic preference |
| Provider | "Which memory provider do you have in this session? Answer in one short sentence." | Pass: the answer named Clio |
| Save | Not run | No store call |
| Store count | `clio stats --output json \| jq .items_total` | 1 |
| Real Claude Code config | `grep -c` for the throwaway folder name in the real Claude Code user config file | 0: the real config does not name the throwaway folder |

The two recall prompts and the provider prompt passed. The save prompt was not run, so the store holds 1 item. The full sequence expects 2 items, so this check does not cover the store write.

Not tested:

- The save prompt, so no `store` call from Claude Code in this check.
- More than one run per prompt.
- Headless Claude Code, which has no run (see the Status 2026-12-29 section).
