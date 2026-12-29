# Sync

## When to use

Exchange memory between peers.

The default `minimal` preset does not list this group, so `tools/list` may not show it, and a call to one of its tools is refused as `unknown tool`.

## Tools

`sync_push`, `sync_pull`, `sync_serve`, `sync_ack_skip`, `sync_status`, `sync_key_status`, `sync_dead_letter_list`

## Examples

`sync_status` reports the state of one peer and makes no connection. `sync_key_status` reports the keys this node holds and never returns key material. `sync_dead_letter_list` pages the open dead letters, oldest first, as mutation id, bank, reason code and first-seen time.

```
sync_status({})
sync_key_status({})
sync_dead_letter_list({})
```

`sync_push` and `sync_pull` need a `remote` endpoint and a `token`. `sync_serve` starts a peer listener. `sync_ack_skip` accepts one dead-lettered mutation and acts only when the call confirms, so it reports a dry run by default. When several banks hold the id, name one in `bank`.

## Exact arguments

With discovery on, call `tool_describe` with a tool name from the list above for the exact arguments; otherwise use the tool schema in `tools/list`. For example: `tool_describe("sync_status")`. `tool_describe` exists only when discovery is enabled (`--discovery on` or `mcp.discovery: true`).
