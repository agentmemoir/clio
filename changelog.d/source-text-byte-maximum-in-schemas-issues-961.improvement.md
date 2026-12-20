Tool schemas and `clio canonical put --help` now publish the 65536-byte maximum for `source_text`, so a client sees the limit before a write is refused with `out_of_range`.
