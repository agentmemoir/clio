"""Run paths that point a harness CLI at the OpenCode Go API with a key.

The key comes from a file outside the repository. A harness gets it as an environment
variable of its model session, or reads that file itself, so it is never an argument
or the content of a config file. The final answer is redacted before it is recorded.
"""

from __future__ import annotations

import json
import pathlib
import shlex
import subprocess
import uuid
from typing import Callable, NamedTuple

BASE_URL = "https://opencode.ai/inference/go"
# One of the models that the Go workspace of the key has enabled.
MODEL = "deepseek-v4.1-flash"
PROVIDER = "opencode-go"
KEY_NAME = "OPENCODE_API_KEY"
NOT_RUN_NO_KEY = f"not run: no {KEY_NAME} in ~/.config/clio-tests/opencode-go.env"


def key_path() -> pathlib.Path:
    return pathlib.Path.home() / ".config" / "clio-tests" / "opencode-go.env"


def load_key() -> str | None:
    """The key from its file, or None. No error message holds file content."""
    if not key_path().is_file():
        return None
    for line in key_path().read_text().splitlines():
        name, sep, value = line.strip().removeprefix("export ").partition("=")
        if sep and name == KEY_NAME:
            return value.strip().strip("\"'") or None
    return None


def json_lines(output: str) -> list[dict]:
    """The JSON objects in a CLI's line-by-line output."""
    events = []
    for line in output.splitlines():
        if line.startswith("{"):
            try:
                events.append(json.loads(line))
            except json.JSONDecodeError:
                pass
    return events


def session_id() -> str:
    """Go requires one stable ID for each conversation."""
    return f"ses_{uuid.uuid4().hex}"


# Each prepare function returns the command of one model session and its own environment.
def codex_prepare(prompt: str, home: pathlib.Path, clio: pathlib.Path) -> tuple[list[str], dict[str, str]]:
    provider = f"model_providers.{PROVIDER}"
    settings = {
        "model_provider": PROVIDER,
        f"{provider}.name": "OpenCode Go",
        f"{provider}.base_url": f"{BASE_URL}/openai/v1",
        f"{provider}.env_key": KEY_NAME,
        f"{provider}.wire_api": "responses",
        # No shell tool, which could print the environment or the key file.
        "features.shell_tool": False,
        "features.unified_exec": False,
        "web_search": "disabled",
    }
    argv = ["codex", "exec", "--json", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only",
            "--model", MODEL]
    for name, value in settings.items():
        argv += ["-c", f"{name}={json.dumps(value)}"]
    return [*argv, prompt], {}


def codex_result(events: list[dict]) -> tuple[list[str], str, bool]:
    items = [e.get("item", {}) for e in events if e.get("type") == "item.completed"]
    tools = [f"mcp__{i.get('server')}__{i.get('tool')}" for i in items if i.get("type") == "mcp_tool_call"]
    answers = [i.get("text", "") for i in items if i.get("type") == "agent_message"]
    completed = any(e.get("type") == "turn.completed" for e in events)
    return tools, answers[-1] if answers else "", not completed


def copilot_prepare(prompt: str, home: pathlib.Path, clio: pathlib.Path) -> tuple[list[str], dict[str, str]]:
    config = home / ".copilot"
    config.mkdir(parents=True, exist_ok=True)
    provider = {
        "name": PROVIDER, "type": "openai", "baseUrl": f"{BASE_URL}/openai/v1",
        # The file holds the command that reads the key file, not the key.
        "apiKeyCommand": f'. {shlex.quote(str(key_path()))}; printf %s "${KEY_NAME}"',
        "headers": {"x-opencode-session": session_id()},
    }
    (config / "providers.json").write_text(json.dumps(
        {"providers": [provider], "models": [{"id": MODEL, "provider": PROVIDER}]}))
    argv = ["copilot", "-p", prompt, "--model", f"{PROVIDER}/{MODEL}", "--output-format", "json",
            "--allow-tool=clio", "--deny-tool=shell,read,write,url", "--disable-builtin-mcps", "--no-ask-user",
            "--no-auto-update"]
    return argv, {"COPILOT_OFFLINE": "true"}


def copilot_result(events: list[dict]) -> tuple[list[str], str, bool]:
    calls = [e.get("data", {}) for e in events if e.get("type") == "tool.execution_start"]
    tools = [f"mcp__{c['mcpServerName']}__{c.get('mcpToolName')}" for c in calls if c.get("mcpServerName")]
    texts = [e.get("data", {}).get("content") for e in events if e.get("type") == "assistant.message"]
    answers = [text for text in texts if text]
    failed = not answers or any(e.get("type") == "session.error" for e in events)
    return tools, answers[-1] if answers else "", failed


def hermes_prepare(prompt: str, home: pathlib.Path, clio: pathlib.Path) -> tuple[list[str], dict[str, str]]:
    return ["hermes", "chat", "--oneshot", "-q", prompt, "--format", "stream-json", "--provider", PROVIDER,
            "--model", MODEL, "--toolsets", "mcp-clio"], {}


def hermes_result(events: list[dict]) -> tuple[list[str], str, bool]:
    names = [e.get("name", "") for e in events if e.get("type") == "tool_use"]
    tools = [n for n in names if n.startswith("mcp__clio__")]
    result = next((e for e in reversed(events) if e.get("type") == "result"), {})
    return tools, result.get("text") or "", not result or bool(result.get("error"))


def antigravity_prepare(prompt: str, home: pathlib.Path, clio: pathlib.Path) -> tuple[list[str], dict[str, str]]:
    # Print mode cannot ask, so the Clio tools are allowed and the other tool classes denied. agy keeps the
    # Clio tool descriptions in files, so that one folder is readable. A deny rule beats an allow rule, so
    # reads have no "*" rule: the default mode refuses the other paths. The auto mode reads them all.
    agy_home = home.resolve() / ".gemini"
    rules = {"agentMode": "", "permissions": {
        "allow": ["mcp(clio/*)", f"read_file({agy_home}/antigravity-cli/mcp/clio)"],
        # agy reads its skill folders without a rule.
        "deny": ["command(*)", "write_file(*)", "read_url(*)", "execute_url(*)",
                 f"read_file({agy_home}/config/skills)", f"read_file({agy_home}/antigravity-cli/builtin)"],
    }}
    env = {
        "AGY_CLI_DISABLE_AUTO_UPDATE": "true",
        # Gateway mode: agy needs no sign-in and sends the key as a bearer token.
        "AGY_LLM_GATEWAY_URL": f"{BASE_URL}/google",
        "AGY_LLM_GATEWAY_WIRE_PROTOCOL": "genai",
        "AGY_LLM_GATEWAY_HEADERS": f"x-opencode-session: {session_id()}",
        "AGY_LLM_GATEWAY_MODELS": MODEL,
        **{f"AGY_LLM_GATEWAY_TIER_{tier}": MODEL for tier in ("FLASH_LITE", "FLASH", "PRO")},
    }
    argv = ["agy", "--no-server", "--model", MODEL, "--output-format", "stream-json",
            "--settings", json.dumps(rules), "-p", prompt]
    return argv, env


def antigravity_result(events: list[dict]) -> tuple[list[str], str, bool]:
    steps = [e.get("step_update", {}) for e in events if e.get("event") == "step_update"]
    calls = [s.get("tool_info", {}) for s in steps if s.get("step_type") == "tool" and s.get("state") != "ACTIVE"]
    targets = [c.get("parameters", {}) for c in calls if c.get("name") == "call_mcp_tool"]
    tools = [f"mcp__{t.get('ServerName')}__{t.get('ToolName')}" for t in targets]
    result = next((e.get("result", {}) for e in events if e.get("event") == "result"), {})
    return tools, result.get("response") or "", result.get("status") != "SUCCESS"


class Harness(NamedTuple):
    cli: str
    install_name: str  # for `clio install --harness`
    key_env: str | None  # None: the harness reads the key file itself
    summary: str  # for the dry run
    prepare: Callable[[str, pathlib.Path, pathlib.Path], tuple[list[str], dict[str, str]]]
    result: Callable[[list[dict]], tuple[list[str], str, bool]]


HARNESSES = {
    "codex": Harness("codex", "codex", KEY_NAME, f"codex exec, Responses API at {BASE_URL}/openai/v1",
                     codex_prepare, codex_result),
    "copilot": Harness("copilot", "github copilot", None,
                       f"copilot -p, Chat Completions API at {BASE_URL}/openai/v1", copilot_prepare, copilot_result),
    "hermes": Harness("hermes", "hermes", "OPENCODE_GO_API_KEY", f"hermes chat, provider {PROVIDER}",
                      hermes_prepare, hermes_result),
    "antigravity": Harness("agy", "antigravity", "AGY_LLM_GATEWAY_API_KEY",
                           f"agy -p, Gemini API at {BASE_URL}/google", antigravity_prepare, antigravity_result),
}


def session(name: str, prompt: str, cwd: pathlib.Path, env: dict[str, str], clio: pathlib.Path, key: str,
            run: Callable[..., subprocess.CompletedProcess]) -> dict:
    """One model session of a harness. Only this process receives the key."""
    harness = HARNESSES[name]
    argv, own_env = harness.prepare(prompt, pathlib.Path(env["HOME"]), clio)
    if harness.key_env:
        own_env[harness.key_env] = key
    try:
        proc = run(argv, {**env, **own_env}, cwd, 240)
    except subprocess.TimeoutExpired:
        return {"rc": "timeout", "tools": [], "answer": "", "is_error": True}
    tools, answer, failed = harness.result(json_lines(proc.stdout))
    return {"rc": proc.returncode, "tools": tools, "answer": answer.replace(key, "[redacted]"),
            "is_error": failed or proc.returncode != 0}
