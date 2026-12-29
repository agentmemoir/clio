#!/usr/bin/env python3
"""Tests of the live runner. No harness CLI is started and no model is called."""

from __future__ import annotations

import contextlib
import io
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import go_gateway  # noqa: E402
import run as runner  # noqa: E402

KEY = "oc_sk_test_not_a_real_key"
ANSWER = f"You prefer tea. {KEY}"
# A session that calls retrieve and then answers with the key in the text, per CLI output format.
OUTPUT = {
    # Shape of `codex exec --json` 0.167.0 output against a local stub of the Responses API.
    "codex": [
        {"type": "item.completed", "item": {"type": "error", "message": "Under-development features enabled"}},
        {"type": "item.completed", "item": {"type": "mcp_tool_call", "server": "clio", "tool": "retrieve"}},
        {"type": "item.completed", "item": {"type": "agent_message", "text": ANSWER}},
        {"type": "turn.completed"},
    ],
    # Field names from the Copilot session events reference.
    "copilot": [
        {"type": "tool.execution_start", "data": {"toolName": "clio-retrieve", "mcpServerName": "clio",
                                                  "mcpToolName": "retrieve"}},
        {"type": "assistant.message", "data": {"content": ANSWER}},
    ],
    # Shape of `hermes chat --format stream-json` output, Hermes 1.1.2.
    "hermes": [
        {"type": "tool_use", "name": "mcp__clio__retrieve", "tool_call_id": "call_1", "input": {"query": "tea"}},
        {"type": "result", "exit_code": 0, "text": ANSWER},
    ],
    # Shape of `agy --output-format stream-json` 1.6.4 output against a local stub of the Gemini API.
    "antigravity": [
        {"event": "step_update", "step_update": {"step_type": "tool", "state": "DONE", "tool_info": {
            "name": "call_mcp_tool", "parameters": {"ServerName": "clio", "ToolName": "retrieve"}}}},
        {"event": "result", "result": {"status": "SUCCESS", "response": ANSWER}},
    ],
}


def done(argv: list[str], events: list[dict], code: int = 0) -> subprocess.CompletedProcess:
    return subprocess.CompletedProcess(argv, code, "".join(json.dumps(e) + "\n" for e in events), "")


class ThrowawayHome(unittest.TestCase):
    """HOME is a temporary directory, so no test reads the real key file."""

    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = pathlib.Path(tmp.name).resolve()
        self.home = self.tmp / "home"
        self.home.mkdir()
        env = mock.patch.dict(os.environ, {"HOME": str(self.home), "PATH": os.environ.get("PATH", "")}, clear=True)
        env.start()
        self.addCleanup(env.stop)

    def write_key_file(self, text: str = f"OPENCODE_API_KEY={KEY}\n") -> None:
        path = self.home / ".config" / "clio-tests" / "opencode-go.env"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def files_with_key(self) -> list[pathlib.Path]:
        key_file = go_gateway.key_path()
        return [p for p in self.tmp.rglob("*") if p.is_file() and p != key_file and KEY in p.read_text()]


class DryRun(ThrowawayHome):
    def test_shows_each_run_path_and_no_key(self) -> None:
        self.write_key_file()
        proc = subprocess.run([sys.executable, str(HERE / "run.py"), "--dry-run"], capture_output=True,
                              text=True, timeout=60)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertNotIn("claude -p", proc.stdout)
        for line in ("claude: not run: no headless Claude run",
                     "codex: codex exec, Responses API at https://opencode.ai/inference/go/openai/v1",
                     "copilot: copilot -p, Chat Completions API at https://opencode.ai/inference/go/openai/v1",
                     "hermes: hermes chat, provider opencode-go",
                     "antigravity: agy -p, Gemini API at https://opencode.ai/inference/go/google"):
            self.assertIn(line, proc.stdout)
        self.assertNotIn(KEY, proc.stdout + proc.stderr)


class KeyFile(ThrowawayHome):
    def test_reads_the_value_of_the_key_line(self) -> None:
        self.assertIsNone(go_gateway.load_key())
        self.write_key_file(f'# comment\nOTHER=1\nexport OPENCODE_API_KEY="{KEY}"\n')
        self.assertEqual(go_gateway.load_key(), KEY)
        self.write_key_file("OPENCODE_API_KEY=\n")
        self.assertIsNone(go_gateway.load_key())


class Session(ThrowawayHome):
    def session(self, name: str, events: list[dict], code: int = 0) -> tuple[dict, list[str], dict[str, str]]:
        seen: list = []

        def fake_run(argv, env, cwd, timeout):
            seen.extend((argv, env))
            return done(argv, events, code)

        result = go_gateway.session(name, "a prompt", self.tmp, {"HOME": str(self.home)},
                                    pathlib.Path("/bin/clio"), KEY, fake_run)
        return result, seen[0], seen[1]

    def test_key_reaches_only_the_environment_and_is_redacted(self) -> None:
        for name, harness in go_gateway.HARNESSES.items():
            with self.subTest(name):
                result, argv, env = self.session(name, OUTPUT[name])
                if harness.key_env:
                    self.assertEqual(env[harness.key_env], KEY)
                else:
                    self.assertNotIn(KEY, env.values())
                self.assertNotIn(KEY, " ".join(argv))
                self.assertEqual(self.files_with_key(), [])
                self.assertEqual(result, {"rc": 0, "tools": ["mcp__clio__retrieve"],
                                          "answer": "You prefer tea. [redacted]", "is_error": False})

    def test_no_answer_or_a_failed_exit_is_an_error(self) -> None:
        for name in go_gateway.HARNESSES:
            with self.subTest(name):
                self.assertTrue(self.session(name, [])[0]["is_error"])
                self.assertTrue(self.session(name, OUTPUT[name], code=1)[0]["is_error"])

    def test_codex_uses_the_go_provider_without_a_shell(self) -> None:
        argv = self.session("codex", OUTPUT["codex"])[1]
        self.assertEqual(argv[:2], ["codex", "exec"])
        for setting in ('model_provider="opencode-go"',
                        'model_providers.opencode-go.base_url="https://opencode.ai/inference/go/openai/v1"',
                        'model_providers.opencode-go.env_key="OPENCODE_API_KEY"',
                        'model_providers.opencode-go.wire_api="responses"',
                        "features.shell_tool=false"):
            self.assertIn(setting, argv)

    def test_copilot_config_reads_the_key_file_and_names_clio(self) -> None:
        self.write_key_file()
        sessions = []
        for _ in range(2):
            argv, env = self.session("copilot", OUTPUT["copilot"])[1:]
            provider = json.loads((self.home / ".copilot" / "providers.json").read_text())["providers"][0]
            sessions.append(provider["headers"]["x-opencode-session"])
        self.assertNotEqual(*sessions)
        self.assertEqual(provider["type"], "openai")
        self.assertEqual(provider["baseUrl"], "https://opencode.ai/inference/go/openai/v1")
        command = subprocess.run(["sh", "-c", provider["apiKeyCommand"]], capture_output=True, text=True)
        self.assertEqual(command.stdout, KEY)
        self.assertEqual(env["COPILOT_OFFLINE"], "true")
        self.assertIn("--allow-tool=clio", argv)

    def test_copilot_session_keeps_the_mcp_config_that_clio_install_wrote(self) -> None:
        installed = self.home / ".copilot" / "mcp-config.json"
        installed.parent.mkdir()
        installed.write_text('{"mcpServers": {"clio": {"type": "local"}}}')
        self.session("copilot", OUTPUT["copilot"])
        self.assertEqual(installed.read_text(), '{"mcpServers": {"clio": {"type": "local"}}}')

    def test_antigravity_uses_the_gateway_and_denies_other_tools(self) -> None:
        argv, env = self.session("antigravity", OUTPUT["antigravity"])[1:]
        self.assertEqual(env["AGY_LLM_GATEWAY_URL"], "https://opencode.ai/inference/go/google")
        self.assertTrue(env["AGY_LLM_GATEWAY_HEADERS"].startswith("x-opencode-session: ses_"))
        settings = json.loads(argv[argv.index("--settings") + 1])
        self.assertIn("command(*)", settings["permissions"]["deny"])

    def test_antigravity_reads_only_the_clio_tool_descriptions(self) -> None:
        argv = self.session("antigravity", OUTPUT["antigravity"])[1]
        settings = json.loads(argv[argv.index("--settings") + 1])
        agy_home = self.home / ".gemini"
        allow, deny = settings["permissions"]["allow"], settings["permissions"]["deny"]
        self.assertEqual(allow, ["mcp(clio/*)", f"read_file({agy_home}/antigravity-cli/mcp/clio)"])
        # A deny rule beats an allow rule, so a rule for every path would block the folder too.
        self.assertNotIn("read_file(*)", deny)
        # Without a rule, only the default mode refuses a path; the auto mode reads it.
        self.assertEqual(settings["agentMode"], "")
        for skills in ("config/skills", "antigravity-cli/builtin"):
            self.assertIn(f"read_file({agy_home}/{skills})", deny)


class Judge(unittest.TestCase):
    def test_a_recall_answer_is_correct_only_with_the_seeded_memory(self) -> None:
        for prompt_id, prompt, _cwd, check in runner.PROMPTS:
            if check != "store":
                with self.subTest(prompt_id):
                    # An answer can repeat a word of its prompt without any memory.
                    self.assertNotIn(check, prompt.lower())
        for prompt_id, _prompt, _cwd, check in runner.PROMPTS:
            if not prompt_id.startswith("recall"):
                continue
            for answer in ("You prefer coffee over tea.", "I don't have any saved preference about tea or coffee."):
                with self.subTest(f"{prompt_id}: {answer}"):
                    self.assertFalse(runner.judge(check, {"answer": answer}))
            self.assertTrue(runner.judge(check, {"answer": runner.SEED_TEXT}))


class Job(ThrowawayHome):
    """The whole job with the process runner replaced."""

    def job(self, during_session=None, code: int = 0, events=OUTPUT["codex"], real_counts=(1, 1),
            ) -> tuple[list[tuple[list[str], dict]], str, str, str]:
        calls: list[tuple[list[str], dict]] = []
        real = iter(real_counts)

        def fake_run(argv, env, cwd, timeout=120):
            calls.append((argv, env))
            if argv[1:2] == ["install"]:
                for written in (".codex/config.toml", ".agents/skills/clio-recall/SKILL.md"):
                    path = pathlib.Path(env["HOME"]) / written
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text("clio\n")
            if argv[0] == "codex":
                if during_session:
                    during_session(cwd)
                return done(argv, events)
            # The first and the last count of the job are of the real store.
            total = next(real) if argv[1:2] == ["stats"] and env["HOME"] == str(self.home) else 1
            return subprocess.CompletedProcess(argv, 0, json.dumps({"items_total": total}), "")

        clio = self.tmp / "clio"
        clio.write_text("")
        out = io.StringIO()
        which = lambda cli: cli if cli in ("claude", "codex") else None
        with mock.patch.object(runner, "run", fake_run), mock.patch.object(runner.shutil, "which", which), \
                contextlib.redirect_stdout(out):
            exit_code = runner.main(["--scratch-dir", str(self.tmp / "scratch"), "--clio", str(clio)])
        self.assertEqual(exit_code, code, out.getvalue())
        results = self.tmp / "scratch" / "out"
        return calls, (results / "runs.jsonl").read_text(), (results / "summary.md").read_text(), out.getvalue()

    def test_codex_runs_with_the_key_file_and_no_output_holds_the_key(self) -> None:
        self.write_key_file()
        calls, runs, summary, printed = self.job()
        self.assertEqual({argv[0] for argv, _env in calls}, {str(self.tmp / "clio"), "codex"})
        records = [json.loads(line) for line in runs.splitlines()]
        self.assertEqual([r["harness"] for r in records], ["codex"] * 8)
        self.assertTrue(all(r["retrieve_called"] for r in records))
        for argv, env in calls:
            self.assertEqual(KEY in env.values(), argv[0] == "codex")
        self.assertNotIn(KEY, runs + summary + printed)
        for row in ("| copilot | recall | 0 | - | - | - | not run: copilot is not installed |",
                    "| hermes | recall | 0 | - | - | - | not run: hermes is not installed |",
                    "| opencode | recall | 0 | - | - | - | not run: no --ocl launcher given |",
                    "| antigravity | recall | 0 | - | - | - | not run: agy is not installed |"):
            self.assertIn(row, summary)

    def test_only_a_change_the_job_made_fails_it(self) -> None:
        self.write_key_file()
        codex, agents = self.home / ".codex", self.home / ".agents" / "skills" / "clio-recall"
        codex.mkdir()
        agents.mkdir(parents=True)
        (codex / "config.toml").write_text("# hand-written\n")
        (agents / "SKILL.md").write_text("hand-written\n")
        cases = (
            ("another program wrote a session file", 0, lambda cwd: (codex / "other.jsonl").write_text("x\n")),
            ("a file names the job directory", 1, lambda cwd: (codex / "session.jsonl").write_text(f"{cwd}\n")),
            ("the config the install wrote changed", 1, lambda cwd: (codex / "config.toml").write_text("clio\n")),
            ("a skill the install wrote changed", 1, lambda cwd: (agents / "SKILL.md").write_text("clio\n")),
        )
        for name, code, change in cases:
            with self.subTest(name):
                self.job(during_session=change, code=code)

    def test_a_real_store_change_fails_only_when_a_store_of_the_job_is_missing(self) -> None:
        self.write_key_file()
        stored = {"type": "item.completed", "item": {"type": "mcp_tool_call", "server": "clio", "tool": "store"}}
        # The throwaway count never grows, so a store call of these sessions left no memory there.
        self.job(real_counts=(5, 6), code=0)
        self.job(real_counts=(5, 6), code=1, events=[stored, *OUTPUT["codex"]])

    def test_no_claude_session_starts_whatever_keys_are_set(self) -> None:
        self.write_key_file()
        for name in ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"):
            os.environ[name] = "not-a-real-token"
        calls, _runs, summary, _printed = self.job()
        # No session, and no `clio install` for it either, which starts the claude CLI itself.
        self.assertNotIn("claude", [part for argv, _env in calls for part in argv])
        self.assertIn("| claude | recall | 0 | - | - | - | not run: no headless Claude run |", summary)

    def test_without_the_key_file_no_session_starts(self) -> None:
        calls, runs, summary, _printed = self.job()
        self.assertEqual({argv[0] for argv, _env in calls}, {str(self.tmp / "clio")})
        self.assertEqual(runs, "")
        self.assertIn("not run: no OPENCODE_API_KEY", summary)


if __name__ == "__main__":
    unittest.main()
