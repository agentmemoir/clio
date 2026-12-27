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
//! - The Postgres rows an earlier release wrote, also those a restore loads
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

use crate::ERASED_SYNC_PAYLOAD;
use crate::copy_owner::BLANK_DEAD_LETTER;
use crate::migrate::{IntoAmError, SQL_CORE, now_iso};
use crate::sync_store::DLQ_COLS;
use clio_types::AmError;

/// The whole key of the table in an earlier release.
const EARLIER_KEY: &str = "sync_mutation_id";

/// Rebuild an earlier SQLite table under its current key, in the caller's
/// transaction. SQLite cannot change a key in place. A row kept the bank that
/// opened it, so every row is copied as it is, except that a row without content
/// first gets the fixed text of such a row. The drop takes the index and the
/// triggers with it; the schema text and the trigger installs put them back.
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
    tx.execute_batch(&format!(
        "{BLANK_DEAD_LETTER} WHERE envelope_json = '{ERASED_SYNC_PAYLOAD}';
         CREATE TABLE sync_dead_letter_rebuild AS SELECT {DLQ_COLS} FROM sync_dead_letter;
         DROP TABLE sync_dead_letter;
         {SQL_CORE}
         INSERT INTO sync_dead_letter ({DLQ_COLS}) SELECT {DLQ_COLS} FROM sync_dead_letter_rebuild;
         DROP TABLE sync_dead_letter_rebuild;"
    ))
    .am("dead-letter key rebuild")?;
    crate::bank_registration::install_sqlite_triggers(tx)?;
    crate::store_gate::install_sqlite(tx)
}

/// The setting that says every dead letter was written under the current key. A
/// restore replaces the settings with the archive's, and an archive of an
/// earlier release has no such row, so the next open handles the restored rows.
const SETTING: &str = "dead_letters_keyed_by_bank";

/// Give an earlier Postgres table its current key, and convert the rows an
/// earlier release wrote, once for each set of rows a database is loaded with.
///
/// That release kept one row for each id, under the bank of the last refusal, so
/// the bank of a row does not say whose change it holds. No converted row keeps
/// its content, and no later pull writes text on a row without content. The peer
/// still holds the change. A change that sits under another bank gets an open row
/// in its own.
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
    let rows = tx
        .query(
            "SELECT bank_id, sync_mutation_id, envelope_json FROM sync_dead_letter",
            &[],
        )
        .am("dead-letter envelopes read")?;
    // A refusal without content keeps its detail, which no pull writes again.
    tx.execute(
        &format!("{BLANK_DEAD_LETTER} WHERE envelope_json <> $1"),
        &[&crate::REFUSED_SYNC_PAYLOAD],
    )
    .am("dead-letter content drop")?;
    for row in &rows {
        let (bank, id, envelope): (&str, &str, &str) = (row.get(0), row.get(1), row.get(2));
        if let Some(owner) = envelope_bank(envelope).filter(|owner| owner != bank) {
            give_back(&mut tx, bank, id, &owner)?;
        }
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

/// The bank a stored change names. A content-free row names none.
fn envelope_bank(envelope_json: &str) -> Option<String> {
    let envelope: serde_json::Value = serde_json::from_str(envelope_json).ok()?;
    Some(envelope.get("bank")?.as_str()?.to_owned())
}

/// Give the change that the blanked row of `bank` held an open row in its own
/// bank, `owner`. The row of `bank` stands for the refusal there and opens too:
/// nothing says which bank an acknowledgement was for, and an open row drops no
/// change.
fn give_back(
    tx: &mut postgres::Transaction<'_>,
    bank: &str,
    id: &str,
    owner: &str,
) -> Result<(), AmError> {
    tx.execute(
        "UPDATE sync_dead_letter SET status = 'open' WHERE bank_id = $1 AND sync_mutation_id = $2",
        &[&bank, &id],
    )
    .am("dead-letter refusal keep")?;
    tx.execute(
        "INSERT INTO sync_dead_letter (sync_mutation_id, bank_id, reason_code, detail,
           envelope_json, status, first_seen, updated_at)
         SELECT sync_mutation_id, $3, reason_code, detail, envelope_json, status, first_seen,
           updated_at
         FROM sync_dead_letter WHERE bank_id = $1 AND sync_mutation_id = $2
         ON CONFLICT (bank_id, sync_mutation_id) DO NOTHING",
        &[&bank, &id, &owner],
    )
    .am("dead-letter change give back")?;
    Ok(())
}

#[cfg(test)]
#[path = "dead_letter_key_tests.rs"]
mod dead_letter_key_tests;
