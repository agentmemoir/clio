// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading the key slots and erased markers of a
//! group of banks and subjects at once, for an open-time pass on Postgres.
//!
//! ## Owns
//! - `LiveSlots`: the locks of a group, its key rows, and the slot of each pair
//!
//! ## Does not own
//! - The rule for one pair, and the subject locks (`postgres_subject_slot`)
//! - The passes and the size of a group (`journal_seal`, `belief_subject`)
//!
//! ## Boundary
//!
//! Changes to how a group is read should normally require changes here. A change
//! to which row decides for a pair goes here and in `postgres_subject_slot`.
//!
//! Keep this module focused on the slots of a group.

use crate::item_persist::shredded_subject_err;
use crate::migrate::IntoAmError;
use crate::postgres_subject_slot::lock_subject_writes_tx;
use clio_types::{AmError, ErrorCode};
use postgres::Transaction;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What `live_subject_slot_postgres` answers for each bank and subject of a
/// group, read with one query for each key table. `None` is an erased subject.
pub(crate) struct LiveSlots<'a>(BTreeMap<(&'a str, &'a str), Option<String>>);

impl<'a> LiveSlots<'a> {
    /// Take the write lock of every subject in `pairs`, each a bank and a
    /// subject, then read and lock their key rows. The read is a statement of its
    /// own, so it sees what a writer committed while the locks were awaited.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn lock(
        tx: &mut Transaction<'_>,
        pairs: &BTreeSet<(&'a str, &'a str)>,
    ) -> Result<Self, AmError> {
        let (banks, subjects): (Vec<&str>, Vec<&str>) = pairs.iter().copied().unzip();
        lock_subject_writes_tx(tx, subjects.clone())?;
        let own: HashMap<(String, String), (String, bool)> = tx
            .query(
                "SELECT k.bank_id, k.subject_id, k.slot, k.shredded_at IS NOT NULL
                 FROM subject_bank_keys k
                 JOIN unnest($1::text[], $2::text[]) AS p (bank_id, subject_id)
                   ON k.bank_id = p.bank_id AND k.subject_id = p.subject_id
                 ORDER BY k.subject_id COLLATE \"C\", k.bank_id COLLATE \"C\"
                 FOR UPDATE OF k",
                &[&banks, &subjects],
            )
            .am("subject slots lookup")?
            .iter()
            .map(|row| ((row.get(0), row.get(1)), (row.get(2), row.get(3))))
            .collect();
        let own_of =
            |(bank, subject): (&str, &str)| own.get(&(bank.to_owned(), subject.to_owned()));
        let without_own: Vec<&str> = pairs
            .iter()
            .filter(|pair| own_of(**pair).is_none())
            .map(|(_, subject)| *subject)
            .collect();
        let shared: HashMap<String, bool> = tx
            .query(
                "SELECT subject_id, shredded_at IS NOT NULL FROM subject_keys
                 WHERE subject_id = ANY($1)
                 ORDER BY subject_id COLLATE \"C\" FOR UPDATE",
                &[&without_own],
            )
            .am("check subject erasures")?
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect();
        let slot_of = |pair: (&str, &str)| match own_of(pair) {
            Some((slot, shredded)) => (!shredded).then(|| slot.clone()),
            None => (!shared.get(pair.1).copied().unwrap_or(false)).then(|| pair.1.to_owned()),
        };
        Ok(Self(pairs.iter().map(|p| (*p, slot_of(*p))).collect()))
    }

    /// The key slot `bank_id` uses for `subject_id`.
    ///
    /// # Errors
    /// [`ErrorCode::ErasedSubject`] for an erased subject, or
    /// [`ErrorCode::Internal`] for a pair the group was not read for.
    pub(crate) fn of(&self, bank_id: &str, subject_id: &str) -> Result<String, AmError> {
        match self.0.get(&(bank_id, subject_id)) {
            Some(slot) => slot.clone().ok_or_else(shredded_subject_err),
            None => Err(AmError::new(
                ErrorCode::Internal,
                "the key slot of this subject was not read",
            )),
        }
    }
}

#[cfg(test)]
#[path = "postgres_live_slots_tests.rs"]
mod postgres_live_slots_tests;
