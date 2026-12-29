# tools/call result cost

One fixed client session holds one `server/discover` exchange and one `tools/call` exchange for `ranking_env_get`, served over stdio with an in-memory SQLite store, so every number below describes the same call sequence on both sides of the change. The before side answers with the status line `ok` in the text block and measures 1691 bytes across its two response lines. The after side puts the serialized `structuredContent` in the text block and measures 2627, 936 bytes more. The tool payload is therefore carried twice in the after response, once as the structured result and once as the text block, so that a client that passes only the text block to its model receives the result. The numbers come from the two committed transcripts, `crates/clio-mcp/tests/fixtures/tools_call_session_before.json` and `crates/clio-mcp/tests/fixtures/tools_call_session.json`, and the cost record is regenerated with:

```
uv pip install --python 3.12 --target "$HOME/.cache/clio-mcp-token-budget" tiktoken==0.14.0
PYTHONPATH="$HOME/.cache/clio-mcp-token-budget" "$(uv python find 3.12)" benchmarks/mcp_token_budget/measure_transcript.py --before crates/clio-mcp/tests/fixtures/tools_call_session_before.json --after crates/clio-mcp/tests/fixtures/tools_call_session.json --out benchmarks/mcp_token_budget/baseline/tools_call_cost.json
```

Two runs of that command on the same fixtures write byte-identical files, and the record holds no host path, no timestamp, and no executable path.

The token rows are measured with `tiktoken` 0.14.0 on CPython 3.12.16, installed outside the repository so no dependency enters the tree: the two sessions hold 495 cl100k_base tokens before the change and 792 after, 297 tokens more. The record names that package, version, and interpreter, and it carries `session.delta.bytes` and `session.delta.tokens` rows beside the per-session rows, each labelled `Measured` with a digest over the two inputs it compares.

When the tokenizer package is missing, the same command still writes the record, and every token row then carries a null value, the label `Not measured`, and the reason.
