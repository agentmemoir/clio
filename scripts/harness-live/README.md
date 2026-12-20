# Harness live acceptance runner

`run.py` runs the live checks from issue #870 for each agent harness. It checks whether a harness calls Clio for recall and for a stated preference, and whether it names Clio as its memory provider.

## Commands

Build the binary first:

```sh
cargo build --locked -p clio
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
- `--max-model-calls N`: model call cap for the job. Default 30.
- `--out-dir DIR`: where `runs.jsonl` and `summary.md` are written. Default `<scratch>/out`.
- `--keep-runs`: keep the throwaway runs after the job.
- `--clio PATH`: the Clio binary. Default `target/debug/clio`.

The job exits 0 when the real config listing is unchanged, and 1 when it changed. It exits 2 for a usage error.

## Isolation

- Each run gets a new throwaway HOME, a new throwaway Clio database and empty working directories outside the repository.
- The harness starts with only a built environment: HOME, TMPDIR, PATH and LANG. Variables such as `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `COPILOT_HOME` and `APPDATA` never reach it.
- Before and after the job, the runner lists the files of the real harness config directories (path, size, modification time, inode). It prints each difference.
- A harness runs live only when an API key variable is already set in the shell. The names are `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN` for Claude Code, `CODEX_API_KEY` or `OPENAI_API_KEY` for Codex (a status check also counts), and four provider names for OpenCode. The runner never prints a value.
- A harness that has no such key is marked `not run: no auth in isolation`. The runner never copies, reads or shares a login file.

## Output

`summary.md` has one row per harness and prompt, with run counts for the retrieve call, the store call and a correct answer. `runs.jsonl` has one record per run: the Clio tool calls, the store count change and the final answer text.

## Limits

- The Claude Code run path sends `claude -p --model haiku` with built-in tools off and only Clio tools allowed. It was not exercised live by the change that added this file.
- Codex has no run path: its login cannot be used in an isolated HOME without copying or sharing it, which is not allowed. Its cells report `not run: no auth in isolation`.
- OpenCode runs through `ocl` with the real HOME and a throwaway Clio store (`CLIO_DATA_DIR`). Its own session files are not isolated. `clio install` is not run for OpenCode, because it starts the OpenCode service on a fixed port.
- The snapshot compares file listings, not file contents. A session that writes to a listed directory while the job runs can change the listing.
