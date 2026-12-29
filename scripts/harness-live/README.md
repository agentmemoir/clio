# Harness live acceptance runner

`run.py` runs the live checks from issue #870 for each agent harness. It checks whether a harness calls Clio for recall and for a stated preference, and whether it names Clio as its memory provider.

## Commands

Build the binary first:

```sh
cargo build --locked -p clio
```

Test the runner. No harness CLI starts and no model is called:

```sh
make scripts-check-harness-live
```

Print the plan. This makes no call, installs nothing and writes no file:

```sh
python3 scripts/harness-live/run.py --dry-run
```

Run the job:

```sh
python3 scripts/harness-live/run.py --scratch-dir <empty scratch directory>
```

Options:

- `--runs-per-cell N`: runs per harness and prompt. Default 2.
- `--max-model-calls N`: model call cap for the job. Default 48, two runs of each prompt for each of the six harnesses.
- `--ocl PATH`: the launcher for OpenCode cells. Without it they are marked `not run`.
- `--out-dir DIR`: where `runs.jsonl` and `summary.md` are written. Default `<scratch>/out`.
- `--keep-runs`: keep the throwaway runs after the job.
- `--clio PATH`: the Clio binary. Default `target/debug/clio`.

The job exits 1 when it changed a real config file or the real Clio store (see Isolation), and 0 otherwise. It exits 2 for a usage error.

## Run paths

| Harness | Live run | Credential |
|---|---|---|
| `claude` | none, see Limits | none |
| `codex` | `codex exec` against the OpenCode Go Responses API | Go key file |
| `copilot` | `copilot -p` against the OpenCode Go Chat Completions API | Go key file |
| `hermes` | `hermes chat` with its `opencode-go` provider | Go key file |
| `antigravity` | `agy -p` in gateway mode against the OpenCode Go Gemini API | Go key file |
| `opencode` | `ocl`, given with `--ocl`; not proven, see Limits | its configured provider |

The Go key file is `~/.config/clio-tests/opencode-go.env` and holds one line, `OPENCODE_API_KEY=<key>`. The four Go sessions use the model `deepseek-v4.1-flash`, which the Go workspace of the key must have enabled. No OpenCode program is needed for them.

Codex, Hermes and Antigravity get the key in the environment of their model session, and Copilot CLI reads the key file itself with its `apiKeyCommand`. The key is not passed as an argument, not given to the `clio` commands of the runner and not written to a file, and it is redacted from the recorded answer. No session can run a shell command: Codex starts without the tool, and Copilot CLI and `agy` deny it. Hermes starts with only the Clio tools.

For Copilot CLI the runner writes `providers.json` under the throwaway `~/.copilot`. The MCP config there is the one `clio install --harness "github copilot"` writes: with no VS Code in the home, it writes `mcp-config.json`.

## Isolation

- Each run gets a new throwaway HOME, a new throwaway Clio database and empty working directories outside the repository.
- The harness starts with only a built environment: HOME, TMPDIR, PATH and LANG. Variables such as `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `COPILOT_HOME` and `APPDATA` never reach it.
- Before and after the job, the runner lists the files of the real harness config directories (path, size, modification time, inode). It prints each difference. Other programs, such as a live Claude Code session, write there too, so a difference fails the job only when the job made it: the file has a path that the job also wrote under a throwaway HOME, or it names the job directory. A changed item count of the real Clio store fails the job only when a store call of the job left no memory in its throwaway store.
- A harness without its credential, or whose CLI is not installed, is marked `not run: <reason>` and makes no model call. The runner never prints a credential and never copies, reads or shares a login file.

## Output

`summary.md` has one row per harness and prompt, with run counts for the retrieve call, the store call and a correct answer. `runs.jsonl` has one record per run: the Clio tool calls, the store count change and the final answer text. The seeded preference names a made-up tea, and a recall answer is correct only when it holds that name.

## Limits

- Claude Code has no run path. Decision (2026-12-29): no headless Claude run. Its cells are marked `not run`, whatever keys are set, and the runner never starts `claude`, not even for `clio install`.
- `agy` keeps the Clio tool descriptions in files under `~/.gemini/antigravity-cli/mcp/`. Its session may read `mcp/clio` of the throwaway home, and `agy` also reads the rest of that `mcp` folder without a rule. A read outside the folders `agy` allows ends a headless session with an empty answer. Checked with `agy` 1.6.4 against a local stub of the Gemini API, with no model call.
- Codex 0.167.0, `agy` 1.6.4 and Copilot CLI 1.0.129 ran live with a key on 2026-12-29, see `docs/harness-live-acceptance.md`. The Hermes path of the runner has not run. Its tool names follow Hermes 1.1.2 output.
- Go does not list Copilot CLI or Antigravity among the clients it has validated.
- OpenCode is not proven. Decision (2026-12-29): its live cases are dropped, and the two OpenCode recall rows of the 2026-12-20 run prove nothing, see `docs/harness-live-acceptance.md`. Its cells use `ocl` with the real HOME and a throwaway Clio store (`CLIO_DATA_DIR`). Its own session files are not isolated. `clio install` is not run for OpenCode, because it starts the OpenCode service on a fixed port.
- A write to a real config directory that shares no path with a throwaway HOME and does not name the job directory is listed, and does not fail the job. A write by another program to a path that the job also wrote fails it.
