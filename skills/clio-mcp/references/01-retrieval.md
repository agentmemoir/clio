# Retrieval

## When to use

Find memory or build grounded context.

`retrieve` and `compose_context` are listed by the default `minimal` preset and by `read-only`. `intent_gate` and `associations` are listed by `coding`, `all`, and `custom:retrieval`, but not by `minimal` or `read-only`, which refuse them as `unknown tool`. Call `retrieve` directly in place of `intent_gate`, because `retrieve` runs without a gate decision. Call `retrieve` with `expand_graph: true` in place of `associations`, so items linked to the matches are found too.

The `read-only` preset lists `retrieve`, `compose_context`, `get`, `persona_get`, `task_get`, and `triple_query`. These tools cannot add, change or remove a memory, task, preference or triple. `retrieve` and `compose_context` still update the links between items, and the server's background indexing and maintenance still run.

## Tools

`intent_gate`, `retrieve`, `compose_context`, `associations`

## Examples

```
retrieve({"query": "deploy steps"})
compose_context({"budget_tokens": 1000})
```

## Exact arguments

With discovery on, call `tool_describe` with a tool name from the list above for the exact arguments; otherwise use the tool schema in `tools/list`. For example: `tool_describe("retrieve")`.
