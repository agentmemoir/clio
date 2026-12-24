// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the writes a sync peer makes to the key slot
//! of a bank and subject: the slot a copy is sealed under next, and the move of
//! a bank off the shared slot.
//!
//! ## Owns
//! - `PairSlotStore`, the contract of both writes, and its two backends
//!
//! ## Does not own
//! - The slot and row of a pair (`subject_slot`, `postgres_subject_slot`)
//! - Sealing the content of a pair again (`slot_move`)
//! - The sync journal, cursors and feeds (`sync_store`)
//!
//! ## Boundary
//!
//! Changes to when a sync peer writes the key row of a pair should normally
//! require changes here. Changes to which slot a first write takes should not.
//!
//! Keep this module focused on the key-slot writes of a sync peer.

use crate::bank_slot::{subject_bank_slot, subject_key_destroyed};
use crate::dek::DekProvider;
use crate::migrate::{IntoAmError, now_iso};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::subject_slot::begin_subject_write;
use clio_types::AmError;

/// The key-slot writes of a sync peer.
pub trait PairSlotStore {
    /// The key slot `bank_id` seals the next copy of `subject_id` under. A bank
    /// and subject with no key row get their slot, key and row here.
    ///
    /// # Errors
    /// [`clio_types::ErrorCode::ErasedSubject`] for an erased or denied subject,
    /// or storage and key-store failures.
    fn subject_seal_slot(&self, bank_id: &str, subject_id: &str) -> Result<String, AmError>;

    /// Move `bank_id` off the shared slot of `subject_id`: seal the content it
    /// holds under that slot again under a slot of its own. A denial of this bank
    /// alone comes next, and only a slot of its own can be erased alone.
    ///
    /// Nothing changes for a bank that has its own slot, that holds nothing of the
    /// subject, or whose key is destroyed.
    ///
    /// # Errors
    /// Storage failures, or a key store that cannot be read or written.
    fn move_off_shared_slot(&self, bank_id: &str, subject_id: &str) -> Result<(), AmError>;
}

/// The slot a bank moves to, or `None` when it stays. `row` is the slot and the
/// erased marker of the pair's key row, `shared_erased` the marker of the shared
/// one, and `holds_shared` tells whether a bank without a row holds content under
/// the shared slot.
fn new_slot(
    kms: &dyn DekProvider,
    [bank_id, subject_id]: [&str; 2],
    row: Option<(String, bool)>,
    shared_erased: bool,
    holds_shared: impl FnOnce() -> Result<bool, AmError>,
) -> Result<Option<String>, AmError> {
    let on_shared = match row {
        Some((slot, erased)) => slot == subject_id && !erased,
        None => holds_shared()?,
    };
    if !on_shared || shared_erased || subject_key_destroyed(kms, bank_id, subject_id)? {
        return Ok(None);
    }
    subject_bank_slot(kms, bank_id, subject_id).map(Some)
}

/// Record `$3` as the slot of the pair.
const MOVE_ROW: &str = "INSERT INTO subject_bank_keys
       (bank_id, subject_id, slot, dek_ref, created_at)
     VALUES ($1, $2, $3, $4, $5)
     ON CONFLICT (bank_id, subject_id) DO UPDATE SET
       slot = excluded.slot, dek_ref = excluded.dek_ref, updated_at = excluded.created_at";

impl PairSlotStore for SqliteStore {
    fn subject_seal_slot(&self, bank_id: &str, subject_id: &str) -> Result<String, AmError> {
        self.with_conn(|conn| {
            let tx = begin_subject_write(conn, "subject seal begin")?;
            let key = self.subject_key(&tx, bank_id, subject_id)?;
            tx.commit().am("subject seal commit")?;
            Ok(key.slot)
        })
    }

    fn move_off_shared_slot(&self, bank_id: &str, subject_id: &str) -> Result<(), AmError> {
        use crate::subject_slot::{holds_shared_sqlite, own_row, shared_row};
        let kms = self.kms().as_ref();
        // The old values stay openable under the shared key, so their bytes are
        // overwritten, as an erasure does it.
        self.with_secure_delete(|conn| {
            let tx = begin_subject_write(conn, "slot move begin")?;
            let slot = new_slot(
                kms,
                [bank_id, subject_id],
                own_row(&tx, bank_id, subject_id)?,
                shared_row(&tx, subject_id)?.unwrap_or(false),
                || holds_shared_sqlite(&tx, bank_id, subject_id),
            )?;
            let Some(slot) = slot else {
                return Ok(());
            };
            let dek_ref = kms.ensure_dek(&slot)?;
            crate::slot_move::move_sqlite(&tx, kms, bank_id, subject_id, &slot)?;
            tx.execute(MOVE_ROW, [bank_id, subject_id, &slot, &dek_ref, &now_iso()])
                .am("slot move row")?;
            tx.commit().am("slot move commit")
        })
    }
}

impl PairSlotStore for PostgresStore {
    fn subject_seal_slot(&self, bank_id: &str, subject_id: &str) -> Result<String, AmError> {
        self.with_client(|client| {
            let mut tx = client.transaction().am("subject seal begin")?;
            let key = self.subject_key(&mut tx, bank_id, subject_id)?;
            tx.commit().am("subject seal commit")?;
            Ok(key.slot)
        })
    }

    fn move_off_shared_slot(&self, bank_id: &str, subject_id: &str) -> Result<(), AmError> {
        use crate::postgres_subject_slot::{holds_shared_postgres, own_row, shared_row};
        let kms = self.kms().as_ref();
        self.with_client(|client| {
            let mut tx = client.transaction().am("slot move begin")?;
            let row = own_row(&mut tx, bank_id, subject_id)?;
            let shared_erased = shared_row(&mut tx, subject_id)?.unwrap_or(false);
            let slot = new_slot(kms, [bank_id, subject_id], row, shared_erased, || {
                holds_shared_postgres(&mut tx, bank_id, subject_id)
            })?;
            let Some(slot) = slot else {
                return Ok(());
            };
            let dek_ref = kms.ensure_dek(&slot)?;
            crate::slot_move::move_postgres(&mut tx, kms, bank_id, subject_id, &slot)?;
            tx.execute(
                MOVE_ROW,
                &[&bank_id, &subject_id, &slot, &dek_ref, &now_iso()],
            )
            .am("slot move row")?;
            tx.commit().am("slot move commit")
        })
    }
}

#[cfg(test)]
#[path = "pair_slot_store_tests.rs"]
mod pair_slot_store_tests;
