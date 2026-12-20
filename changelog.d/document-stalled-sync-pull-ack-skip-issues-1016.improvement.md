Operators have a documented way to clear a sync pull stalled on a client-encrypted row past the value bound: find the dead letter, then discard it with the `sync_ack_skip` tool.
