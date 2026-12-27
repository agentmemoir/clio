// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a caller's note about an item keeps when
//! the item is already erased: the record of the action, without the text.
//!
//! ## Owns
//! - The check whether a stored item is erased, for SQLite and Postgres
//! - The row about a link that is no longer stored
//! - The detail of a row about such an item
//!
//! ## Does not own
//! - The writes that store a note (`sqlite_assoc`, `sqlite_discard`,
//!   `sqlite_hygiene`, and their Postgres twins)
//! - Clearing the notes an erasure finds (`erase_notes`)
//!
//! ## Boundary
//!
//! Changes to which item counts as erased for a later note should normally
//! require changes here. Changes to what an erasure clears should not.
//!
//! Keep this module focused on notes written after the erasure.
//!
//! The row a write leaves is the one an erasure leaves when it runs second, so
//! the order of the two does not matter.

use crate::assoc::cut_explicit_id;
use crate::erase_notes::{ERASED_NOTE, NOTE_KEYS};
use crate::migrate::IntoAmError;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::subject_is_shredded_postgres_tx;
use crate::subject_slot::subject_is_shredded_sqlite;
use clio_types::AmError;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

/// The detail key under which an audit row about a link quotes its relationship.
const QUOTED: &str = "relationship";

/// Whether `bank_id` stores `item_id` and its content is purged or its subject
/// erased. An id no item has gives `false`: an erasure keeps the row.
///
/// # Errors
/// Storage failures.
pub(crate) fn item_is_erased_sqlite(
    conn: &rusqlite::Connection,
    bank_id: &str,
    item_id: &str,
) -> Result<bool, AmError> {
    let row: Option<(Option<String>, bool)> = conn
        .query_row(
            "SELECT subject_id, COALESCE(content_ciphertext, '') = '' FROM items
             WHERE id = ?1 AND bank_id = ?2",
            [item_id, bank_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .am("erased item lookup")?;
    match row {
        Some((Some(subject), false)) => subject_is_shredded_sqlite(conn, bank_id, &subject),
        Some((_, purged)) => Ok(purged),
        None => Ok(false),
    }
}

/// [`item_is_erased_sqlite`] on Postgres. The write lock of the item's subject and
/// then the item row stay locked to the end of the transaction, in the order every
/// other write takes them. An erasure takes that lock, or updates that row, before
/// it reads the notes, so it waits for this write and clears it, or this check sees
/// what it committed. A transaction that checks several items takes the locks of
/// their subjects first, in byte order.
///
/// # Errors
/// Storage failures.
pub(crate) fn item_is_erased_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<bool, AmError> {
    let subject = tx
        .query_opt(
            "SELECT subject_id FROM items WHERE id = $1 AND bank_id = $2",
            &[&item_id, &bank_id],
        )
        .am("erased item subject lookup pg")?
        .and_then(|row| row.get::<_, Option<String>>(0));
    if let Some(subject) = subject {
        lock_subject_write_tx(tx, &subject)?;
    }
    let row = tx
        .query_opt(
            "SELECT subject_id, COALESCE(content_ciphertext, '') = '' FROM items
             WHERE id = $1 AND bank_id = $2 FOR NO KEY UPDATE",
            &[&item_id, &bank_id],
        )
        .am("erased item lookup pg")?;
    match row.map(|r| (r.get::<_, Option<String>>(0), r.get(1))) {
        Some((Some(subject), false)) => subject_is_shredded_postgres_tx(tx, bank_id, &subject),
        Some((_, purged)) => Ok(purged),
        None => Ok(false),
    }
}

/// `detail` with the same text replaced that an erasure replaces.
pub(crate) fn detail_without_notes(detail: &Value) -> Value {
    let Value::Object(keys) = detail else {
        return json!({"erased": true});
    };
    let mut keys = keys.clone();
    for key in NOTE_KEYS {
        if let Some(text) = keys.get_mut(key) {
            *text = ERASED_NOTE.into();
        }
    }
    Value::Object(keys)
}

/// Whether an audit row about the link `item_id` quotes its relationship while
/// `bank_id` no longer stores the link. An erasure of an endpoint removes the link
/// and can run between the link and its audit row.
///
/// # Errors
/// Storage failures.
pub(crate) fn quotes_lost_link_sqlite(
    conn: &rusqlite::Connection,
    bank_id: &str,
    item_id: Option<&str>,
    detail: &Value,
) -> Result<bool, AmError> {
    if detail.get(QUOTED).is_none() {
        return Ok(false);
    }
    conn.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM assoc_edges WHERE bank_id = ?1 AND id = ?2)",
        rusqlite::params![bank_id, item_id],
        |row| row.get(0),
    )
    .am("audited link lookup")
}

/// [`quotes_lost_link_sqlite`] on Postgres. The link stays locked to the end of the
/// transaction, so an erasure that removes it waits, and then finds the audit row.
///
/// # Errors
/// Storage failures.
pub(crate) fn quotes_lost_link_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: Option<&str>,
    detail: &Value,
) -> Result<bool, AmError> {
    if detail.get(QUOTED).is_none() {
        return Ok(false);
    }
    Ok(tx
        .query_opt(
            "SELECT 1 FROM assoc_edges WHERE bank_id = $1 AND id = $2 FOR SHARE",
            &[&bank_id, &item_id],
        )
        .am("audited link lookup pg")?
        .is_none())
}

/// The item id and the detail of an audit row about a lost link, as an erasure
/// leaves them: the id of a link ends with its relationship.
pub(crate) fn lost_link_audit<'a>(
    item_id: Option<&'a str>,
    detail: &Value,
) -> (Option<&'a str>, Value) {
    (
        item_id.map(|id| cut_explicit_id(id).unwrap_or(id)),
        detail_without_notes(detail),
    )
}

#[cfg(test)]
#[path = "erased_item_note_tests.rs"]
mod erased_item_note_tests;
