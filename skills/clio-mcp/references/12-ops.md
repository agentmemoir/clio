# Ops

## When to use

Diagnose, verify or repair operations.

The default `minimal` preset does not list this group, so `tools/list` may not show it, and a call to one of its tools is refused as `unknown tool`.

## Tools

`diagnose`, `verify`, `doctor`, `repair`, `reindex`, `stats`

## Examples

Start with the read-only checks; `doctor` prints a plan unless told otherwise, `repair` and `reindex` need `confirm` before they change anything, and `reindex` is refused when `bank` is omitted while the shared bank surface is disabled.

```
diagnose({})
verify({})
```

## Exact arguments

With discovery on, call `tool_describe` with a tool name from the list above for the exact arguments; otherwise use the tool schema in `tools/list`. For example: `tool_describe("diagnose")`. `tool_describe` exists only when discovery is enabled (`--discovery on` or `mcp.discovery: true`).
