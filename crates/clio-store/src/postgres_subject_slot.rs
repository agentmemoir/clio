// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres form of the rule in
//! `subject_slot`: which key slot and key row a bank uses for a subject.
//!
//! ## Owns
//! - `subject_slot_postgres`, the resolver, and `PostgresStore::subject_key`,
//!   the resolved slot with its live key
//! - The key row a pair gets at its first write
//! - `live_subject_slot_postgres`, the slot of a subject no erasure reached
//! - `lock_subject_writes_tx`, the locks of a write that reaches several subjects
//! - `record_subject_key_postgres`, the key-row write with its erased guard
//! - `subject_is_shredded_postgres_tx`, the erased marker of a bank and subject
//! - `slot_in_use_postgres`, the slot of a bank and subject, erased or not
//! - The body of `PostgresStore::upsert_subject_key_ref`
//!
//! ## Does not own
//! - The choice of the slot a new pair starts with (`first_write`)
//! - The slot names (`bank_slot`) and the keys behind them (the key store)
//! - Sealing content (callers seal under the slot they get here)
//! - Erasure, sync, and the slot of a bank itself
//!
//! ## Boundary
//!
//! Changes to which slot or key row a bank and subject use should normally
//! require changes here and in `subject_slot`.
//!
//! Every read but `slot_in_use_postgres` takes the subject write lock first and
//! locks the row it reads, so an erasure or another writer cannot change it
//! before the commit. A write that locks other rows takes the subject lock
//! before them.

use crate::first_write::first_slot;
use crate::item_persist::{check_subject_reactivation, shredded_subject_err};
use crate::migrate::{IntoAmError, now_iso};
use crate::postgres::PostgresStore;
use crate::postgres_memory::lock_subject_write_tx;
use crate::sealed_copies::holds_sealed_copy_postgres;
use crate::subject_slot::SubjectKey;
use clio_types::AmError;
use postgres::{GenericClient, Transaction};

/// The locked row of the pair, when it has one: its slot and erased marker.
pub(crate) fn own_row(
    tx: &mut Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<Option<(String, bool)>, AmError> {
    lock_subject_write_tx(tx, subject_id)?;
    let row = tx
        .query_opt(
            "SELECT slot, shredded_at IS NOT NULL FROM subject_bank_keys
             WHERE bank_id = $1 AND subject_id = $2 FOR UPDATE",
            &[&bank_id, &subject_id],
        )
        .am("subject slot lookup")?;
    Ok(row.map(|row| (row.get(0), row.get(1))))
}

/// The slot `bank_id` uses for `subject_id`, also when it is erased. Takes no
/// lock: an erasure holds the subject write lock around it, and a probe reads
/// the committed row.
///
/// # Errors
/// Storage failures.
pub(crate) fn slot_in_use_postgres(
    client: &mut impl GenericClient,
    bank_id: &str,
    subject_id: &str,
) -> Result<String, AmError> {
    let row = client
        .query_opt(
            "SELECT slot FROM subject_bank_keys WHERE bank_id = $1 AND subject_id = $2",
            &[&bank_id, &subject_id],
        )
        .am("subject slot in use")?;
    Ok(row.map_or_else(|| subject_id.to_owned(), |row| row.get(0)))
}

/// The key slot `bank_id` uses for `subject_id`, read inside the write
/// transaction that stores the sealed value.
///
/// # Errors
/// [`clio_types::ErrorCode::ErasedSubject`] when the row of the pair is marked
/// shredded, or storage failures.
pub(crate) fn subject_slot_postgres(
    tx: &mut Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<String, AmError> {
    match own_row(tx, bank_id, subject_id)? {
        Some((_, true)) => Err(shredded_subject_err(subject_id)),
        Some((slot, false)) => Ok(slot),
        None => Ok(subject_id.to_owned()),
    }
}

/// The key slot `bank_id` uses for `subject_id`, after the marker that decides
/// for the pair, so an erased subject never gets a key.
///
/// # Errors
/// [`clio_types::ErrorCode::ErasedSubject`] for an erased subject, or storage
/// failures.
pub(crate) fn live_subject_slot_postgres(
    tx: &mut Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<String, AmError> {
    if subject_is_shredded_postgres_tx(tx, bank_id, subject_id)? {
        return Err(shredded_subject_err(subject_id));
    }
    subject_slot_postgres(tx, bank_id, subject_id)
}

/// Take the write lock of each subject once, in byte order, so two writes that
/// reach the same subjects never wait for each other in a circle.
///
/// # Errors
/// Storage failures.
pub(crate) fn lock_subject_writes_tx(
    tx: &mut Transaction<'_>,
    mut subjects: Vec<&str>,
) -> Result<(), AmError> {
    subjects.sort_unstable();
    subjects.dedup();
    for subject in subjects {
        lock_subject_write_tx(tx, subject)?;
    }
    Ok(())
}

/// Record `dek_ref` in the key row `bank_id` uses for `subject_id`, and refuse
/// the write when that row is marked shredded.
///
/// # Errors
/// [`clio_types::ErrorCode::ErasedSubject`] for an erased subject, or storage
/// failures.
pub(crate) fn record_subject_key_postgres(
    tx: &mut Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
    dek_ref: &str,
    ts: &str,
) -> Result<(), AmError> {
    let rows = if own_row(tx, bank_id, subject_id)?.is_some() {
        tx.execute(
            "UPDATE subject_bank_keys SET dek_ref = $3, updated_at = $4
             WHERE bank_id = $1 AND subject_id = $2 AND shredded_at IS NULL",
            &[&bank_id, &subject_id, &dek_ref, &ts],
        )
        .am("subject_bank_keys update")?
    } else {
        tx.execute(
            "INSERT INTO subject_keys (subject_id, dek_ref, status, created_at, updated_at, store_format)
             VALUES ($1, $2, 'active', $3, $3, 2)
             ON CONFLICT (subject_id) DO UPDATE SET
               dek_ref = EXCLUDED.dek_ref,
               status = 'active',
               shredded_at = NULL,
               updated_at = EXCLUDED.updated_at
               WHERE subject_keys.shredded_at IS NULL",
            &[&subject_id, &dek_ref, &ts],
        )
        .am("subject_keys upsert")?
    };
    check_subject_reactivation(rows, subject_id)
}

/// Return whether `subject_id` has been crypto-shredded in `bank_id`.
///
/// The row of the pair decides; without one, the `subject_keys` row does. A
/// subject with neither row is not treated as erased, because erasure retains a
/// shredded row.
pub(crate) fn subject_is_shredded_postgres_tx(
    tx: &mut Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<bool, AmError> {
    if let Some((_, shredded)) = own_row(tx, bank_id, subject_id)? {
        return Ok(shredded);
    }
    Ok(shared_row(tx, subject_id)?.unwrap_or(false))
}

/// The erased marker of the locked `subject_keys` row, when there is one.
pub(crate) fn shared_row(
    tx: &mut Transaction<'_>,
    subject_id: &str,
) -> Result<Option<bool>, AmError> {
    let row = tx
        .query_opt(
            "SELECT shredded_at IS NOT NULL FROM subject_keys
             WHERE subject_id = $1 FOR UPDATE",
            &[&subject_id],
        )
        .am("check subject erasure")?;
    Ok(row.map(|row| row.get(0)))
}

/// The Postgres form of the holdings probe in `subject_slot`.
pub(crate) fn holds_shared_postgres(
    tx: &mut Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<bool, AmError> {
    let holds_rows: bool = tx
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM items WHERE bank_id = $1 AND subject_id = $2)
                 OR EXISTS (SELECT 1 FROM beliefs WHERE bank_id = $1 AND subject_id = $2)",
            &[&bank_id, &subject_id],
        )
        .am("shared slot holdings")?
        .get(0);
    Ok(holds_rows || holds_sealed_copy_postgres(tx, bank_id, subject_id)?)
}

impl PostgresStore {
    /// The slot `bank_id` uses for `subject_id`, with a live key in it. The first
    /// write of a pair chooses its slot and records its key row. The subject write
    /// lock makes two first writes of one pair run one after the other.
    ///
    /// # Errors
    /// An erased or denied subject, or storage and key-store failures.
    pub(crate) fn subject_key(
        &self,
        tx: &mut Transaction<'_>,
        bank_id: &str,
        subject_id: &str,
    ) -> Result<SubjectKey, AmError> {
        match own_row(tx, bank_id, subject_id)? {
            Some((_, true)) => return Err(shredded_subject_err(subject_id)),
            Some((slot, false)) => {
                let dek_ref = self.kms().ensure_dek(&slot)?;
                return Ok(SubjectKey { slot, dek_ref });
            }
            None => {}
        }
        let shared_row = shared_row(tx, subject_id)?;
        let slot = first_slot(
            self.kms().as_ref(),
            self.denial.as_ref(),
            bank_id,
            subject_id,
            shared_row,
            || holds_shared_postgres(tx, bank_id, subject_id),
        )?;
        // The key comes first, so a committed row always has one. A key that a
        // failed write left behind is found again by its name.
        let dek_ref = self.kms().ensure_dek(&slot)?;
        tx.execute(
            "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
             VALUES ($1, $2, $3, $4, $5)",
            &[&bank_id, &subject_id, &slot, &dek_ref, &now_iso()],
        )
        .am("subject_bank_keys insert")?;
        Ok(SubjectKey { slot, dek_ref })
    }

    /// The key ref and status go to the row the bank uses for the subject.
    pub(crate) fn upsert_subject_key_ref_impl(
        &self,
        bank_id: &str,
        subject_id: &str,
        dek_ref: &str,
        status: &str,
    ) -> Result<(), AmError> {
        let ts = now_iso();
        let shredded: Option<String> = (status == "shredded").then(|| ts.clone());
        self.with_client(|client| {
            let mut tx = client.transaction().am("subject_keys begin")?;
            lock_subject_write_tx(&mut tx, subject_id)?;
            let own_rows = tx
                .execute(
                    "UPDATE subject_bank_keys
                     SET dek_ref = $3, status = $4, shredded_at = $5, updated_at = $6
                     WHERE bank_id = $1 AND subject_id = $2",
                    &[&bank_id, &subject_id, &dek_ref, &status, &shredded, &ts],
                )
                .am("subject_bank_keys")?;
            if own_rows == 0 {
                tx.execute(
                    "INSERT INTO subject_keys
                       (subject_id, dek_ref, status, shredded_at, created_at, updated_at, store_format)
                     VALUES ($1, $2, $3, $4, $5, $5, 2)
                     ON CONFLICT (subject_id) DO UPDATE SET
                       dek_ref = EXCLUDED.dek_ref,
                       status = EXCLUDED.status,
                       shredded_at = EXCLUDED.shredded_at,
                       updated_at = EXCLUDED.updated_at",
                    &[&subject_id, &dek_ref, &status, &shredded, &ts],
                )
                .am("subject_keys")?;
            }
            tx.commit().am("subject_keys commit")
        })
    }
}

#[cfg(test)]
#[path = "postgres_subject_slot_tests.rs"]
pub(crate) mod postgres_subject_slot_tests;

#[cfg(test)]
#[path = "postgres_subject_slot_lock_tests.rs"]
pub(crate) mod postgres_subject_slot_lock_tests;
