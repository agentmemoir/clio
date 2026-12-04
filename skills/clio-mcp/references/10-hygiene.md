# Hygiene

## When to use

Inspect or clean memory hygiene.

The default `minimal` preset does not list this group, so `tools/list` may not show it, and a call to one of its tools is refused as `unknown tool`.

## Tools

`hygiene_audit`, `hygiene_clean`, `hygiene_log_list`

## Examples

`hygiene_clean` without `confirm: true` is a dry run: it reports the counts it would act on and writes nothing.

```
hygiene_audit({"min_score": 0.4})
hygiene_clean({"item_ids": ["demo-note"], "action": "flag"})
```

## Exact arguments

With discovery on, call `tool_describe` with a tool name from the list above for the exact arguments; otherwise use the tool schema in `tools/list`. For example: `tool_describe("hygiene_audit")`. `tool_describe` exists only when discovery is enabled (`--discovery on` or `mcp.discovery: true`).
