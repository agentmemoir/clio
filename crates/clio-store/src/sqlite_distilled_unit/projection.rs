// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for writing a distilled unit's record into the
//! snapshot of its current revision item on SQLite, inside the caller's
//! transaction, so that the next push sends what changed.
//!
//! ## Owns
//! - The re-seal of the current revision item's content
//! - The change stamp and the send queue row of that write
//!
//! ## Does not own
//! - What the snapshot carries (`distilled_revision`)
//! - The record rows (`sqlite_distilled_unit`) and the discard cascade
//!
//! ## Boundary
//!
//! A change to how the projection reaches the item row should require changes
//! here. A change to what it carries should not.
//!
//! Keep this module focused on that one write.

use crate::distilled_revision::snapshot_projection;
use crate::distilled_unit::DistilledUnitRecord;
use crate::item_persist::{open_dual, seal_dual_content};
use crate::migrate::{IntoAmError, next_second_stamp};
use crate::subject_slot::{subject_is_shredded_sqlite, subject_slot_sqlite};
use clio_types::AmError;
use rusqlite::{OptionalExtension, Transaction, params};

/// The current revision item's ciphertext, stored subject, `tx_until` and change stamp.
type CurrentItem = (Option<String>, Option<String>, Option<String>, String);

/// [`CurrentItem`], or `None` when the row is missing.
fn load_current_item_tx(
    tx: &Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<Option<CurrentItem>, AmError> {
    tx.query_row(
        "SELECT content_ciphertext, subject_id, tx_until, COALESCE(updated_at, created_at)
         FROM items WHERE id = ?1 AND bank_id = ?2",
        params![item_id, bank_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .optional()
    .am("distilled unit current item load")
}

/// Re-project the current revision item's snapshot from `record` and re-seal
/// the content inside the caller's transaction. The gist and context halves
/// are preserved byte for byte; only the snapshot projection moves.
///
/// A projection that does not move writes nothing. One that moves gives the item
/// a later stamp and queues it, so every other node takes the new content, and an
/// edit of the item made there after that stamp stays.
///
/// Returns `Ok(false)` when the row is unreadable — no ciphertext, no subject,
/// a closed row, an erased subject, or a body that will not decrypt: the unit
/// is dead and its record must stay untouched.
pub(crate) fn reproject_snapshot_tx(
    tx: &Transaction<'_>,
    kms: &dyn crate::dek::DekProvider,
    record: &DistilledUnitRecord,
) -> Result<bool, AmError> {
    let item_id = record.current_revision_item_id();
    let Some((cipher, subject, tx_until, stamp)) =
        load_current_item_tx(tx, &record.bank_id, &item_id)?
    else {
        return Ok(false);
    };
    let Some(cipher) = cipher.filter(|c| !c.is_empty()) else {
        return Ok(false);
    };
    let Some(subject) = subject else {
        return Ok(false);
    };
    // A row closed outside reconciliation (an operator correction) is history,
    // and an erased subject seals nothing more: neither is rewritten.
    if tx_until.is_some() || subject_is_shredded_sqlite(tx, &record.bank_id, &subject)? {
        return Ok(false);
    }
    // An unreadable body is a dead unit, exactly like a purged or shredded
    // row: the operator is discarding an unrelated item, and one damaged
    // derived row must not reject that discard. `is_unreadable_content` is the
    // workspace predicate covering a malformed envelope, a shredded subject,
    // and a missing or mismatched key. Any other failure — a backend that is
    // down, say — still propagates and rolls the discard back.
    let dual = match open_dual(kms, &item_id, &cipher) {
        Ok(dual) => dual,
        Err(err) if crate::content_read_errors::is_unreadable_content(&err) => return Ok(false),
        Err(err) => return Err(err),
    };
    let projection = snapshot_projection(record);
    if dual.snapshot.as_ref() == Some(&projection) {
        return Ok(true);
    }
    let slot = subject_slot_sqlite(tx, &record.bank_id, &subject)?;
    let sealed = seal_dual_content(
        kms,
        &item_id,
        &slot,
        Some(projection),
        dual.gist,
        dual.context,
    )?;
    tx.execute(
        "UPDATE items SET content_ciphertext = ?1, updated_at = ?2
         WHERE id = ?3 AND bank_id = ?4",
        params![sealed, next_second_stamp(&stamp), item_id, record.bank_id],
    )
    .am("distilled unit snapshot reprojection")?;
    // Also under the sync actor: a discard that arrives by sync rewrites the item
    // of a unit this node holds, and no other node sends that rewrite.
    crate::send_queue_sqlite::queue_if_passed(tx, &record.bank_id, "item", &item_id, "")?;
    Ok(true)
}

#[cfg(test)]
#[path = "projection_tests.rs"]
mod projection_tests;
