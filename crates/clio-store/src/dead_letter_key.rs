// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for giving the dead-letter table of an earlier
//! release its key of bank and mutation id. Earlier releases keyed it by the
//! mutation id alone, which two banks can share.
//!
//! ## Owns
//! - The SQLite rebuild and the Postgres key change, each run once
//! - The one rule for the rows an earlier release wrote, also those a restore
//!   loads: [`clear_rows`], then [`GIVE_BACK`]
//!
//! ## Does not own
//! - The key of a fresh database (`sql/001_core.sql`)
//! - The reads and writes of a dead letter (`sqlite_sync_state`,
//!   `postgres_sync_state`, `refused_push`)
//!
//! ## Boundary
//!
//! Changes to how an existing dead-letter table gets its key should normally
//! require changes here. Changes to what a dead letter stores should not.
//!
//! Keep this module focused on the upgrade of the dead-letter key.

use crate::REFUSED_SYNC_PAYLOAD;
use crate::copy_owner::BLANK_DEAD_LETTER;
use crate::migrate::{IntoAmError, SQL_CORE, now_iso};
use crate::sync_store::DLQ_COLS;
use clio_types::AmError;

/// The whole key of the table in an earlier release.
const EARLIER_KEY: &str = "sync_mutation_id";

/// Read the bank, the id and the envelope of every row, for [`other_owner`].
const READ_ROWS: &str = "SELECT bank_id, sync_mutation_id, envelope_json FROM sync_dead_letter";

/// Keep the row of a bank for its refusal of a change of another bank: nothing
/// says which bank an acknowledgement was for, and an open row drops no change.
/// The parameters stand in the order of their numbers, here and in
/// [`GIVE_BACK`], because SQLite counts a `$n` by its first use.
const OPEN_REFUSAL: &str =
    "UPDATE sync_dead_letter SET status = 'open' WHERE bank_id = $1 AND sync_mutation_id = $2";

/// Give bank `$1` an open row for its change that the cleared row of bank `$2`
/// held.
const GIVE_BACK: &str = "INSERT INTO sync_dead_letter (sync_mutation_id, bank_id, reason_code,
       detail, envelope_json, status, first_seen, updated_at)
     SELECT sync_mutation_id, $1, reason_code, detail, envelope_json, status, first_seen, updated_at
     FROM sync_dead_letter WHERE bank_id = $2 AND sync_mutation_id = $3
     ON CONFLICT (bank_id, sync_mutation_id) DO NOTHING";

/// The statements that clear every row of an earlier release. That release kept
/// one row for each id, so the bank of a row does not say whose change or whose
/// refusal text it holds. The peer still holds the change. A refused push keeps
/// its marker.
fn clear_rows() -> String {
    format!(
        "{BLANK_DEAD_LETTER} WHERE envelope_json <> '{REFUSED_SYNC_PAYLOAD}';
         UPDATE sync_dead_letter SET detail = 'content erased', last_error = NULL
           WHERE envelope_json = '{REFUSED_SYNC_PAYLOAD}';"
    )
}

/// A change stored under a bank that is not its own.
struct Misplaced {
    bank: String,
    id: String,
    owner: String,
}

/// The row as a [`Misplaced`] change, when its envelope names another bank. A
/// content-free row names none.
fn other_owner(bank: String, id: String, envelope_json: &str) -> Option<Misplaced> {
    let envelope: serde_json::Value = serde_json::from_str(envelope_json).ok()?;
    let owner = envelope.get("bank")?.as_str()?.to_owned();
    (owner != bank).then_some(Misplaced { bank, id, owner })
}

/// Rebuild an earlier SQLite table under its current key and convert its rows, in
/// the caller's transaction. SQLite cannot change a key in place. The drop takes
/// the index and the triggers with it; the schema text and the trigger installs
/// put them back.
///
/// # Errors
/// Storage failures.
pub(crate) fn converge_sqlite(tx: &rusqlite::Transaction<'_>) -> Result<(), AmError> {
    let key: Option<String> = tx
        .query_row(
            "SELECT group_concat(name) FROM pragma_table_info('sync_dead_letter') WHERE pk > 0",
            [],
            |row| row.get(0),
        )
        .am("dead-letter key read")?;
    if key.as_deref() != Some(EARLIER_KEY) {
        return Ok(());
    }
    let misplaced: Vec<Misplaced> = tx
        .prepare(READ_ROWS)
        .and_then(|mut rows| {
            rows.query_map([], |row| {
                let envelope: String = row.get(2)?;
                Ok(other_owner(row.get(0)?, row.get(1)?, &envelope))
            })?
            .filter_map(Result::transpose)
            .collect()
        })
        .am("dead-letter envelopes read")?;
    tx.execute_batch(&format!(
        "{}
         CREATE TABLE sync_dead_letter_rebuild AS SELECT {DLQ_COLS} FROM sync_dead_letter;
         DROP TABLE sync_dead_letter;
         {SQL_CORE}
         INSERT INTO sync_dead_letter ({DLQ_COLS}) SELECT {DLQ_COLS} FROM sync_dead_letter_rebuild;
         DROP TABLE sync_dead_letter_rebuild;",
        clear_rows()
    ))
    .am("dead-letter key rebuild")?;
    crate::bank_registration::install_sqlite_triggers(tx)?;
    crate::store_gate::install_sqlite(tx)?;
    for Misplaced { bank, id, owner } in &misplaced {
        tx.execute(OPEN_REFUSAL, [bank, id])
            .am("dead-letter refusal keep")?;
        tx.execute(GIVE_BACK, [owner, bank, id])
            .am("dead-letter change give back")?;
    }
    Ok(())
}

/// The setting that says every dead letter was written under the current key. A
/// restore replaces the settings with the archive's, and an archive of an
/// earlier release has no such row, so the next open handles the restored rows.
const SETTING: &str = "dead_letters_keyed_by_bank";

/// Give an earlier Postgres table its current key and convert its rows, once for
/// each set of rows a database is loaded with.
///
/// # Errors
/// Storage failures.
pub(crate) fn converge_pg(client: &mut postgres::Client) -> Result<(), AmError> {
    let done: bool = client
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM schema_settings WHERE key = $1)",
            &[&SETTING],
        )
        .am("dead-letter key setting read")?
        .get(0);
    if done {
        return Ok(());
    }
    let mut tx = client.transaction().am("dead-letter key begin")?;
    change_key(&mut tx)?;
    let misplaced: Vec<Misplaced> = tx
        .query(READ_ROWS, &[])
        .am("dead-letter envelopes read")?
        .iter()
        .filter_map(|row| other_owner(row.get(0), row.get(1), row.get(2)))
        .collect();
    tx.batch_execute(&clear_rows())
        .am("dead-letter content clear")?;
    for Misplaced { bank, id, owner } in &misplaced {
        tx.execute(OPEN_REFUSAL, &[bank, id])
            .am("dead-letter refusal keep")?;
        tx.execute(GIVE_BACK, &[owner, bank, id])
            .am("dead-letter change give back")?;
    }
    let now = now_iso();
    tx.execute(
        "INSERT INTO schema_settings (key, value, created_at, updated_at)
         VALUES ($1, '1', $2, $2)",
        &[&SETTING, &now],
    )
    .am("dead-letter key setting write")?;
    tx.commit().am("dead-letter key commit")
}

/// Replace the primary key when it is the one of an earlier release.
fn change_key(tx: &mut postgres::Transaction<'_>) -> Result<(), AmError> {
    let earlier = tx
        .query_opt(
            "SELECT c.conname::text FROM pg_constraint AS c
             JOIN pg_attribute AS a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1]
             WHERE c.conrelid = to_regclass('sync_dead_letter') AND c.contype = 'p'
               AND cardinality(c.conkey) = 1 AND a.attname = $1",
            &[&EARLIER_KEY],
        )
        .am("dead-letter key read")?;
    let Some(name) = earlier.map(|row| row.get::<_, String>(0)) else {
        return Ok(());
    };
    tx.batch_execute(&format!(
        "ALTER TABLE sync_dead_letter DROP CONSTRAINT \"{}\",
           ADD PRIMARY KEY (bank_id, sync_mutation_id)",
        name.replace('"', "\"\"")
    ))
    .am("dead-letter key change")
}

#[cfg(test)]
#[path = "dead_letter_key_tests.rs"]
mod dead_letter_key_tests;
