"""Run paths that point a harness CLI at the OpenCode Go API with a key.

The key comes from a file outside the repository. It reaches a harness only as an
environment variable of its model session, never as an argument or in a config file.
The final answer is redacted before it is recorded.
"""

from __future__ import annotations

import json
import pathlib
import subprocess
import uuid
from typing import Callable, NamedTuple

BASE_URL = "https://opencode.ai/inference/go"
MODEL = "claude-haiku-5-5"
PROVIDER = "opencode-go"
KEY_NAME = "OPENCODE_API_KEY"
NOT_RUN_NO_KEY = f"not run: no {KEY_NAME} in ~/.config/clio-tests/opencode-go.env"
# Harnesses that `clio install` supports and that cannot reach Go.
NO_PATH = {"antigravity": "not run: agy cannot send the x-opencode-session header that Go requires"}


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


def codex_argv(prompt: str, home: pathlib.Path, clio: pathlib.Path) -> list[str]:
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
    return [*argv, prompt]


def codex_result(events: list[dict]) -> tuple[list[str], str, bool]:
    items = [e.get("item", {}) for e in events if e.get("type") == "item.completed"]
    tools = [f"mcp__{i.get('server')}__{i.get('tool')}" for i in items if i.get("type") == "mcp_tool_call"]
    answers = [i.get("text", "") for i in items if i.get("type") == "agent_message"]
    completed = any(e.get("type") == "turn.completed" for e in events)
    return tools, answers[-1] if answers else "", not completed


def copilot_argv(prompt: str, home: pathlib.Path, clio: pathlib.Path) -> list[str]:
    config = home / ".copilot"
    config.mkdir(parents=True, exist_ok=True)
    provider = {
        "name": PROVIDER, "type": "anthropic", "baseUrl": f"{BASE_URL}/anthropic",
        # The file holds the command, not the key.
        "apiKeyCommand": f'printf %s "${KEY_NAME}"',
        "headers": {"x-opencode-session": f"ses_{uuid.uuid4().hex}"},
    }
    (config / "providers.json").write_text(json.dumps(
        {"providers": [provider], "models": [{"id": MODEL, "provider": PROVIDER}]}))
    # On macOS and Linux `clio install` writes the VS Code file, which Copilot CLI does not read.
    server = {"type": "local", "command": str(clio), "args": ["mcp", "stdio"], "env": {"HOME": str(home)},
              "tools": ["*"]}
    (config / "mcp-config.json").write_text(json.dumps({"mcpServers": {"clio": server}}))
    return ["copilot", "-p", prompt, "--model", f"{PROVIDER}/{MODEL}", "--output-format", "json",
            "--allow-tool=clio", "--deny-tool=shell,read,write,url", "--disable-builtin-mcps", "--no-ask-user",
            "--no-auto-update", f"--secret-env-vars={KEY_NAME}"]


def copilot_result(events: list[dict]) -> tuple[list[str], str, bool]:
    calls = [e.get("data", {}) for e in events if e.get("type") == "tool.execution_start"]
    tools = [f"mcp__{c['mcpServerName']}__{c.get('mcpToolName')}" for c in calls if c.get("mcpServerName")]
    texts = [e.get("data", {}).get("content") for e in events if e.get("type") == "assistant.message"]
    answers = [text for text in texts if text]
    failed = not answers or any(e.get("type") == "session.error" for e in events)
    return tools, answers[-1] if answers else "", failed


def hermes_argv(prompt: str, home: pathlib.Path, clio: pathlib.Path) -> list[str]:
    return ["hermes", "chat", "--oneshot", "-q", prompt, "--format", "stream-json", "--provider", PROVIDER,
            "--model", MODEL, "--toolsets", "mcp-clio"]


def hermes_result(events: list[dict]) -> tuple[list[str], str, bool]:
    names = [e.get("name", "") for e in events if e.get("type") == "tool_use"]
    tools = ["mcp__clio__" + n.removeprefix("mcp_clio_") for n in names if n.startswith("mcp_clio_")]
    result = next((e for e in reversed(events) if e.get("type") == "result"), {})
    return tools, result.get("text") or "", not result or bool(result.get("error"))


class Harness(NamedTuple):
    install_name: str  # for `clio install --harness`
    key_env: str
    extra_env: dict[str, str]
    summary: str  # for the dry run
    argv: Callable[[str, pathlib.Path, pathlib.Path], list[str]]
    result: Callable[[list[dict]], tuple[list[str], str, bool]]


HARNESSES = {
    "codex": Harness("codex", KEY_NAME, {}, f"codex exec, Responses API at {BASE_URL}/openai/v1",
                     codex_argv, codex_result),
    "copilot": Harness("github copilot", KEY_NAME, {"COPILOT_OFFLINE": "true"},
                       f"copilot -p, Messages API at {BASE_URL}/anthropic", copilot_argv, copilot_result),
    "hermes": Harness("hermes", "OPENCODE_GO_API_KEY", {}, f"hermes chat, provider {PROVIDER}",
                      hermes_argv, hermes_result),
}


def session(name: str, prompt: str, cwd: pathlib.Path, env: dict[str, str], clio: pathlib.Path, key: str,
            run: Callable[..., subprocess.CompletedProcess]) -> dict:
    """One model session of a harness. Only this process receives the key."""
    harness = HARNESSES[name]
    argv = harness.argv(prompt, pathlib.Path(env["HOME"]), clio)
    try:
        proc = run(argv, {**env, **harness.extra_env, harness.key_env: key}, cwd, 240)
    except subprocess.TimeoutExpired:
        return {"rc": "timeout", "tools": [], "answer": "", "is_error": True}
    tools, answer, failed = harness.result(json_lines(proc.stdout))
    return {"rc": proc.returncode, "tools": tools, "answer": answer.replace(key, "[redacted]"),
            "is_error": failed or proc.returncode != 0}
