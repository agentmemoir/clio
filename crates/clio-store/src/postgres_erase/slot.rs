// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the key slot one Postgres erasure destroys
//! and for the banks that slot covers.
//!
//! ## Owns
//! - `ErasureSlot`: the slot in use, the state of its key rows, and the shred
//!   marker written to them
//! - The banks an erasure purges, and the banks whose sync copies it reads
//! - `BankScopeStore` implementation for [`PostgresStore`]
//!
//! ## Does not own
//! - The rule that maps a bank and a subject to a slot (`postgres_subject_slot`)
//! - The erasure transactions and the key destruction (`postgres_erase`)
//! - The purge SQL (`postgres_erase::derived_purge`, `postgres_erase::triple_purge`)
//! - SQLite parity (see `sqlite_erase_slot`)
//!
//! ## Boundary
//!
//! Changes to which banks one erasure reaches, or to which key rows it marks,
//! should normally require changes here. Changes to what it purges in a bank
//! should not.
//!
//! Keep this module focused on the slot of one Postgres erasure.
//!
//! A bank with a slot of its own for the subject is erased alone. The shared
//! slot covers every bank that has no other slot for the subject.

use crate::compliance_store::{BankScopeStore, SubjectBankSlot, with_request_bank};
use crate::erase_sync_copies::CopyBanks;
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::slot_in_use_postgres;
use clio_types::AmError;
use postgres::{GenericClient, Transaction};

/// The key slot one erasure destroys.
pub(crate) struct ErasureSlot {
    /// Key-store slot name.
    pub(crate) slot: String,
    /// Whether a key row records the slot.
    pub(crate) key_exists: bool,
    /// Whether every key row of the slot was marked shredded before this
    /// attempt.
    pub(crate) already_shredded: bool,
}

impl ErasureSlot {
    /// The slot `bank_id` uses for `subject_id`, erased or not. Takes the
    /// subject write lock first and then locks every key row of the slot, so no
    /// writer and no other erasure of the subject changes them before the commit.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn lock(
        tx: &mut Transaction<'_>,
        bank_id: &str,
        subject_id: &str,
    ) -> Result<Self, AmError> {
        lock_subject_write_tx(tx, subject_id)?;
        let slot = slot_in_use_postgres(tx, bank_id, subject_id)?;
        let mut rows = tx
            .query(
                "SELECT shredded_at IS NOT NULL FROM subject_bank_keys
                 WHERE subject_id = $1 AND slot = $2 ORDER BY bank_id FOR UPDATE",
                &[&subject_id, &slot],
            )
            .am("erase own key lock")?;
        if slot == subject_id {
            rows.extend(
                tx.query(
                    "SELECT shredded_at IS NOT NULL FROM subject_keys
                     WHERE subject_id = $1 FOR UPDATE",
                    &[&subject_id],
                )
                .am("erase key lock")?,
            );
        }
        let key_exists = !rows.is_empty();
        Ok(Self {
            slot,
            key_exists,
            already_shredded: key_exists && rows.iter().all(|row| row.get(0)),
        })
    }

    /// The banks whose sync copies this erasure reads: the requesting bank for
    /// a slot of its own, else every bank without a live slot of its own.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn copy_banks(
        &self,
        tx: &mut Transaction<'_>,
        bank_id: &str,
        subject_id: &str,
    ) -> Result<CopyBanks, AmError> {
        if self.slot != subject_id {
            return Ok(CopyBanks::Only(bank_id.to_owned()));
        }
        let own = tx
            .query(
                "SELECT bank_id FROM subject_bank_keys
                 WHERE subject_id = $1 AND slot <> $1 AND shredded_at IS NULL",
                &[&subject_id],
            )
            .am("erase own slots")?;
        Ok(CopyBanks::Except(
            own.iter().map(|row| row.get(0)).collect(),
        ))
    }

    /// Mark every key row of the slot shredded. The shared slot gets its
    /// `subject_keys` row when it has none; that row does not change when the
    /// slot belongs to one bank.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn mark_shredded(
        &self,
        tx: &mut Transaction<'_>,
        subject_id: &str,
        deleted_at: &str,
    ) -> Result<(), AmError> {
        if self.slot == subject_id {
            tx.execute(
                "INSERT INTO subject_keys
                   (subject_id, dek_ref, status, shredded_at, created_at, updated_at)
                 VALUES ($1, 'shredded', 'shredded', $2, $2, $2)
                 ON CONFLICT (subject_id) DO UPDATE SET
                   dek_ref = 'shredded', status = 'shredded',
                   shredded_at = EXCLUDED.shredded_at, updated_at = EXCLUDED.updated_at",
                &[&subject_id, &deleted_at],
            )
            .am("erase subject_keys")?;
        }
        tx.execute(
            "UPDATE subject_bank_keys SET dek_ref = 'shredded', status = 'shredded',
               shredded_at = $2, updated_at = $2
             WHERE slot = $1",
            &[&self.slot, &deleted_at],
        )
        .am("erase subject_bank_keys")?;
        Ok(())
    }
}

/// The tables whose rows make a bank a holder of a subject.
const HOLDING_TABLES: [&str; 2] = ["items", "beliefs"];

/// Every bank with rows of the subject in one of `tables`, sorted, with the
/// slot it uses.
fn bank_slots(
    client: &mut impl GenericClient,
    tables: &[&str],
    subject_id: &str,
) -> Result<Vec<SubjectBankSlot>, AmError> {
    let holders: Vec<String> = tables
        .iter()
        .map(|table| format!("SELECT bank_id FROM {table} WHERE subject_id = $1"))
        .collect();
    let sql = format!(
        "SELECT DISTINCT h.bank_id, COALESCE(k.slot, $1) FROM ({}) h
         LEFT JOIN subject_bank_keys k ON k.bank_id = h.bank_id AND k.subject_id = $1
         ORDER BY h.bank_id",
        holders.join(" UNION ")
    );
    let rows = client.query(&sql, &[&subject_id]).am("erase bank set")?;
    Ok(rows
        .iter()
        .map(|row| SubjectBankSlot {
            bank_id: row.get(0),
            slot: row.get(1),
        })
        .collect())
}

/// The banks that hold rows of the subject in one of `tables` and use `slot`
/// for it, sorted.
///
/// # Errors
/// Storage failures.
pub(crate) fn banks_on_slot(
    client: &mut impl GenericClient,
    slot: &str,
    tables: &[&str],
    subject_id: &str,
) -> Result<Vec<String>, AmError> {
    Ok(bank_slots(client, tables, subject_id)?
        .into_iter()
        .filter(|held| held.slot == slot)
        .map(|held| held.bank_id)
        .collect())
}

impl PostgresStore {
    /// The banks one erasure from `bank_id` covers: that bank plus every bank
    /// that holds the subject's items or beliefs under the same slot, sorted.
    /// The erasure transaction reads the same query, so the coordination seam
    /// takes its live set from here and never from a separately configured
    /// list.
    ///
    /// # Errors
    /// Storage failures.
    pub fn erase_bank_set(&self, bank_id: &str, subject_id: &str) -> Result<Vec<String>, AmError> {
        Ok(with_request_bank(
            BankScopeStore::subject_bank_set(self, bank_id, subject_id)?,
            bank_id,
        ))
    }
}

impl BankScopeStore for PostgresStore {
    fn erase_bank_set(&self, bank_id: &str, subject_id: &str) -> Result<Vec<String>, AmError> {
        PostgresStore::erase_bank_set(self, bank_id, subject_id)
    }

    fn subject_bank_set(&self, bank_id: &str, subject_id: &str) -> Result<Vec<String>, AmError> {
        self.with_client(|client| {
            let slot = slot_in_use_postgres(client, bank_id, subject_id)?;
            banks_on_slot(client, &slot, &HOLDING_TABLES, subject_id)
        })
    }

    fn subject_bank_slots(&self, subject_id: &str) -> Result<Vec<SubjectBankSlot>, AmError> {
        self.with_client(|client| bank_slots(client, &HOLDING_TABLES, subject_id))
    }
}

#[cfg(test)]
#[path = "slot_tests.rs"]
mod slot_tests;
