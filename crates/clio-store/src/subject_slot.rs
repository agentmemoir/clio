// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the one rule that maps a bank and a subject
//! to the key slot their content is sealed under, and to the row that holds the
//! key reference and the erased marker of that slot.
//!
//! ## Owns
//! - `slot_in_use_sqlite`, the lookup that also answers for an erased pair
//! - `subject_slot_sqlite`, the resolver, and `SqliteStore::subject_key`, the
//!   resolved slot with its live key
//! - `live_subject_slot_sqlite`, the slot of a subject no erasure reached
//! - The key row a pair gets at its first write
//! - `begin_subject_write`, the transaction both run in
//! - `record_subject_key_sqlite`, the key-row write with its erased guard
//! - `subject_is_shredded_sqlite`, the erased marker of a bank and subject
//!
//! ## Does not own
//! - The choice of the slot a new pair starts with (`first_write`)
//! - The slot names (`bank_slot`) and the keys behind them (the key store)
//! - Sealing content (callers seal under the slot they get here)
//! - The slot of a bank itself, used for persona and `MemTree` content
//!
//! ## Boundary
//!
//! Changes to which slot or key row a bank and subject use should normally
//! require changes here. Changes to what is sealed should not.
//!
//! Keep this module focused on resolving the slot of a bank and subject.
//!
//! A row in `subject_bank_keys` for the pair decides everything: the slot, the
//! key reference, and the erased marker. Without one, the pair uses the shared
//! slot, which is named by the subject id and recorded in `subject_keys`. Only
//! `SqliteStore::subject_key`, the write entry, creates the row of a pair; the
//! other readers create nothing.

use crate::first_write::first_slot;
use crate::item_persist::{check_subject_reactivation, shredded_subject_err};
use crate::migrate::{IntoAmError, now_iso};
use crate::sealed_copies::holds_sealed_copy_sqlite;
use crate::sqlite::SqliteStore;
use clio_types::AmError;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

/// The key a bank seals one subject's content under.
pub(crate) struct SubjectKey {
    /// Key-store slot name, passed to every seal as the key name.
    pub(crate) slot: String,
    /// Opaque key reference for the key row.
    pub(crate) dek_ref: String,
}

/// Open the transaction of a write that resolves a slot first.
///
/// It takes the write lock at once. A transaction that starts with a read and
/// then writes fails without waiting when another process wrote in between.
///
/// # Errors
/// Storage failures.
pub(crate) fn begin_subject_write<'c>(
    conn: &'c mut Connection,
    what: &'static str,
) -> Result<Transaction<'c>, AmError> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
        .am(what)
}

/// The key slot `bank_id` uses for `subject_id`.
///
/// Call it inside the write transaction that stores the sealed value, so the
/// row it reads cannot change before the commit. A write that records no key
/// row also asks [`subject_is_shredded_sqlite`], which reads the shared row.
///
/// # Errors
/// [`clio_types::ErrorCode::ErasedSubject`] when the row of the pair is marked
/// shredded, or storage failures.
pub(crate) fn subject_slot_sqlite(
    conn: &Connection,
    bank_id: &str,
    subject_id: &str,
) -> Result<String, AmError> {
    let row = own_row(conn, bank_id, subject_id)?;
    live_own_slot(row).map(|slot| slot.unwrap_or_else(|| subject_id.to_owned()))
}

/// The slot of the pair's own row, or a refusal when the row is shredded.
fn live_own_slot(row: Option<(String, bool)>) -> Result<Option<String>, AmError> {
    match row {
        Some((_, true)) => Err(shredded_subject_err()),
        row => Ok(row.map(|(slot, _)| slot)),
    }
}

/// The row of the pair, when it has one: its slot and erased marker.
pub(crate) fn own_row(
    conn: &Connection,
    bank_id: &str,
    subject_id: &str,
) -> Result<Option<(String, bool)>, AmError> {
    conn.query_row(
        "SELECT slot, shredded_at IS NOT NULL FROM subject_bank_keys
         WHERE bank_id = ?1 AND subject_id = ?2",
        params![bank_id, subject_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .am("subject slot lookup")
}

/// The key slot `bank_id` uses for `subject_id`, also after an erasure, and
/// whether the row of the pair is marked shredded. An erasure and its retry
/// need the slot of an erased pair; a write must use [`subject_slot_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn slot_in_use_sqlite(
    conn: &Connection,
    bank_id: &str,
    subject_id: &str,
) -> Result<(String, bool), AmError> {
    Ok(own_row(conn, bank_id, subject_id)?.unwrap_or_else(|| (subject_id.to_owned(), false)))
}

/// The key slot `bank_id` uses for `subject_id`, for a write that records no key
/// row. The marker that decides for the pair is read first, so an erased
/// subject never gets a key.
///
/// # Errors
/// [`clio_types::ErrorCode::ErasedSubject`] for an erased subject, or storage
/// failures.
pub(crate) fn live_subject_slot_sqlite(
    conn: &Connection,
    bank_id: &str,
    subject_id: &str,
) -> Result<String, AmError> {
    if subject_is_shredded_sqlite(conn, bank_id, subject_id)? {
        return Err(shredded_subject_err());
    }
    subject_slot_sqlite(conn, bank_id, subject_id)
}

impl SqliteStore {
    /// The slot `bank_id` uses for `subject_id`, with a live key in it. The first
    /// write of a pair chooses its slot and records its key row.
    ///
    /// Call it inside a [`begin_subject_write`] transaction, so two first writes
    /// of one pair run one after the other.
    ///
    /// # Errors
    /// An erased or denied subject, or storage and key-store failures.
    pub(crate) fn subject_key(
        &self,
        tx: &Transaction<'_>,
        bank_id: &str,
        subject_id: &str,
    ) -> Result<SubjectKey, AmError> {
        if let Some(slot) = live_own_slot(own_row(tx, bank_id, subject_id)?)? {
            let dek_ref = self.kms().ensure_dek(&slot)?;
            return Ok(SubjectKey { slot, dek_ref });
        }
        let shared_row = shared_row(tx, subject_id)?;
        let slot = first_slot(
            self.kms().as_ref(),
            self.denial.as_ref(),
            bank_id,
            subject_id,
            shared_row,
            || holds_shared_sqlite(tx, bank_id, subject_id),
        )?;
        // The key comes first, so a committed row always has one. A key that a
        // failed write left behind is found again by its name.
        let dek_ref = self.kms().ensure_dek(&slot)?;
        tx.execute(
            "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![bank_id, subject_id, slot, dek_ref, now_iso()],
        )
        .am("subject_bank_keys insert")?;
        Ok(SubjectKey { slot, dek_ref })
    }
}

/// The erased marker of the `subject_keys` row, when there is one.
pub(crate) fn shared_row(conn: &Connection, subject_id: &str) -> Result<Option<bool>, AmError> {
    conn.query_row(
        "SELECT shredded_at IS NOT NULL FROM subject_keys WHERE subject_id = ?1",
        params![subject_id],
        |r| r.get(0),
    )
    .optional()
    .am("shared key row lookup")
}

/// Whether `bank_id`, which has no key row for `subject_id`, holds content of it
/// under the shared slot. A triple, a task and a failure each belong to an item
/// that names the subject.
pub(crate) fn holds_shared_sqlite(
    conn: &Connection,
    bank_id: &str,
    subject_id: &str,
) -> Result<bool, AmError> {
    let holds_rows = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM items WHERE bank_id = ?1 AND subject_id = ?2)
                 OR EXISTS (SELECT 1 FROM beliefs WHERE bank_id = ?1 AND subject_id = ?2)",
            params![bank_id, subject_id],
            |r| r.get(0),
        )
        .am("shared slot holdings")?;
    Ok(holds_rows || holds_sealed_copy_sqlite(conn, bank_id, subject_id)?)
}

/// Record `dek_ref` in the key row `bank_id` uses for `subject_id`, and refuse
/// the write when that row is marked shredded.
///
/// # Errors
/// [`clio_types::ErrorCode::ErasedSubject`] for an erased subject, or storage
/// failures.
pub(crate) fn record_subject_key_sqlite(
    tx: &Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
    dek_ref: &str,
    ts: &str,
) -> Result<(), AmError> {
    let has_own_row: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM subject_bank_keys
             WHERE bank_id = ?1 AND subject_id = ?2)",
            params![bank_id, subject_id],
            |r| r.get(0),
        )
        .am("subject_bank_keys lookup")?;
    let rows = if has_own_row {
        tx.execute(
            "UPDATE subject_bank_keys SET dek_ref = ?3, updated_at = ?4
             WHERE bank_id = ?1 AND subject_id = ?2 AND shredded_at IS NULL",
            params![bank_id, subject_id, dek_ref, ts],
        )
        .am("subject_bank_keys update")?
    } else {
        tx.execute(
            "INSERT INTO subject_keys (subject_id, dek_ref, status, created_at, updated_at)
             VALUES (?1, ?2, 'active', ?3, ?3)
             ON CONFLICT(subject_id) DO UPDATE SET
               dek_ref = excluded.dek_ref,
               status = 'active',
               shredded_at = NULL,
               updated_at = excluded.updated_at
               WHERE subject_keys.shredded_at IS NULL",
            params![subject_id, dek_ref, ts],
        )
        .am("subject_keys upsert")?
    };
    check_subject_reactivation(rows as u64)
}

/// Return whether `subject_id` has been crypto-shredded in `bank_id`.
///
/// The row of the pair decides; without one, the `subject_keys` row does. A
/// subject with neither row is not treated as erased, because erasure retains a
/// shredded row.
pub(crate) fn subject_is_shredded_sqlite(
    conn: &Connection,
    bank_id: &str,
    subject_id: &str,
) -> Result<bool, AmError> {
    Ok(shred_marker_sqlite(conn, bank_id, subject_id)?.unwrap_or(false))
}

/// The erased marker of the row that decides for the pair, or `None` when neither the
/// pair nor the subject has one.
pub(crate) fn shred_marker_sqlite(
    conn: &Connection,
    bank_id: &str,
    subject_id: &str,
) -> Result<Option<bool>, AmError> {
    conn.query_row(
        "SELECT COALESCE(
            (SELECT shredded_at IS NOT NULL FROM subject_bank_keys
             WHERE bank_id = ?1 AND subject_id = ?2),
            (SELECT shredded_at IS NOT NULL FROM subject_keys WHERE subject_id = ?2))",
        params![bank_id, subject_id],
        |row| row.get(0),
    )
    .am("check subject erasure")
}

#[cfg(test)]
#[path = "subject_slot_fixtures.rs"]
pub(crate) mod subject_slot_fixtures;

#[cfg(test)]
#[path = "subject_slot_tests.rs"]
pub(crate) mod subject_slot_tests;

#[cfg(test)]
#[path = "subject_slot_guard_tests.rs"]
pub(crate) mod subject_slot_guard_tests;
