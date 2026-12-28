# Windows store paths

## Purpose

This document states which store paths Clio refuses on Windows, and why.

## Refused paths

Clio refuses a store when a link or junction sits at the database file name or at a SQLite sidecar name (`-journal`, `-shm`, `-wal`).

Clio follows a link or junction in a directory above the store. It resolves those directories before it opens the store, so the store opens at the place the link points to.

Clio also refuses a store whose resolved path runs through a folder-mounted volume. A mount point has the same name-surrogate tag as a junction, so Clio cannot tell the two apart. The open fails with a refusal that names a link or junction.

## Workaround

Place the store at a path that does not pass through a folder-mounted volume.
