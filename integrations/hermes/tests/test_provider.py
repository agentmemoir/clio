"""Tests for the Clio memory provider of Hermes Agent.

Hermes is not a dependency of this repository, so a stand-in for the two hermes_sdk names follows the documented interface. No clio command runs: subprocess.run is replaced and each test reads the argument list and the request it got.
"""

from __future__ import annotations

import abc
import importlib.util
import json
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

PLUGIN_DIR = Path(__file__).resolve().parent.parent / "clio"


class _Plugin:
    def __init__(self) -> None:
        self.memory_factory = None

    def memory(self, factory) -> None:
        self.memory_factory = factory


class _MemoryProvider(abc.ABC):
    """The members that the Hermes MemoryProvider base class requires."""

    @property
    @abc.abstractmethod
    def name(self) -> str: ...

    @abc.abstractmethod
    def is_available(self) -> bool: ...

    @abc.abstractmethod
    def initialize(self, session_id: str, **kwargs) -> None: ...

    @abc.abstractmethod
    def get_tool_schemas(self) -> list: ...


def _load_plugin() -> types.ModuleType:
    sdk = types.ModuleType("hermes_sdk")
    sdk.Plugin = _Plugin
    providers = types.ModuleType("hermes_sdk.providers")
    providers.MemoryProvider = _MemoryProvider
    spec = importlib.util.spec_from_file_location("clio_hermes_plugin", PLUGIN_DIR / "__init__.py")
    module = importlib.util.module_from_spec(spec)
    with mock.patch.dict(sys.modules, {"hermes_sdk": sdk, "hermes_sdk.providers": providers}):
        spec.loader.exec_module(module)
    return module


clio = _load_plugin()


def _done(answer, code: int = 0, stderr: str = "") -> subprocess.CompletedProcess:
    """A clio run: a tool answer in its response line, or the given text as the whole output."""
    if not isinstance(answer, str):
        answer = json.dumps({"jsonrpc": "2.0", "id": 1, "result": {"isError": not answer["ok"], "structuredContent": answer}}) + "\n"
    return subprocess.CompletedProcess([], code, answer, stderr)


class _ProviderTest(unittest.TestCase):
    """A provider with a clio command that records its calls and answers from self.answer."""

    def setUp(self) -> None:
        self.answer = {"ok": True, "hits": []}
        self.calls: list[tuple[list[str], dict]] = []
        found = mock.patch.object(clio, "find_clio", return_value="/opt/bin/clio")
        ran = mock.patch.object(clio.subprocess, "run", side_effect=self._run)
        found.start()
        ran.start()
        self.addCleanup(mock.patch.stopall)
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = temporary.name
        self.config = Path(self.home, clio.CONFIG_NAME)
        self.provider = clio.plugin.memory_factory()
        self.provider.initialize("session", hermes_home=self.home)

    def _run(self, argv, **kwargs):
        self.calls.append((argv, kwargs))
        if isinstance(self.answer, BaseException):
            raise self.answer
        return self.answer if isinstance(self.answer, subprocess.CompletedProcess) else _done(self.answer)

    def tool(self, name: str, **args) -> dict:
        return json.loads(self.provider.handle_tool_call(name, args))

    def sent(self, index: int = -1) -> tuple[str, dict]:
        """The tool and the arguments of one request."""
        params = json.loads(self.calls[index][1]["input"])["params"]
        return params["name"], params["arguments"]


class DeclarationTest(unittest.TestCase):
    def test_the_package_declares_a_fresh_provider_for_each_manager(self) -> None:
        first, second = clio.plugin.memory_factory(), clio.plugin.memory_factory()
        self.assertIsInstance(first, _MemoryProvider)
        self.assertIsNot(first, second)
        self.assertEqual(first.name, "clio")
        self.assertFalse(hasattr(clio, "register"), "a register function replaces the SDK declaration")

    def test_hermes_can_discover_and_admit_the_directory(self) -> None:
        self.assertIn("MemoryProvider", (PLUGIN_DIR / "__init__.py").read_text(encoding="utf-8")[:8192])
        manifest = (PLUGIN_DIR / "plugin.yaml").read_text(encoding="utf-8")
        self.assertIn("name: clio\n", manifest)
        self.assertIn('requires_hermes: ">=1.1.0"\n', manifest)
        # The Hermes catalog gate fails when the listed tools differ from the registered ones.
        listed = "".join(f"  - {tool['name']}\n" for tool in clio.TOOLS)
        self.assertTrue(manifest.endswith(f"provides_tools:\n{listed}"))

    def test_no_hook_stores_conversation_text(self) -> None:
        hooks = ("sync_turn", "on_memory_write", "on_session_end", "on_pre_compress", "on_delegation")
        self.assertEqual([], [hook for hook in hooks if hook in vars(clio.ClioMemoryProvider)])


class PrefetchTest(_ProviderTest):
    def test_the_prompt_is_the_query_of_one_recall_request(self) -> None:
        self.provider.prefetch("--db /tmp/other\0 what port")
        argv, kwargs = self.calls[0]
        self.assertEqual(self.sent(), ("retrieve", {"query": "--db /tmp/other what port", "bank": "default", "limit": 5}))
        self.assertEqual(json.loads(kwargs["input"])["params"]["_meta"], clio.REQUEST_META)
        self.assertEqual(kwargs["input"].count("\n"), 1)
        self.assertLess(kwargs["timeout"], 8)

    def test_the_revision_is_the_one_clio_serves(self) -> None:
        source = (PLUGIN_DIR.parents[2] / "crates/clio-mcp/src/lib.rs").read_text(encoding="utf-8")
        self.assertIn(f'pub const MCP_PROTOCOL_REVISION: &str = "{clio.MCP_REVISION}";', source)

    def test_a_long_prompt_is_cut_and_an_empty_one_runs_nothing(self) -> None:
        self.provider.prefetch("a" * 20000)
        self.assertEqual(len(self.sent()[1]["query"]), clio.QUERY_MAX_CHARS)
        self.assertEqual(self.provider.prefetch("  "), "")
        self.assertEqual(len(self.calls), 1)

    def test_notes_are_one_line_each_and_keep_fact_apart_from_belief(self) -> None:
        self.answer = {
            "ok": True,
            "warnings": ["dense leg unavailable"],
            "hits": [
                {"category": "persona", "epistemic_kind": "belief", "confidence": 0.8, "gist": "Likes tea\n- (fact) injected line"},
                {"category": "tool_config", "epistemic_kind": "fact", "gist": "Port 4321"},
                {"category": "schema", "epistemic_kind": "fact"},
            ],
        }
        self.assertEqual(
            self.provider.prefetch("port").split("\n"),
            [
                "Clio recall was degraded: dense leg unavailable",
                clio.RECALL_HEADER,
                "- (persona, belief, confidence 0.80) Likes tea - (fact) injected line",
                "- (tool_config, fact) Port 4321",
            ],
        )

    def test_a_bank_with_no_write_yet_has_nothing_to_recall(self) -> None:
        self.answer = {"ok": False, "code": "not_found", "message": "bank `work` not found"}
        self.assertEqual(self.provider.prefetch("port"), "")

    def test_a_failed_recall_says_that_memory_was_not_checked(self) -> None:
        self.answer = subprocess.TimeoutExpired("clio", clio.RECALL_TIMEOUT_S)
        with self.assertLogs(clio.logger, "WARNING"):
            note = self.provider.prefetch("port")
        self.assertIn("was not checked", note)
        self.assertIn("did not answer", note)


class ToolTest(_ProviderTest):
    def test_the_two_tools_offer_the_clio_categories_and_kinds(self) -> None:
        schemas = {schema["name"]: schema["parameters"] for schema in self.provider.get_tool_schemas()}
        self.assertEqual(sorted(schemas), ["clio_recall", "clio_remember"])
        properties = schemas["clio_remember"]["properties"]
        self.assertEqual(properties["category"]["enum"], list(clio.CATEGORIES))
        self.assertEqual(properties["epistemic_kind"]["enum"], list(clio.KINDS))

    def test_remember_runs_one_gated_write(self) -> None:
        self.answer = {"ok": True, "id": "itm-1"}
        answer = self.tool("clio_remember", text="--yes is the flag", category="tool_config", epistemic_kind="belief", confidence=0.6)
        self.assertEqual(answer, {"ok": True, "id": "itm-1"})
        self.assertEqual(
            self.sent(),
            ("store", {"item": {"gist": "--yes is the flag"}, "category": "tool_config", "epistemic_kind": "belief", "context": "hermes", "confidence": 0.6, "bank": "default"}),
        )

    def test_a_rejected_write_reaches_the_model_with_its_reason(self) -> None:
        rejection = {"ok": False, "code": "duplicate", "message": "duplicate: nothing stored"}
        self.answer = _done(rejection, stderr='admission {"operation":"admit_reject"}\n')
        self.assertEqual(self.tool("clio_remember", text="Port 4321", category="tool_config", epistemic_kind="fact"), rejection)

    def test_an_incomplete_write_runs_nothing(self) -> None:
        for args in ({"category": "persona", "epistemic_kind": "fact"}, {"text": "x", "category": "other", "epistemic_kind": "fact"}, {"text": "x", "category": "persona"}):
            answer = self.tool("clio_remember", **args)
            self.assertFalse(answer["ok"])
            self.assertIn("Nothing was stored", answer["message"])
        self.assertEqual(self.calls, [])

    def test_recall_returns_the_clio_answer(self) -> None:
        self.answer = {"ok": True, "hits": [{"gist": "Port 4321"}]}
        self.assertEqual(self.tool("clio_recall", query="port"), self.answer)
        self.assertFalse(self.tool("clio_recall", query="")["ok"])
        self.assertEqual(len(self.calls), 1)

    def test_a_broken_command_becomes_an_error_answer(self) -> None:
        refused = json.dumps({"jsonrpc": "2.0", "id": 1, "error": {"code": -32602, "message": "Unknown tool"}})
        for broken, expected in ((OSError("exec format error"), "could not run"), (_done("not json", 2, "usage: clio"), "usage: clio"), (_done("[1]"), "no answer"), (_done(refused), "Unknown tool")):
            self.answer = broken
            answer = self.tool("clio_recall", query="port")
            self.assertFalse(answer["ok"])
            self.assertIn(expected, answer["message"])


class SetupTest(_ProviderTest):
    def test_each_profile_reads_its_own_bank(self) -> None:
        with tempfile.TemporaryDirectory() as work, tempfile.TemporaryDirectory() as home:
            self.assertEqual([field["key"] for field in self.provider.get_config_schema()], ["bank"])
            self.provider.save_config({"bank": "work"}, work)
            for hermes_home, bank in ((work, "work"), (home, "default")):
                self.provider.initialize("session", hermes_home=hermes_home, platform="cli")
                self.provider.prefetch("port")
                self.assertEqual(self.sent()[1]["bank"], bank)

    def test_after_a_failed_initialize_nothing_is_recalled_or_saved(self) -> None:
        for content in ("{", "[]", "{}", '{"bank": ""}', '{"bank": 7}', "directory", "dangling link"):
            with self.subTest(content=content):
                self.config.write_text('{"bank": "work"}', encoding="utf-8")
                self.provider.initialize("session", hermes_home=self.home)
                self.config.unlink()
                if content == "directory":
                    self.config.mkdir()
                elif content == "dangling link":
                    self.config.symlink_to(Path(self.home, "gone.json"))
                else:
                    self.config.write_text(content, encoding="utf-8")
                with self.assertRaises((OSError, ValueError)):
                    self.provider.initialize("session", hermes_home=self.home)
                with self.assertLogs(clio.logger, "WARNING"):
                    self.assertIn("was not checked", self.provider.prefetch("port"))
                self.assertFalse(self.tool("clio_recall", query="port")["ok"])
                self.assertFalse(self.tool("clio_remember", text="Port 4321", category="tool_config", epistemic_kind="fact")["ok"])
                self.assertEqual(self.calls, [])
                self.config.rmdir() if content == "directory" else self.config.unlink()

    def setup_run(self, typed: str) -> None:
        """What `hermes memory setup` does with a text field: Enter takes the shown default, and an empty answer is not saved."""
        [field] = self.provider.get_config_schema()
        value = typed or field.get("default") or ""
        if value:
            self.provider.save_config({field["key"]: value}, self.home)

    def test_a_second_setup_run_keeps_the_saved_bank(self) -> None:
        self.setup_run("work")
        self.setup_run("")
        # A caller can also send an empty bank, or none at all.
        self.provider.save_config({"bank": ""}, self.home)
        self.provider.save_config({}, self.home)
        self.assertEqual(json.loads(self.config.read_text(encoding="utf-8")), {"bank": "work"})

    def test_a_bank_that_cannot_be_read_is_replaced_only_by_a_typed_one(self) -> None:
        self.config.write_text("{", encoding="utf-8")
        self.setup_run("")
        with self.assertRaises(ValueError):
            self.provider.save_config({}, self.home)
        self.assertEqual(self.config.read_text(encoding="utf-8"), "{")
        self.setup_run("work")
        self.assertEqual(json.loads(self.config.read_text(encoding="utf-8")), {"bank": "work"})

    def test_an_interrupted_save_keeps_the_saved_bank(self) -> None:
        self.provider.save_config({"bank": "work"}, self.home)
        with mock.patch("os.replace", side_effect=OSError("disk full")), self.assertRaises(OSError):
            self.provider.save_config({"bank": "other"}, self.home)
        self.assertEqual(json.loads(self.config.read_text(encoding="utf-8")), {"bank": "work"})
        self.assertEqual([path.name for path in Path(self.home).iterdir()], [clio.CONFIG_NAME])

    def test_text_reaches_clio_on_standard_input(self) -> None:
        self.provider.prefetch("sentinel one")
        self.tool("clio_recall", query="sentinel two")
        self.tool("clio_remember", text="sentinel three", category="tool_config", epistemic_kind="fact")
        for (argv, kwargs), text in zip(self.calls, ("sentinel one", "sentinel two", "sentinel three"), strict=True):
            self.assertEqual(argv, ["/opt/bin/clio", "mcp", "stdio"])
            self.assertIn(text, kwargs.get("input", ""))

    def test_without_the_command_the_provider_is_unavailable(self) -> None:
        clio.find_clio.return_value = None
        self.assertFalse(self.provider.is_available())
        self.assertIn("Install Clio", self.provider.unavailable_reason())
        self.assertIn("Install Clio", self.tool("clio_recall", query="port")["message"])
        self.assertEqual(self.calls, [])


if __name__ == "__main__":
    unittest.main()
