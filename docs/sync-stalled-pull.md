# Clear a stalled sync pull

A pull stops, and its cursor stops advancing, when a node quarantines a row it will not apply. The row stays an open dead letter in `sync_dead_letter` until an operator discards it. This page covers one cause: a client-encrypted row whose opened content holds more JSON values than one push payload may carry.

## Why the pull stalls

A sealed row is one string on the wire. The serving node counts values in the wire form, so it serves the row. The receiving node opens the row, then judges the opened bytes against the same bound a push payload meets, before it parses them. A row past the bound is quarantined under its bank with reason code `malformed` and detail `decrypted sync content holds more than N JSON values`. The pull cursor freezes at the row before it.

A plaintext row past the bound is handled on the serving node instead. The serving node withholds it from the pull page, records an open dead letter on its own store, and moves the cursor past it. No row is deleted.

## Check the stall

```
clio sync status --banks <bank>
```

The line for the bank shows `dead_letters=N`. A value above zero, with a pull cursor that does not move, is this stall.

## Find the mutation id

List the open dead letters of the bank:

```
clio sync dead-letter list --banks <bank>
```

Each line shows the mutation id, the bank, the reason code and the time the row was first seen, oldest first. One page holds 50 rows, or up to 200 with `--limit`. `--offset` reads the next page.

The list does not show `detail`. Read it from the `sync_dead_letter` table of the node's store, with the database client for its backend:

```sql
SELECT sync_mutation_id, bank_id, reason_code, detail
FROM sync_dead_letter
WHERE status = 'open' AND bank_id = '<bank>';
```

The first open after an upgrade from 0.3.2 or earlier, or after a restore of a backup from such a release, clears the stored content of the dead letters and sets `detail` to `content erased`. An erasure sets the same text. A later pull that refuses such a row again updates `reason_code` and leaves `detail` as it is, so read the change on the node that wrote it.

Check that `detail` names the value bound. For any other reason, follow the refusal text in `detail` instead of this page.

## Discard the row

Use the MCP tool `sync_ack_skip`. It has no `clio` command. The call without `confirm` is a dry run and changes nothing:

```
sync_ack_skip({"sync_mutation_id": "<id>"})
→ {"acked": false, "would_ack": "<id>"}
```

Then confirm, with an optional reason:

```
sync_ack_skip({"sync_mutation_id": "<id>", "confirm": true, "reason": "<why>"})
→ {"acked": true, "sync_mutation_id": "<id>", ...}
```

Two banks can each hold an open dead letter with the same id. The confirmed call is then refused and names the banks. Add the bank whose row you discard; the row of the other bank stays open:

```
sync_ack_skip({"sync_mutation_id": "<id>", "bank": "<bank>", "confirm": true})
```

`acked` is `false` when no open dead letter has that id. The tool sets the row's status to `acked_skip`. The next pull passes the row through without applying it, and the cursor moves past it.

Notes:

- This node does not apply the row, so the record it carries is missing here. The ack changes only this node's dead letter. The row stays in the relay's journal and on the node that wrote it.
- A bound credential can ack only a row in a bank its grant names. Otherwise the call is refused as `forbidden`.
- An HTTP listener that serves without credentials answers the confirmed call with `forbidden`, and the row stays open. Use a local transport or a call with a credential.
- The `sync` tool group is not in the default `minimal` preset. Load a preset or tool set that includes it, as described in [the sync reference](../skills/clio-mcp/references/16-sync.md).

## Pull again

```
clio sync pull --remote <host:port> --banks <bank>
clio sync status --banks <bank>
```

The pull takes its token from `CLIO_SYNC_TOKEN` when `--token` is absent. Then `dead_letters=0` and a moving pull cursor show the stall is cleared.
