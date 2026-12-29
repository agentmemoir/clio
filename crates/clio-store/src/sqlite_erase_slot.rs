// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the key slot one SQLite erasure destroys and
//! for the banks that slot covers.
//!
//! ## Owns
//! - `ErasureSlot`: the slot in use, the state of its key rows, and the shred
//!   marker written to them
//! - The banks an erasure purges, and the banks whose sync copies it reads
//! - `BankScopeStore` implementation for [`SqliteStore`]
//!
//! ## Does not own
//! - The rule that maps a bank and a subject to a slot (`subject_slot`)
//! - The erasure transactions and the key destruction (`sqlite_erase`)
//! - The purge SQL (`sqlite_erase_purge`, `sqlite_erase_triples`)
//!
//! ## Boundary
//!
//! Changes to which banks one erasure reaches, or to which key rows it marks,
//! should normally require changes here. Changes to what it purges in a bank
//! should not.
//!
//! Keep this module focused on the slot of one SQLite erasure.
//!
//! A bank with a slot of its own for the subject is erased alone. The shared
//! slot covers every bank that has no other slot for the subject.

use crate::compliance_store::{BankScopeStore, SubjectBankSlot, banks_under, with_request_bank};
use crate::dek::DekProvider;
use crate::erase_key::{destroy_slot, require_sealing_key_store};
use crate::erase_sync_copies::CopyBanks;
use crate::erasure_plan::{ErasurePlan, FoundContent, plan, require_covered, shared_in_use};
use crate::migrate::IntoAmError;
use crate::sealed_copies::{blank_sqlite, sealed_copy_banks_sqlite};
use crate::sqlite::SqliteStore;
use crate::sqlite_erase_purge::bank_has_unnamed_content;
use crate::sqlite_erase_triples::{owned_copy_banks, sync_erasure};
use crate::subject_slot::{begin_subject_write, slot_in_use_sqlite};
use clio_types::AmError;
use rusqlite::{Connection, Transaction, params};
use std::collections::BTreeSet;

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
    /// The slot `bank_id` uses for `subject_id`, erased or not.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn resolve(
        conn: &Connection,
        bank_id: &str,
        subject_id: &str,
    ) -> Result<Self, AmError> {
        let (slot, _) = slot_in_use_sqlite(conn, bank_id, subject_id)?;
        Self::named(conn, subject_id, slot)
    }

    /// The slot `slot` of `subject_id` with the state of its key rows.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn named(
        conn: &Connection,
        subject_id: &str,
        slot: String,
    ) -> Result<Self, AmError> {
        let (key_exists, already_shredded) = conn
            .query_row(
                "SELECT COUNT(*) > 0, COALESCE(MIN(shredded), 0) FROM (
                    SELECT shredded_at IS NOT NULL AS shredded FROM subject_keys
                    WHERE subject_id = ?1 AND ?1 = ?2
                    UNION ALL SELECT shredded_at IS NOT NULL FROM subject_bank_keys
                    WHERE subject_id = ?1 AND slot = ?2)",
                params![subject_id, slot],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .am("erase key check")?;
        Ok(Self {
            slot,
            key_exists,
            already_shredded,
        })
    }

    /// Refuse the erasure of this slot when a bank outside the confirmed `banks`
    /// holds the subject under it, or when `kms` never held the key a live row of
    /// the slot records.
    ///
    /// # Errors
    /// The refusal, or key-store or storage failures.
    pub(crate) fn require_erasable(
        &self,
        conn: &Connection,
        kms: &dyn DekProvider,
        subject_id: &str,
        banks: Option<&[String]>,
    ) -> Result<(), AmError> {
        if let Some(banks) = banks {
            let mut held = holders(conn, kms, subject_id)?;
            held.retain(|holder| holder.slot == self.slot);
            require_covered(banks, &held)?;
        }
        require_sealing_key_store(kms, &self.slot, self.key_exists && !self.already_shredded)
    }

    /// What an erasure as `bank_id` finds. See
    /// [`crate::ComplianceStore::check_found`].
    ///
    /// # Errors
    /// Key-store or storage failures.
    pub(crate) fn found(
        &self,
        tx: &Transaction<'_>,
        kms: &dyn DekProvider,
        [bank_id, subject_id, request_bank]: [&str; 3],
        allow_unknown: bool,
    ) -> Result<FoundContent, AmError> {
        let requested = bank_id == request_bank;
        let holder = |held: &SubjectBankSlot| held.bank_id == bank_id;
        let takes =
            requested && (allow_unknown || holders(tx, kms, subject_id)?.iter().any(holder));
        let mut value_banks = self.banks(tx, &["items"], subject_id)?;
        if takes {
            value_banks = with_request_bank(value_banks, bank_id);
        }
        Ok(FoundContent {
            nothing: !self.finds(tx, kms, bank_id, subject_id, takes)?,
            value_banks,
            values_kept: requested && !takes && bank_has_unnamed_content(tx, bank_id)?,
        })
    }

    /// Whether an erasure as `bank_id` finds content. `takes_values` tells whether
    /// it takes the persona rows and attribute values of the bank.
    ///
    /// They are bank-scoped and name no subject, so such rows alone are
    /// erasable content. So is a dead-letter envelope whose plaintext the subject
    /// owns: the purge blanks it and the shred marker refuses later writes. So are
    /// a key in the slot and a copy sealed under it, in any bank. Nothing else
    /// outside the bank decides: a subject that another bank holds under a slot of
    /// its own is answered like an unknown one.
    ///
    /// # Errors
    /// Key-store or storage failures.
    pub(crate) fn finds(
        &self,
        tx: &Transaction<'_>,
        kms: &dyn DekProvider,
        bank_id: &str,
        subject_id: &str,
        takes_values: bool,
    ) -> Result<bool, AmError> {
        let own_copies = CopyBanks::Only(bank_id.to_owned());
        let holders = self.banks(tx, &["items", "beliefs"], subject_id)?;
        Ok(self.key_exists
            || holders.iter().any(|bank| bank == bank_id)
            || (takes_values && bank_has_unnamed_content(tx, bank_id)?)
            || kms.dek_held(&self.slot)?
            || !owned_copy_banks(tx, kms, &own_copies, subject_id)?.is_empty()
            || !sealed_copy_banks_sqlite(tx, &self.slot)?.is_empty())
    }

    /// The banks that hold rows of the subject in one of `tables` and use this
    /// slot for it, sorted.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn banks(
        &self,
        conn: &Connection,
        tables: &[&str],
        subject_id: &str,
    ) -> Result<Vec<String>, AmError> {
        Ok(banks_under(
            bank_slots(conn, tables, subject_id)?,
            &self.slot,
        ))
    }

    /// The banks whose sync copies this erasure reads: the requesting bank for
    /// a slot of its own, else every bank without a live slot of its own.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn copy_banks(
        &self,
        conn: &Connection,
        bank_id: &str,
        subject_id: &str,
    ) -> Result<CopyBanks, AmError> {
        if self.slot != subject_id {
            return Ok(CopyBanks::Only(bank_id.to_owned()));
        }
        shared_copy_banks(conn, subject_id)
    }

    /// Mark every key row of the slot shredded. The shared slot gets its
    /// `subject_keys` row when it has none; that row does not change when the
    /// slot belongs to one bank.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn mark_shredded(
        &self,
        tx: &Transaction<'_>,
        subject_id: &str,
        deleted_at: &str,
    ) -> Result<(), AmError> {
        if self.slot == subject_id {
            tx.execute(
                "INSERT INTO subject_keys
                   (subject_id, dek_ref, status, shredded_at, created_at, updated_at)
                 VALUES (?1, 'shredded', 'shredded', ?2, ?2, ?2)
                 ON CONFLICT(subject_id) DO UPDATE SET
                   dek_ref = 'shredded', status = 'shredded',
                   shredded_at = excluded.shredded_at, updated_at = excluded.updated_at",
                params![subject_id, deleted_at],
            )
            .am("erase subject_keys")?;
        }
        tx.execute(
            "UPDATE subject_bank_keys SET dek_ref = 'shredded', status = 'shredded',
               shredded_at = ?2, updated_at = ?2
             WHERE slot = ?1",
            params![self.slot, deleted_at],
        )
        .am("erase subject_bank_keys")?;
        Ok(())
    }
}

/// The tables whose rows make a bank a holder of a subject. A key row stays
/// after an erasure, so a repeat finds the same banks.
const HOLDING_TABLES: [&str; 3] = ["items", "beliefs", "subject_bank_keys"];

/// The key rows of single banks alone.
const OWN_KEYS: [&str; 1] = ["subject_bank_keys"];

/// Every bank with rows of the subject in one of `tables`, sorted, with the
/// slot it uses.
fn bank_slots(
    conn: &Connection,
    tables: &[&str],
    subject_id: &str,
) -> Result<Vec<SubjectBankSlot>, AmError> {
    let holders: Vec<String> = tables
        .iter()
        .map(|table| format!("SELECT bank_id FROM {table} WHERE subject_id = ?1"))
        .collect();
    let sql = format!(
        "SELECT DISTINCT h.bank_id, COALESCE(k.slot, ?1) FROM ({}) h
         LEFT JOIN subject_bank_keys k ON k.bank_id = h.bank_id AND k.subject_id = ?1
         ORDER BY h.bank_id",
        holders.join(" UNION ")
    );
    let mut stmt = conn.prepare(&sql).am("erase bank set prepare")?;
    stmt.query_map(params![subject_id], |r| {
        Ok(SubjectBankSlot {
            bank_id: r.get(0)?,
            slot: r.get(1)?,
        })
    })
    .am("erase bank set query")?
    .collect::<Result<_, _>>()
    .am("erase bank set rows")
}

/// The banks whose sync copies an erasure of the shared slot reads: every bank
/// without a live slot of its own.
fn shared_copy_banks(conn: &Connection, subject_id: &str) -> Result<CopyBanks, AmError> {
    let own = conn
        .prepare(
            "SELECT bank_id FROM subject_bank_keys
             WHERE subject_id = ?1 AND slot <> ?1 AND shredded_at IS NULL",
        )
        .am("erase own slots prepare")?
        .query_map(params![subject_id], |r| r.get(0))
        .am("erase own slots query")?
        .collect::<Result<_, _>>()
        .am("erase own slots rows")?;
    Ok(CopyBanks::Except(own))
}

/// Every bank that holds the subject, with the slot it holds it under. A bank
/// with a slot of its own is listed under the shared slot too while an erasure
/// of that slot blanks one of its sync copies.
fn holders(
    conn: &Connection,
    kms: &dyn DekProvider,
    subject_id: &str,
) -> Result<Vec<SubjectBankSlot>, AmError> {
    let mut held: BTreeSet<_> = bank_slots(conn, &HOLDING_TABLES, subject_id)?
        .into_iter()
        .collect();
    let owned = owned_copy_banks(conn, kms, &shared_copy_banks(conn, subject_id)?, subject_id)?;
    held.extend(
        sealed_copy_banks_sqlite(conn, subject_id)?
            .into_iter()
            .chain(owned)
            .map(|bank_id| SubjectBankSlot {
                bank_id,
                slot: subject_id.to_owned(),
            }),
    );
    Ok(held.into_iter().collect())
}

/// The SQLite body of [`crate::ComplianceStore::close_shared_slot`].
///
/// # Errors
/// As the trait method.
pub(crate) fn close_shared(
    kms: &dyn DekProvider,
    conn: &mut Connection,
    subject_id: &str,
    banks: &[String],
    deleted_at: &str,
    key_destroyed: &mut bool,
) -> Result<(), AmError> {
    crate::bank_slot::refuse_bank_slot(kms, subject_id)?;
    let tx = begin_subject_write(conn, "erase close begin")?;
    require_covered(banks, &holders(&tx, kms, subject_id)?)?;
    let own = bank_slots(&tx, &OWN_KEYS, subject_id)?;
    let key = ErasureSlot::named(&tx, subject_id, subject_id.to_owned())?;
    require_sealing_key_store(kms, subject_id, key.key_exists && !key.already_shredded)?;
    blank_sqlite(&tx, subject_id)?;
    key.mark_shredded(&tx, subject_id, deleted_at)?;
    tx.commit().am("erase close commit")?;
    if shared_in_use(subject_id, banks, &own) {
        return Ok(());
    }
    destroy_slot(kms, subject_id, key.already_shredded, key_destroyed)
}

impl SqliteStore {
    /// The slots of one erasure. The shared slot counts as closed when it is
    /// marked shredded, no copy is sealed under it, and its key is destroyed or
    /// belongs to one of the slots still to erase.
    ///
    /// # Errors
    /// Storage or key-store failures.
    pub(crate) fn plan_erasure(
        &self,
        bank_id: &str,
        subject_id: &str,
        banks: &[String],
    ) -> Result<ErasurePlan, AmError> {
        self.with_conn(|conn| {
            let own = bank_slots(conn, &OWN_KEYS, subject_id)?;
            let mut plan = plan(
                bank_id,
                subject_id,
                banks,
                &holders(conn, self.kms.as_ref(), subject_id)?,
                &own,
            )?;
            plan.text_mark = sync_erasure(conn, self.kms.as_ref(), subject_id)?.text_mark;
            if plan.close_shared {
                let shared = ErasureSlot::named(conn, subject_id, subject_id.to_owned())?;
                plan.shared_destroyed = self.kms.dek_destroyed(subject_id)?;
                plan.close_shared = !shared.already_shredded
                    || !sealed_copy_banks_sqlite(conn, subject_id)?.is_empty()
                    || !(shared_in_use(subject_id, banks, &own) || plan.shared_destroyed);
            }
            Ok(plan)
        })
    }

    /// The banks one erasure from `bank_id` covers: that bank plus every bank
    /// that holds the subject under the same slot, sorted. The coordination seam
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

impl BankScopeStore for SqliteStore {
    fn erase_bank_set(&self, bank_id: &str, subject_id: &str) -> Result<Vec<String>, AmError> {
        SqliteStore::erase_bank_set(self, bank_id, subject_id)
    }

    fn subject_bank_set(&self, bank_id: &str, subject_id: &str) -> Result<Vec<String>, AmError> {
        self.with_conn(|conn| {
            let (slot, _) = slot_in_use_sqlite(conn, bank_id, subject_id)?;
            Ok(banks_under(
                holders(conn, self.kms.as_ref(), subject_id)?,
                &slot,
            ))
        })
    }

    fn subject_bank_slots(&self, subject_id: &str) -> Result<Vec<SubjectBankSlot>, AmError> {
        self.with_conn(|conn| holders(conn, self.kms.as_ref(), subject_id))
    }
}

#[cfg(test)]
#[path = "sqlite_erase_slot_fixtures.rs"]
pub(crate) mod sqlite_erase_slot_fixtures;

#[cfg(test)]
#[path = "sqlite_erase_slot_tests.rs"]
pub(crate) mod sqlite_erase_slot_tests;

#[cfg(test)]
#[path = "sqlite_erase_slot_copies_tests.rs"]
pub(crate) mod sqlite_erase_slot_copies_tests;
