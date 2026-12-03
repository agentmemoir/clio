# Retrieval

## When to use

Find memory or build grounded context.

`retrieve` and `compose_context` are listed by the default `minimal` preset. `intent_gate` and `associations` are listed by `coding`, `all`, and `custom:retrieval`, but not by `minimal`, which refuses them as `unknown tool`. Call `retrieve` directly in place of `intent_gate`, because `retrieve` runs without a gate decision. Call `retrieve` with `expand_graph: true` in place of `associations`, so items linked to the matches are found too.

## Tools

`intent_gate`, `retrieve`, `compose_context`, `associations`

## Examples

```
retrieve({"query": "deploy steps"})
compose_context({"budget_tokens": 1000})
```

## Exact arguments

Call `tool_describe` with a tool name from the list above for the exact arguments. For example: `tool_describe("retrieve")`.
