# Graph

## When to use

Read or add memory relationships.

`graph_link` and `graph_query` are listed by `custom:graph` and `all` only. Under `minimal` or `read-only`, call `retrieve` with `expand_graph: true` in place of `graph_query`. `graph_link` has no replacement under either; use `custom:graph` or `all`.

The `all` preset lists this group, and so does `--tools custom:graph`. The `minimal`, `read-only`, `coding`, and `ops` presets do not, so a call to a tool of this group under them is refused as `unknown tool`. `tool_describe` and `tool_invoke` exist only when discovery is enabled (`--discovery on` or `mcp.discovery: true`), and discovery is off by default.

## Tools

`graph_link`, `graph_query`

## Examples

Both ids must already exist in the bank, because `graph_link` refuses an id that is not stored. Run these examples with `custom:graph` or `all`, because the default `minimal` preset refuses both names.

```
graph_link({"source_id": "itm-a", "target_id": "itm-b", "relationship": "supports"})
graph_query({"seed_id": "itm-a"})
```

## Exact arguments

With discovery on, call `tool_describe` with a tool name from the list above for the exact arguments; otherwise use the tool schema in `tools/list`. For example: `tool_describe("graph_link")`.
