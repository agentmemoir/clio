`clio sync push` no longer stalls after more than 200 items are invalidated, or ended at a time later than the last one pushed: every ended item is sent, and so are the items recorded afterwards.
