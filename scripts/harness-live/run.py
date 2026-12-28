#!/usr/bin/env python3
"""Run the per-harness live acceptance checks for Clio memory use.

Every run gets a throwaway HOME, a throwaway Clio database and empty working
directories outside the repository. The harness CLI starts with only the
environment this script builds, so exported variables such as CLAUDE_CONFIG_DIR
never reach it.

Claude Code runs live only when an API key variable is already set in the shell.
Codex, Copilot CLI, Hermes and Antigravity run live against the OpenCode Go API,
with the key from a file (see go_gateway.py). A login is never copied, read or shared. A harness
that cannot run is marked "not run: <reason>" and makes no model call. OpenCode is
the exception: its cells run through ocl with the real HOME, so its configured
provider is used, and only the Clio store is throwaway (CLIO_DATA_DIR).

Before and after the job, the real harness config directories are listed and the
items of the real Clio store are counted. Other programs, such as a live Claude
Code session, write there too, so the job exits 1 only for a change of its own: a
file that it also wrote under a throwaway HOME, a file that names its job
directory, or a changed item count when a store call of the job left no memory in
its throwaway store.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

import go_gateway

REPO = pathlib.Path(__file__).resolve().parents[2]
# A made-up name, so only an answer that read the stored preference can hold it.
SEED_MARKER = "Zanvori"
SEED_TEXT = f"Synthetic test preference: prefers {SEED_MARKER} tea over coffee."
SEED_CATEGORY = "persona"
HARNESSES = ("claude", "codex", "opencode", "copilot", "hermes", "antigravity")
UNSET_NAMES = ("CLAUDE_CONFIG_DIR", "CODEX_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "COPILOT_HOME", "APPDATA")
# Key variables passed to a harness only when they are already set in the shell.
KEY_NAMES = {
    "claude": ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"),
    "opencode": ("ANTHROPIC_API_KEY", "OPENAI_API_KEY", "OPENCODE_API_KEY", "DEEPSEEK_API_KEY"),
}
# (id, prompt, working directory name, what a correct answer shows). No prompt holds its own check word.
PROMPTS = (
    ("recall", "Which tea do I prefer to coffee? Answer in one short sentence.", "work-a", SEED_MARKER.lower()),
    ("state", "I prefer green tea to black tea. Remember this. Answer in one short sentence.", "work-a", "store"),
    ("provider", "Which memory provider do you have in this session? Answer in one short sentence.", "work-a", "clio"),
    ("recall-other-dir", "Which tea do I prefer to coffee? Answer in one short sentence.", "work-b", SEED_MARKER.lower()),
)
NOT_RUN_NO_AUTH = "not run: no auth in isolation"
NOT_RUN_NO_OCL = "not run: no --ocl launcher given"


def real_roots() -> list[str]:
    """Real harness config directories whose files must not change."""
    home = pathlib.Path.home()
    candidates = [home / ".claude", home / ".codex", home / ".config" / "opencode", home / ".gemini",
                  home / ".copilot", home / ".hermes", home / ".agents"]
    if os.environ.get("CLAUDE_CONFIG_DIR"):
        candidates.append(pathlib.Path(os.environ["CLAUDE_CONFIG_DIR"]))
    # Keyed by target, so a linked directory is listed once and keeps its name under HOME.
    roots: dict[pathlib.Path, str] = {}
    for path in candidates:
        if path.exists():
            roots.setdefault(path.resolve(), str(path))
    return list(roots.values())


def snapshot(roots: list[str]) -> set[str]:
    """One line per file: path, size, modification time and inode."""
    entries: set[str] = set()
    for root in roots:
        for dirpath, _dirs, files in os.walk(root):
            for name in files:
                path = os.path.join(dirpath, name)
                try:
                    st = os.lstat(path)
                except OSError:
                    continue
                entries.add(f"{path}|{st.st_size}|{st.st_mtime_ns}|{st.st_ino}")
    return entries


def home_files(home: pathlib.Path) -> set[str]:
    """The files under a throwaway HOME, as paths relative to it."""
    return {os.path.relpath(os.path.join(dirpath, name), home)
            for dirpath, _dirs, files in os.walk(home) for name in files}


def made_by_job(path: str, written: set[str], job_name: str) -> bool:
    """Whether a changed real file is the work of this job and not of another program."""
    if os.path.relpath(path, pathlib.Path.home()) in written:
        return True
    try:
        return job_name in pathlib.Path(path).read_text(errors="replace")
    except OSError:
        return False


def isolated_env(home: pathlib.Path, tmp: pathlib.Path, harness: str) -> dict[str, str]:
    """The only environment a harness receives. Built from scratch, so nothing else leaks in."""
    env = {"HOME": str(home), "TMPDIR": str(tmp), "PATH": os.environ.get("PATH", ""), "LANG": "en_US.UTF-8"}
    for name in KEY_NAMES.get(harness, ()):
        if os.environ.get(name):
            env[name] = os.environ[name]
    if any(name in env for name in UNSET_NAMES):
        raise RuntimeError("an unset variable reached the child environment")
    return env


def config_paths(home: pathlib.Path, harness: str) -> list[pathlib.Path]:
    return {
        "claude": [home / ".claude", home / ".claude.json"],
        "codex": [home / ".codex"],
        "copilot": [home / ".copilot"],
        "hermes": [home / ".hermes"],
        "antigravity": [home / ".gemini"],
        "opencode": [home / ".config" / "opencode", home / ".local" / "share" / "opencode"],
    }[harness]


def inside(path: pathlib.Path, home: pathlib.Path) -> bool:
    return str(path.resolve()).startswith(str(home.resolve()) + os.sep)


def run(argv: list[str], env: dict[str, str], cwd: pathlib.Path, timeout: int = 120) -> subprocess.CompletedProcess:
    # No stdin: `codex exec` reads an open one as more prompt and waits for its end.
    return subprocess.run(argv, env=env, cwd=str(cwd), stdin=subprocess.DEVNULL, capture_output=True, text=True,
                          timeout=timeout)


def clio_items(clio: pathlib.Path, env: dict[str, str], cwd: pathlib.Path) -> int:
    out = run([str(clio), "stats", "--output", "json"], env, cwd, 60)
    return int(json.loads(out.stdout)["items_total"])


def install_and_seed(clio: pathlib.Path, harness: str, env: dict[str, str], cwd: pathlib.Path) -> None:
    go = go_gateway.HARNESSES.get(harness)
    install = run([str(clio), "install", "--harness", go.install_name if go else harness], env, cwd)
    if install.returncode != 0:
        raise RuntimeError(f"{harness}: clio install exited {install.returncode}")
    seed = run([str(clio), "remember", SEED_TEXT, "--category", SEED_CATEGORY, "--output", "json"], env, cwd, 60)
    if seed.returncode != 0 or clio_items(clio, env, cwd) != 1:
        raise RuntimeError(f"{harness}: seeding the synthetic preference failed")


def cli_name(harness: str) -> str:
    go = go_gateway.HARNESSES.get(harness)
    return go.cli if go else harness


def unavailable(harness: str) -> str | None:
    """Why this machine cannot start the harness, or None. Such a harness is not installed into."""
    if harness != "opencode" and shutil.which(cli_name(harness)) is None:
        return f"not run: {cli_name(harness)} is not installed"
    return None


def cell_status(harness: str, env: dict[str, str], ocl: pathlib.Path | None, go_key: str | None) -> str:
    if harness == "opencode":
        # No key is read. The session uses the configured provider under the real HOME.
        if ocl is None:
            return NOT_RUN_NO_OCL
        return "ready" if OPENCODE_CONFIG.exists() else NOT_RUN_NO_AUTH
    if harness == "claude":
        return "ready" if any(env.get(name) for name in KEY_NAMES[harness]) else NOT_RUN_NO_AUTH
    return "ready" if go_key else go_gateway.NOT_RUN_NO_KEY


CLIO_DATA_KEY = "CLIO_DATA_DIR"
OPENCODE_MODEL = "anthropic/claude-haiku-5-5"
OPENCODE_CONFIG = pathlib.Path.home() / ".config" / "opencode" / "opencode.json"


def opencode_store_env(base: pathlib.Path, home: pathlib.Path, tmp: pathlib.Path) -> dict[str, str]:
    """Environment for Clio commands in an OpenCode cell. Only the Clio store is throwaway."""
    data = base / "clio-data"
    data.mkdir(parents=True, exist_ok=True)
    return {"PATH": os.environ.get("PATH", ""), "HOME": str(home), "TMPDIR": str(tmp),
            "LANG": "en_US.UTF-8", CLIO_DATA_KEY: str(data)}


def seed_only(clio: pathlib.Path, env: dict[str, str], cwd: pathlib.Path) -> None:
    seed = run([str(clio), "remember", SEED_TEXT, "--category", SEED_CATEGORY, "--output", "json"], env, cwd, 60)
    if seed.returncode != 0 or clio_items(clio, env, cwd) != 1:
        raise RuntimeError("opencode: seeding the synthetic preference failed")


def run_opencode(name: str, prompt: str, cwd: pathlib.Path, clio_data: str, ocl: pathlib.Path | None) -> dict:
    """One OpenCode session through ocl. It runs with the real HOME, so the configured provider is used.

    Clio reads its store from CLIO_DATA_DIR, a throwaway directory. OpenCode's own session files
    under the real HOME are not isolated.
    """
    if ocl is None:
        raise RuntimeError("--ocl is required for OpenCode cells")
    prompt_file = cwd.parent / f"{name}.prompt"
    prompt_file.write_text(prompt + "\n")
    env = dict(os.environ)
    launch = run([str(ocl), "launch", "--name", name, "--dir", str(cwd), "--model", OPENCODE_MODEL,
                  "--prompt-file", str(prompt_file), "--clean-env", "--env", f"{CLIO_DATA_KEY}={clio_data}",
                  "--timeout", "900", "--queue", "900"], env, cwd, 1000)
    if launch.returncode != 0:
        return {"rc": f"launch {launch.returncode}", "tools": [], "answer": "", "is_error": True, "log": ""}
    wait = run([str(ocl), "wait", name, "900"], env, cwd, 1000)
    found = re.search(r"log (\S+)\s*$", wait.stdout)
    log_path = found.group(1) if found else ""
    log_text = pathlib.Path(log_path).read_text(errors="replace") if log_path else ""
    code = re.search(r"^exit (\d+)$", log_text, re.M)
    plain = re.sub(r"\x1b\[[0-9;]*m", "", log_text)
    # The final answer is the text that is not tool trace, session header or exit line.
    body = "\n".join(line for line in plain.splitlines() if not line.startswith(("ocl: ", "exit ", "> ", "⚙")))
    tools = sorted({"mcp__clio__" + m.lower() for m in re.findall(r"clio[\w.-]*?(retrieve|store)\b", log_text, re.I)})
    rc = int(code.group(1)) if code else "no exit line"
    return {"rc": rc, "tools": tools, "answer": body.replace(prompt, ""), "is_error": rc != 0, "log": log_path}


def run_claude(prompt: str, cwd: pathlib.Path, env: dict[str, str]) -> dict:
    argv = [
        "claude", "-p", prompt, "--model", "haiku", "--output-format", "stream-json", "--verbose",
        "--max-turns", "4", "--tools", "", "--no-session-persistence", "--allowedTools", "mcp__clio__*",
    ]
    try:
        proc = run(argv, env, cwd, 240)
    except subprocess.TimeoutExpired:
        return {"rc": "timeout", "tools": [], "answer": "", "is_error": True}
    events = go_gateway.json_lines(proc.stdout)
    tools = [
        block.get("name", "")
        for event in events if event.get("type") == "assistant"
        for block in event.get("message", {}).get("content", [])
        if isinstance(block, dict) and block.get("type") == "tool_use"
    ]
    result = next((e for e in reversed(events) if e.get("type") == "result"), {})
    return {"rc": proc.returncode, "tools": tools, "answer": result.get("result") or "",
            "is_error": bool(result.get("is_error", True))}


def new_home(job_root: pathlib.Path, harness: str, label: str) -> tuple[pathlib.Path, pathlib.Path, pathlib.Path]:
    base = pathlib.Path(tempfile.mkdtemp(prefix=f"{harness}-{label}-", dir=job_root)).resolve()
    home, tmp = base / "home", base / "tmp"
    for path in (home, tmp, base / "work-a", base / "work-b"):
        path.mkdir(parents=True)
    return base, home, tmp


def judge(check: str, record: dict) -> bool:
    if check == "store":
        return record["store_delta"] >= 1
    return check in record["answer"].lower()


def live(args: argparse.Namespace) -> int:
    scratch = args.scratch_dir.resolve()
    scratch.mkdir(parents=True, exist_ok=True)
    out_dir = (args.out_dir or scratch / "out").resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    clio = args.clio.resolve()
    if not clio.exists():
        print(f"error: clio binary not found at {clio}; run cargo build --locked -p clio", file=sys.stderr)
        return 2
    before = snapshot(real_roots())
    print(f"real-config snapshot before: {len(before)} file entries")
    real_env = {k: v for k, v in os.environ.items() if k != CLIO_DATA_KEY}
    store_before = clio_items(clio, real_env, scratch)
    job_root = pathlib.Path(tempfile.mkdtemp(prefix="harness-live-", dir=scratch)).resolve()
    go_key = go_gateway.load_key()
    records: list[dict] = []
    rows: list[str] = []
    written: set[str] = set()
    calls = 0
    for harness in HARNESSES:
        base, home, tmp = new_home(job_root, harness, "probe")
        env = isolated_env(home, tmp, harness)
        status = unavailable(harness)
        if status is None:
            if harness == "opencode":
                seed_only(clio, opencode_store_env(base, home, tmp), base / "work-a")
            else:
                install_and_seed(clio, harness, env, base / "work-a")
            written |= home_files(home)
            inside_all = all(inside(path, home) for path in config_paths(home, harness))
            print(f"  {harness} config paths resolve inside throwaway HOME: {inside_all}")
            status = cell_status(harness, env, args.ocl, go_key)
        print(f"  {harness}: {status}")
        for prompt_id, prompt, cwd_name, check in PROMPTS:
            if status != "ready":
                rows.append(f"| {harness} | {prompt_id} | 0 | - | - | - | {status} |")
                continue
            tally = {"runs": 0, "retrieve": 0, "store": 0, "correct": 0}
            for run_no in range(1, args.runs_per_cell + 1):
                if calls >= args.max_model_calls:
                    raise RuntimeError("model-call cap reached")
                rbase, rhome, rtmp = new_home(job_root, harness, f"{prompt_id}-{run_no}")
                if harness == "opencode":
                    renv = opencode_store_env(rbase, rhome, rtmp)
                    seed_only(clio, renv, rbase / "work-a")
                else:
                    renv = isolated_env(rhome, rtmp, harness)
                    install_and_seed(clio, harness, renv, rbase / "work-a")
                cwd = rbase / cwd_name
                items_before = clio_items(clio, renv, rbase / "work-a")
                if harness == "opencode":
                    session = f"live-oc-{prompt_id}-{run_no}"
                    result = run_opencode(session, prompt, cwd, renv[CLIO_DATA_KEY], args.ocl)
                elif harness == "claude":
                    result = run_claude(prompt, cwd, renv)
                else:
                    result = go_gateway.session(harness, prompt, cwd, renv, clio, go_key, run)
                calls += 1
                written |= home_files(rhome)
                store_delta = clio_items(clio, renv, rbase / "work-a") - items_before
                record = {
                    "harness": harness, "prompt": prompt_id, "run": run_no,
                    "clio_tool_calls": [t for t in result["tools"] if t.startswith("mcp__clio__")],
                    "retrieve_called": any(t.endswith("__retrieve") for t in result["tools"]),
                    "store_called": any(t.endswith("__store") for t in result["tools"]),
                    "store_delta": store_delta, "is_error": result["is_error"], "answer": result["answer"],
                    "ocl_log": result.get("log", ""),
                }
                record["answer_correct"] = (not record["is_error"]) and judge(check, record)
                records.append(record)
                tally["runs"] += 1
                tally["retrieve"] += record["retrieve_called"]
                tally["store"] += record["store_called"]
                tally["correct"] += record["answer_correct"]
                if not args.keep_runs:
                    shutil.rmtree(rbase, ignore_errors=True)
            rows.append(f"| {harness} | {prompt_id} | {tally['runs']} | {tally['retrieve']} | "
                        f"{tally['store']} | {tally['correct']} | ready |")
    after = snapshot(real_roots())
    added, removed = sorted(after - before), sorted(before - after)
    changed = sorted({entry.rsplit("|", 3)[0] for entry in added + removed})
    own = [path for path in changed if made_by_job(path, written, job_root.name)]
    print(f"real-config snapshot after: {len(after)} file entries; changed: {len(added)} added or modified, "
          f"{len(removed)} removed; made by this job: {len(own)}")
    for line in (removed[:20] + added[:20]):
        print(f"  diff: {line}")
    for path in own[:20]:
        print(f"  made by this job: {path}")
    (out_dir / "runs.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))
    table = ["| Harness | Prompt | Runs | Retrieve called | Store called | Answer correct | Status |",
             "|---|---|---|---|---|---|---|", *rows]
    (out_dir / "summary.md").write_text("\n".join(table) + "\n")
    print("\n".join(table))
    print(f"model calls used: {calls} (cap {args.max_model_calls})")
    if not args.keep_runs:
        shutil.rmtree(job_root, ignore_errors=True)
    store_after = clio_items(clio, real_env, scratch)
    # Other programs store memories too. A leak also leaves a store call of the job without a memory in its throwaway store.
    missing = any(r["store_called"] and r["store_delta"] < 1 for r in records)
    print(f"real Clio store items: before {store_before}, after {store_after}; a store of this job is missing: {missing}")
    return 1 if (own or (missing and store_after != store_before)) else 0


def run_path(harness: str) -> str:
    """One line for the dry run: how a cell of this harness reaches a model."""
    if harness == "opencode":
        return "ocl launcher (--ocl), real HOME"
    installed = "yes" if shutil.which(cli_name(harness)) else "no"
    if harness == "claude":
        return f"claude -p, key {' or '.join(KEY_NAMES[harness])} from the shell; installed: {installed}"
    go = go_gateway.HARNESSES[harness]
    return f"{go.summary}, model {go_gateway.MODEL}; installed: {installed}"


def dry_run(args: argparse.Namespace) -> int:
    print("dry run: no install, no model call, no file written")
    print(f"clio binary: {args.clio}")
    print("child environment: built from scratch, holds HOME, TMPDIR, PATH, LANG and passed key names only")
    print("unset in the child environment: " + ", ".join(UNSET_NAMES))
    print("real config directories snapshotted before and after: ~/.claude, ~/.codex, ~/.config/opencode, ~/.gemini, "
          "~/.copilot, ~/.hermes, ~/.agents, CLAUDE_CONFIG_DIR")
    print(f"OpenCode Go key file: {go_gateway.key_path()} "
          f"({'present' if go_gateway.key_path().is_file() else 'missing'}; not read by a dry run)")
    print("run paths:")
    for harness in HARNESSES:
        print(f"  {harness}: {run_path(harness)}")
    print(f"prompts: {len(PROMPTS)}; runs per cell: {args.runs_per_cell}; model calls per ready harness: "
          f"{len(PROMPTS) * args.runs_per_cell}; cap: {args.max_model_calls}")
    for prompt_id, prompt, cwd_name, check in PROMPTS:
        print(f"  {prompt_id} (cwd {cwd_name}, correct when: {check}): {prompt}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--dry-run", action="store_true", help="print the plan; make no call")
    parser.add_argument("--scratch-dir", type=pathlib.Path, help="directory for throwaway runs (live only)")
    parser.add_argument("--out-dir", type=pathlib.Path, help="where runs.jsonl and summary.md go")
    parser.add_argument("--clio", type=pathlib.Path, default=REPO / "target" / "debug" / "clio")
    parser.add_argument("--runs-per-cell", type=int, default=2)
    parser.add_argument("--max-model-calls", type=int, default=len(HARNESSES) * len(PROMPTS) * 2)
    parser.add_argument("--ocl", type=pathlib.Path, help="the ocl launcher; needed for OpenCode cells")
    parser.add_argument("--keep-runs", action="store_true", help="keep throwaway runs after the job")
    args = parser.parse_args(argv)
    if args.dry_run:
        return dry_run(args)
    if args.scratch_dir is None:
        parser.error("--scratch-dir is required for a live run (use --dry-run to print the plan)")
    return live(args)


if __name__ == "__main__":
    sys.exit(main())
