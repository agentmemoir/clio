// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for telling, for one stored item row, whether the
//! subject of that row is erased, without opening its content.
//!
//! ## Owns
//! - The SQL condition over an `items` row, valid on SQLite and Postgres
//! - The refusal of a read that finds no content in a row of an erased subject
//!
//! ## Does not own
//! - The erased marker itself and its write guard (`subject_slot`,
//!   `postgres_subject_slot`)
//! - Clearing the content of a row (`sealed_copies`, `sqlite_erase_purge`,
//!   `postgres_erase`)
//!
//! ## Boundary
//!
//! Changes to how a stored row maps to the erased marker of its subject should
//! normally require changes here. Changes to what a reader does with an erased
//! row should not.
//!
//! Keep this module focused on stored rows of an erased subject.

use crate::item_persist::shredded_subject_err;
use crate::migrate::IntoAmError;
use clio_types::AmError;

/// True for an `items` row whose subject is erased. The key row of the bank and
/// subject decides, and the shared one without it.
pub(crate) const SUBJECT_ERASED: &str = "COALESCE(\
    (SELECT k.shredded_at IS NOT NULL FROM subject_bank_keys k \
     WHERE k.bank_id = items.bank_id AND k.subject_id = items.subject_id), \
    (SELECT k.shredded_at IS NOT NULL FROM subject_keys k \
     WHERE k.subject_id = items.subject_id), FALSE)";

fn row_erased_sql() -> String {
    format!("SELECT {SUBJECT_ERASED} FROM items WHERE id = $1 AND bank_id = $2")
}

/// Refuse the read of a row without content when its subject is erased. An
/// erasure clears the content its own key does not seal, so such a row reports
/// the erased subject like a row whose key is gone.
///
/// # Errors
/// [`clio_types::ErrorCode::ErasedSubject`], or storage failures.
pub(crate) fn refuse_erased_row_sqlite(
    conn: &rusqlite::Connection,
    bank_id: &str,
    item_id: &str,
) -> Result<(), AmError> {
    let erased: bool = conn
        .query_row(&row_erased_sql(), [item_id, bank_id], |row| row.get(0))
        .am("erased row probe")?;
    if erased {
        return Err(shredded_subject_err());
    }
    Ok(())
}

/// The Postgres twin of [`refuse_erased_row_sqlite`].
///
/// # Errors
/// As [`refuse_erased_row_sqlite`].
pub(crate) fn refuse_erased_row_postgres(
    client: &mut postgres::Client,
    bank_id: &str,
    item_id: &str,
) -> Result<(), AmError> {
    let row = client
        .query_one(&row_erased_sql(), &[&item_id, &bank_id])
        .am("erased row probe")?;
    if row.get(0) {
        return Err(shredded_subject_err());
    }
    Ok(())
}

#[cfg(test)]
#[path = "erased_subject_rows_tests.rs"]
mod erased_subject_rows_tests;
