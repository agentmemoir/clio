# Measured MCP preset surface

This directory holds the frozen record of the shipped MCP tool surface as four presets, each measured as the canonical bytes of the pack's `tools` array only and the cl100k_base tokens those bytes cost, with the pack envelope excluded so a preset row and the eager baseline row it names are the same quantity.

The token counts come from the repo-pinned offline tokenizer (`tiktoken==0.14.0`, `cl100k_base`), never from an estimate, and the four exact exports sit beside the record so every number can be recomputed without the binary.

| preset | tools | measured bytes | measured tokens | catalog hash | baseline row |
| --- | --- | --- | --- | --- | --- |
| `minimal` | 6 | 17321 | 3652 | `fnv1a64:61637a63ede0e509` | `client/synthetic-eager-client/turn/1` |
| `coding` | 18 | 34913 | 7436 | `fnv1a64:94f71ecd2a69bfe2` | `client/synthetic-eager-client/turn/1` |
| `ops` | 22 | 33466 | 7181 | `fnv1a64:8e0c2ec55c64f36d` | `client/synthetic-eager-client/turn/1` |
| `all` | 86 | 148729 | 31691 | `fnv1a64:2b74f4ad094e2424` | `client/synthetic-eager-client/turn/1` |

Note, 2026-12-04: the frozen rows above and the decision `mcp-minimal-preset-size-2026-11-09` describe the earlier six-tool `minimal` preset, measured on 2026-11-09. They stay as history.

`minimal` now lists ten tools, because none of the earlier six could store a memory item, so a default install could not save memory.

The live measurement of the ten-tool `minimal` preset is 21792 bytes and 4657 tokens. The exact command is `CLIO_BIN=<clio binary> PYTHON=<python with tiktoken 0.14.0> scripts/mcp_budget_check.sh`, run from the repository root with a clio binary built from this change. The check passes against the `minimal` ceilings of 84505 bytes and 15183 tokens in `targets/frozen-v1.json`.

The `read-only` preset has no row here: its six tools are a strict subset of the `minimal` ones, so it cannot exceed the `minimal` ceilings.

The frozen baseline record `benchmarks/mcp_token_budget/baseline/frozen-v1.json` whose client is `synthetic-eager-client` measures eager client mode, which delivers every tool definition with its input schema at turn 1, so these rows are eager-client rows.

The same baseline record's `synthetic-on-demand-client` measures on-demand client mode, and no row here uses it, so no row may be quoted as an on-demand-client row.

The `--discovery off` and `--discovery on` pair is measured only in [discovery-v1.json](discovery-v1.json), the frozen rows in this directory are not flag rows, and that pair's off row must be taken from that file and never from a pre-flag record.

Each pack carries its own catalog hash, recorded on the row measured from that pack, so the four rows need not share one revision: the `all` pack's hash `fnv1a64:2b74f4ad094e2424` is the one to compare against for a same-revision comparison with the `all` row, which is the full surface, and the frozen baseline row was measured at `fnv1a64:c0fc6a61cedf1299`.

Comparing any preset row with the frozen baseline row of 105632 bytes / 21691 tokens therefore mixes preset narrowing with catalog drift instead of isolating the preset, and the same-revision full surface is the `all` row.

Regenerate from the repository root with `python3 benchmarks/mcp_token_budget/preset_rows.py --bin target/release/clio --out benchmarks/mcp_token_budget/presets/frozen-v1.json`, which rewrites this record and the four packs from the binary's own exports.

The record is [frozen-v1.json](frozen-v1.json), its exact exports are in [packs/](packs/), and the baseline it pins is [the frozen baseline record](../baseline/frozen-v1.json).

The same-build discovery pair is [discovery-v1.json](discovery-v1.json), separate from the frozen rows and not comparable with them.
