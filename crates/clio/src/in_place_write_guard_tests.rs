// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//!
//! # Responsibility
//!
//! Source guard for the writers that put a Clio-owned file under its final name.
//! Each one must reach that name only with its whole, synced content: an entry
//! is written beside the name and linked or renamed in, and is never created or
//! truncated where it stands. A stop part-way through an in-place write leaves a
//! partial file under the name, which every later run treats as the user's own.
//!
//! ## Owns
//! - The writers this guard covers and the calls that create or truncate in place
//!
//! ## Does not own
//! - The behaviour of each writer (see their own test modules)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

/// The writers whose final names must only ever appear whole.
const WRITERS: &[(&str, &str)] = &[
    (
        "agent_harness_write_backup.rs",
        include_str!("agent_harness_write_backup.rs"),
    ),
    ("compose_assets_fs.rs", include_str!("compose_assets_fs.rs")),
    ("compose_env.rs", include_str!("compose_env.rs")),
];

/// Calls that create or truncate an entry where it stands.
const IN_PLACE: &[&str] = &[
    "create_new(",
    "File::create(",
    ".create(true)",
    "fs::write(",
    "OFlags::TRUNC",
    "ftruncate(",
    "set_len(",
];

/// The production text of a writer: everything before its first test module.
fn production(source: &str) -> &str {
    source.split("#[cfg(test)]").next().unwrap_or(source)
}

#[test]
fn the_stop_sensitive_writers_never_create_or_truncate_a_name_in_place() {
    for (file, source) in WRITERS {
        let text = production(source);
        for call in IN_PLACE {
            assert!(
                !text.contains(call),
                "{file} calls {call} on a final name: write the bytes beside the name and link or rename them in"
            );
        }
        for line in text.lines().filter(|line| line.contains("OFlags::CREATE")) {
            assert!(
                line.contains("OFlags::EXCL"),
                "{file} creates without OFlags::EXCL: {}",
                line.trim()
            );
        }
    }
}
