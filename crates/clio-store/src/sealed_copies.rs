// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sync copies this server sealed itself: which
//! banks hold one sealed under a given key slot, and blanking them once the key
//! in the slot is destroyed.
//!
//! ## Owns
//! - The match of a server-sealed copy to the slot its plain envelope names
//! - The banks that hold such a copy, and whether one bank does, for SQLite and
//!   Postgres
//! - Blanking such copies in every bank, for SQLite and Postgres
//!
//! ## Does not own
//! - Which slot seals a payload, and the reseal pass (`journal_seal`)
//! - Copies matched by a record or a recorded owner (`erase_sync_copies`)
//! - The blanked form of a row (`copy_owner`)
//!
//! ## Boundary
//!
//! Changes to how a stored copy names its key slot should normally require
//! changes here. Changes to which erasures blank a copy should not.
//!
//! Keep this module focused on copies found by their key slot.

use crate::copy_owner::{BLANK_DEAD_LETTER, BLANK_JOURNAL};
use crate::migrate::IntoAmError;
use clio_types::AmError;
use postgres::GenericClient;
use serde_json::Value;

/// A journal row sealed under the slot whose envelope head is `$1`. A row a
/// client sealed holds that client's mutation, not an envelope of this server.
const JOURNAL: &str =
    "WHERE encrypted = 0 AND substr(content_sealed, 1, length(CAST($1 AS TEXT))) = $1";

/// A dead letter that took the sealed content of such a row. Every other dead
/// letter holds a whole mutation, whose text never starts like an envelope.
const DEAD_LETTER: &str = "WHERE substr(envelope_json, 1, length(CAST($1 AS TEXT))) = $1";

/// The head of an envelope sealed under `slot`.
pub(crate) fn envelope_head(slot: &str) -> String {
    format!(r#"{{"subject_id":{},"#, Value::from(slot))
}

/// Both tables, for the banks of the matching rows.
fn banks_sql() -> String {
    format!(
        "SELECT bank_id FROM sync_mutations {JOURNAL}
         UNION SELECT bank_id FROM sync_dead_letter {DEAD_LETTER} ORDER BY bank_id"
    )
}

/// The banks that hold a copy this server sealed under `slot`, sorted.
///
/// # Errors
/// Storage failures.
pub(crate) fn sealed_copy_banks_sqlite(
    conn: &rusqlite::Connection,
    slot: &str,
) -> Result<Vec<String>, AmError> {
    conn.prepare(&banks_sql())
        .am("sealed copy banks prepare")?
        .query_map([envelope_head(slot)], |row| row.get(0))
        .am("sealed copy banks query")?
        .collect::<Result<_, _>>()
        .am("sealed copy banks rows")
}

/// The Postgres twin of [`sealed_copy_banks_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn sealed_copy_banks_postgres(
    client: &mut impl GenericClient,
    slot: &str,
) -> Result<Vec<String>, AmError> {
    Ok(client
        .query(&banks_sql(), &[&envelope_head(slot)])
        .am("sealed copy banks query")?
        .iter()
        .map(|row| row.get(0))
        .collect())
}

/// Both tables, for one matching row of the bank `$2`.
fn holds_sql() -> String {
    format!(
        "SELECT EXISTS (SELECT 1 FROM sync_mutations {JOURNAL} AND bank_id = $2)
             OR EXISTS (SELECT 1 FROM sync_dead_letter {DEAD_LETTER} AND bank_id = $2)"
    )
}

/// Whether `bank_id` holds a copy this server sealed under `slot`. Reads the rows
/// of that bank only.
///
/// # Errors
/// Storage failures.
pub(crate) fn holds_sealed_copy_sqlite(
    conn: &rusqlite::Connection,
    bank_id: &str,
    slot: &str,
) -> Result<bool, AmError> {
    conn.query_row(
        &holds_sql(),
        rusqlite::params![envelope_head(slot), bank_id],
        |row| row.get(0),
    )
    .am("sealed copy of a bank")
}

/// The Postgres twin of [`holds_sealed_copy_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn holds_sealed_copy_postgres(
    client: &mut impl GenericClient,
    bank_id: &str,
    slot: &str,
) -> Result<bool, AmError> {
    Ok(client
        .query_one(&holds_sql(), &[&envelope_head(slot), &bank_id])
        .am("sealed copy of a bank")?
        .get(0))
}

/// Blank every copy sealed under `slot`, in every bank, inside the caller's
/// transaction. Call it for a slot whose key is destroyed, or is destroyed next.
///
/// # Errors
/// Storage failures.
pub(crate) fn blank_sqlite(tx: &rusqlite::Transaction<'_>, slot: &str) -> Result<usize, AmError> {
    let head = envelope_head(slot);
    let journal = tx
        .execute(&format!("{BLANK_JOURNAL} {JOURNAL}"), [&head])
        .am("journal blank")?;
    let quarantined = tx
        .execute(&format!("{BLANK_DEAD_LETTER} {DEAD_LETTER}"), [&head])
        .am("dead letter blank")?;
    Ok(journal + quarantined)
}

/// The Postgres twin of [`blank_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn blank_postgres(
    tx: &mut postgres::Transaction<'_>,
    slot: &str,
) -> Result<u64, AmError> {
    let head = envelope_head(slot);
    let journal = tx
        .execute(&format!("{BLANK_JOURNAL} {JOURNAL}"), &[&head])
        .am("journal blank")?;
    let quarantined = tx
        .execute(&format!("{BLANK_DEAD_LETTER} {DEAD_LETTER}"), &[&head])
        .am("dead letter blank")?;
    Ok(journal + quarantined)
}

/// A direct item of the subject `$3` in the bank `$2` whose content is sealed
/// under another slot than the one whose envelope head is `$1`. SQLite numbers
/// the parameters in the order of their first use, so that order is 1, 2, 3.
const CLEAR_OTHER_KEYS: &str = "UPDATE items SET content_ciphertext = NULL
     WHERE substr(content_ciphertext, 1, length(CAST($1 AS TEXT))) <> $1
       AND bank_id = $2 AND subject_id = $3";

/// Clear the content of every item of `subject_id` in `bank_id` that is not
/// sealed under `slot`, inside the caller's transaction. The erasure of `slot`
/// destroys one key, so content a release from before the per-bank keys sealed
/// under another key would stay readable in a bank the erasure reports erased.
///
/// # Errors
/// Storage failures.
pub(crate) fn clear_other_keys_sqlite(
    tx: &rusqlite::Transaction<'_>,
    slot: &str,
    bank_id: &str,
    subject_id: &str,
) -> Result<usize, AmError> {
    tx.execute(
        CLEAR_OTHER_KEYS,
        rusqlite::params![envelope_head(slot), bank_id, subject_id],
    )
    .am("erase content under another key")
}

/// The Postgres twin of [`clear_other_keys_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn clear_other_keys_postgres(
    tx: &mut postgres::Transaction<'_>,
    slot: &str,
    bank_id: &str,
    subject_id: &str,
) -> Result<u64, AmError> {
    tx.execute(
        CLEAR_OTHER_KEYS,
        &[&envelope_head(slot), &bank_id, &subject_id],
    )
    .am("erase content under another key")
}

#[cfg(test)]
#[path = "sealed_copies_tests.rs"]
pub(crate) mod sealed_copies_tests;
