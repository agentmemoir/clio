#!/usr/bin/env python3
"""Regression test for the llama.cpp temperature name in compose.yml.

llama.cpp reads the `--temp` option from LLAMA_ARG_TEMPERATURE (common/arg.cpp,
tag b13559). The name LLAMA_ARG_TEMP is not read, so a value set under it is ignored.
"""

from __future__ import annotations

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COMPOSE = ROOT / "compose.yml"


class LlamaTemperatureEnvTests(unittest.TestCase):
    def test_compose_sets_the_temperature_name_llama_cpp_reads(self) -> None:
        text = COMPOSE.read_text(encoding="utf-8")
        self.assertNotIn("LLAMA_ARG_TEMP:", text)
        self.assertIn('LLAMA_ARG_TEMPERATURE: "0"', text)


if __name__ == "__main__":
    unittest.main()
