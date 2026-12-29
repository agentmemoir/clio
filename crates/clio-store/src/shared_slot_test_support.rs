// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the statements that give a test store the key
//! rows of a released store, where every bank seals under the shared slot of a
//! subject.
//!
//! ## Owns
//! - `on_shared_slot`, for banks that write under the shared slot
//! - `as_released`, for a store without key rows of a bank
//! - `RELEASED_SCHEMA`, for a store without the table of those rows
//!
//! ## Does not own
//! - The slot a first write gets (`first_write`)
//!
//! ## Boundary
//!
//! Changes to the key rows of a released store should normally require changes
//! here.
//!
//! Test-only. Never compiled into production builds.

use std::fmt::Write as _;

/// The statements that take a store back to the format of release 0.3.2, which
/// has no table for the key of a bank or for the records a push sends again,
/// records no owner of a sync copy, no peer's close of a triple and no close it
/// took or sent, keys a dead letter by its mutation id alone, and has none of the settings that later
/// upgrade steps write.
pub const RELEASED_SCHEMA: &str = "DROP TABLE subject_bank_keys;
     DROP TABLE sync_send_queue;
     DROP TABLE sync_closes;
     ALTER TABLE sync_mutations DROP COLUMN copy_owner;
     ALTER TABLE triples DROP COLUMN peer_close;
     ALTER TABLE task_records DROP COLUMN assistant;
     ALTER TABLE task_records DROP COLUMN source_memory_id;
     CREATE TABLE released_letters AS SELECT * FROM sync_dead_letter;
     DROP TABLE sync_dead_letter;
     CREATE TABLE sync_dead_letter (
       sync_mutation_id text PRIMARY KEY, bank_id text NOT NULL, reason_code text NOT NULL,
       detail text NOT NULL, envelope_json text NOT NULL,
       status text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'acked_skip')),
       first_seen text NOT NULL, last_error text, updated_at text);
     INSERT INTO sync_dead_letter
       SELECT sync_mutation_id, bank_id, reason_code, detail, envelope_json, status, first_seen,
         last_error, updated_at FROM released_letters;
     DROP TABLE released_letters;
     DELETE FROM schema_settings
       WHERE key IN ('dead_letters_keyed_by_bank', 'earlier_memtree_summaries_cleared_2',
         'purged_items_cleared', 'postgres_bootstrap_version');";

/// The statement that takes back the key rows `on_shared_slot` made, after the
/// writes, as a released store has none.
#[must_use]
pub fn as_released(subject: &str) -> String {
    format!("DELETE FROM subject_bank_keys WHERE subject_id = '{subject}' AND slot = subject_id;")
}

/// The statements that put `banks` on the shared key slot of `subject`, before
/// their first write. Released stores sealed every bank under that slot.
#[must_use]
pub fn on_shared_slot(banks: &[&str], subject: &str) -> String {
    let mut sql = format!(
        "INSERT INTO subject_keys (subject_id, dek_ref, status, created_at, updated_at)
         VALUES ('{subject}', 'local:{subject}:v1', 'active', 't0', 't0')
         ON CONFLICT (subject_id) DO NOTHING;"
    );
    for bank in banks {
        let _ = write!(
            sql,
            "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
             VALUES ('{bank}', '{subject}', '{subject}', 'unset', 't0');"
        );
    }
    sql
}

#[cfg(test)]
#[path = "shared_slot_test_support_tests.rs"]
mod shared_slot_test_support_tests;
