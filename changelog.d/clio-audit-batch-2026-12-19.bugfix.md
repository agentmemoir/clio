Skill install refuses a package path that runs through a symbolic link below the home directory, and its temp files are created exclusively, so a write never follows a link at the temp name.

A managed block write no longer deletes an entry it did not create at its temp name.

A relative `CLAUDE_CONFIG_DIR`, `CODEX_HOME` or `HOME` is refused before any file is written, and a relative `XDG_CONFIG_HOME` or `APPDATA` is ignored. The Linux harness binary check refuses a binary in a directory that other users can write, as the macOS check already did.

The key directory gate opens a directory that lacks the owner's read bit on macOS (modes `0300` and `0100`) through its search permission.

The `shared_store`, `shared_retrieve` and `shared_discard` tools refuse a target that the active tool profile hides.

Provider query values are percent-encoded, so a value cannot add a parameter.

The `source_text` byte maximum appears in the `canonical put` help.
