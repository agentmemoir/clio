// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for stopping a write that would put content, or an
//! index row made from content, back on an item an erasure emptied.
//!
//! ## Owns
//! - The check of one stored item before such a write, for SQLite and Postgres
//!
//! ## Does not own
//! - The erased marker of a subject (`subject_slot`, `postgres_subject_slot`)
//! - The check of an item update or correction (`item_update`, `sqlite_correct`)
//!
//! ## Boundary
//!
//! Changes to when a stored item refuses a write that carries its content should
//! normally require changes here. Changes to what the write stores should not.
//!
//! Keep this module focused on the stored item a write replaces or indexes.

use crate::item_persist::{refuse_purged_content, shredded_subject_err};
use crate::migrate::IntoAmError;
use crate::postgres_subject_slot::subject_is_shredded_postgres_tx;
use crate::subject_slot::subject_is_shredded_sqlite;
use clio_types::{AmError, ErrorCode};
use rusqlite::OptionalExtension;

/// The refusal of a write for an item that is not in `bank_id`.
pub(crate) fn item_not_found(bank_id: &str, item_id: &str) -> AmError {
    AmError::new(
        ErrorCode::ItemNotFound,
        format!("item `{item_id}` not found in bank `{bank_id}`"),
    )
}

/// Whether `bank_id` holds the item, after a check that no erasure emptied it.
/// Call it inside the write transaction, which must hold the write lock of the
/// database ([`crate::subject_slot::begin_subject_write`]).
///
/// # Errors
/// [`ErrorCode::ErasedSubject`] for an item of an erased subject,
/// [`ErrorCode::UnreadableContent`] for a purged one, or storage failures.
pub(crate) fn holds_live_item_sqlite(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<bool, AmError> {
    let row: Option<(Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT subject_id, content_ciphertext FROM items WHERE id = ?1 AND bank_id = ?2",
            [item_id, bank_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .am("stored item lookup")?;
    let Some((subject, content)) = row else {
        return Ok(false);
    };
    if let Some(subject) = subject
        && subject_is_shredded_sqlite(tx, bank_id, &subject)?
    {
        return Err(shredded_subject_err(&subject));
    }
    refuse_purged_content(item_id, content.as_deref())?;
    Ok(true)
}

/// [`holds_live_item_sqlite`] on Postgres. The subject lock makes an erasure of
/// the item's own subject wait. An erasure of another subject purges the row under
/// a row lock only, so the row is locked before its content is read, and it stays
/// locked to the commit.
///
/// # Errors
/// As [`holds_live_item_sqlite`].
pub(crate) fn holds_live_item_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<bool, AmError> {
    let subject = tx
        .query_opt(
            "SELECT subject_id FROM items WHERE id = $1 AND bank_id = $2",
            &[&item_id, &bank_id],
        )
        .am("stored item subject lookup")?
        .and_then(|row| row.get::<_, Option<String>>(0));
    if let Some(subject) = subject
        && subject_is_shredded_postgres_tx(tx, bank_id, &subject)?
    {
        return Err(shredded_subject_err(&subject));
    }
    let row = tx
        .query_opt(
            "SELECT content_ciphertext FROM items WHERE id = $1 AND bank_id = $2 FOR UPDATE",
            &[&item_id, &bank_id],
        )
        .am("stored item lookup")?;
    let Some(row) = row else {
        return Ok(false);
    };
    refuse_purged_content(item_id, row.get(0))?;
    Ok(true)
}

#[cfg(test)]
#[path = "erased_row_guard_tests.rs"]
mod erased_row_guard_tests;

#[cfg(test)]
#[path = "erased_row_guard_race_tests.rs"]
mod erased_row_guard_race_tests;
