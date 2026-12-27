// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for moving one bank off the shared key slot of a
//! subject: it seals the content the bank holds again under a slot of its own.
//!
//! ## Owns
//! - `move_sqlite` / `move_postgres`, the move inside the caller's transaction
//! - The list of columns that hold content of one subject, which the restore
//!   check reads too
//!
//! ## Does not own
//! - Whether a bank moves at all (`pair_slot_store`)
//! - The slot a new pair starts with (`first_write`)
//! - Values sealed under the key of a bank (`bank_key_rekey`)
//!
//! ## Boundary
//!
//! Changes to which columns hold content sealed for a subject should normally
//! require changes here. Changes to when a bank moves should not.
//!
//! Keep this module focused on sealing the content of one pair again.
//!
//! A value that no key opens is damaged, and stays as it is.

use crate::dek::{CiphertextEnvelope, DekProvider, composite_row_id};
use crate::journal_seal::JOURNAL_FIELD;
use crate::migrate::IntoAmError;
use crate::sealed_copies::envelope_head;
use clio_types::AmError;
use zeroize::Zeroizing;

/// One column that holds content sealed for a subject.
struct Column {
    table: &'static str,
    name: &'static str,
    /// Field role in the envelope AAD.
    field: &'static str,
}

const fn column(table: &'static str, name: &'static str, field: &'static str) -> Column {
    Column { table, name, field }
}

/// A dead letter can hold the sealed content of the journal row of its change.
const COLUMNS: [Column; 10] = [
    column("items", "content_ciphertext", "item.content"),
    column("triples", "object_ciphertext", "triple.object"),
    column("task_records", "definition_cipher", "task.definition"),
    column("task_records", "steps_cipher", "task.steps"),
    column(
        "failure_records",
        "what_failed_cipher",
        "failure.what_failed",
    ),
    column("failure_records", "lesson_cipher", "failure.lesson"),
    column("beliefs", "proposition_ciphertext", "belief.proposition"),
    column("beliefs", "context_cipher", "belief.context"),
    column("sync_mutations", "content_sealed", JOURNAL_FIELD),
    column("sync_dead_letter", "envelope_json", JOURNAL_FIELD),
];

/// Every column that can hold content sealed for a subject, with its table.
pub fn subject_sealed_columns() -> impl Iterator<Item = (&'static str, &'static str)> {
    COLUMNS.iter().map(|column| (column.table, column.name))
}

impl Column {
    /// Whether the table holds sync copies, whose rows are named by their change.
    fn is_copy(&self) -> bool {
        self.field == JOURNAL_FIELD
    }

    fn id(&self) -> &'static str {
        if self.is_copy() {
            "sync_mutation_id"
        } else {
            "id"
        }
    }

    /// The rows of the bank `$1` whose envelope head is `$2`.
    fn scan(&self) -> String {
        let Self { table, name, .. } = self;
        format!(
            "SELECT {}, {name} FROM {table}
             WHERE bank_id = $1 AND substr({name}, 1, length(CAST($2 AS TEXT))) = $2",
            self.id()
        )
    }

    fn update(&self) -> String {
        let Self { table, name, .. } = self;
        format!(
            "UPDATE {table} SET {name} = $1 WHERE bank_id = $2 AND {} = $3",
            self.id()
        )
    }

    /// `sealed` under `slot`, or `None` when it does not open.
    fn reseal(
        &self,
        kms: &dyn DekProvider,
        bank_id: &str,
        id: &str,
        sealed: &str,
        slot: &str,
    ) -> Result<Option<String>, AmError> {
        let Ok(envelope) = CiphertextEnvelope::from_storage_string(sealed) else {
            return Ok(None);
        };
        let row_id = if self.is_copy() {
            composite_row_id(&[bank_id, id])
        } else {
            id.to_owned()
        };
        let plain = match kms.decrypt(self.field, &row_id, &envelope) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(e) if crate::is_unreadable_content(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let moved = kms.encrypt(self.field, &row_id, slot, &plain)?;
        Ok(Some(moved.to_storage_string()))
    }
}

/// Seal every value `bank_id` holds under the slot `from` again under `to`.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn move_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
    bank_id: &str,
    from: &str,
    to: &str,
) -> Result<(), AmError> {
    let head = envelope_head(from);
    for column in &COLUMNS {
        let rows: Vec<(String, String)> = tx
            .prepare(&column.scan())
            .am("slot move prepare")?
            .query_map([bank_id, head.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
            .am("slot move scan")?
            .collect::<Result<_, _>>()
            .am("slot move row")?;
        for (id, sealed) in rows {
            if let Some(moved) = column.reseal(kms, bank_id, &id, &sealed, to)? {
                tx.execute(&column.update(), [moved.as_str(), bank_id, &id])
                    .am("slot move update")?;
            }
        }
    }
    Ok(())
}

/// The Postgres twin of [`move_sqlite`].
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn move_postgres(
    tx: &mut postgres::Transaction<'_>,
    kms: &dyn DekProvider,
    bank_id: &str,
    from: &str,
    to: &str,
) -> Result<(), AmError> {
    let head = envelope_head(from);
    for column in &COLUMNS {
        let rows = tx
            .query(&column.scan(), &[&bank_id, &head])
            .am("slot move scan")?;
        for row in rows {
            let (id, sealed): (String, String) = (row.get(0), row.get(1));
            if let Some(moved) = column.reseal(kms, bank_id, &id, &sealed, to)? {
                tx.execute(&column.update(), &[&moved, &bank_id, &id])
                    .am("slot move update")?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "slot_move_tests.rs"]
mod slot_move_tests;
