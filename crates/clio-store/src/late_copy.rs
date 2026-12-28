// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for whether a sync copy keeps its content: the
//! transaction that stores the copy, or records its owner, decides it against the
//! erasures the store records at that moment. An earlier look of the caller decides
//! nothing.
//!
//! ## Owns
//! - `LateCopy`: a journal row or a dead letter, with what its writer read out of it
//! - `recheck_sqlite` / `recheck_postgres`: blank the stored copy, or seal it again
//! - `erased_sqlite` / `erased_postgres`: the decision alone
//! - The Postgres locks that order the write of a copy with an erasure
//!
//! ## Does not own
//! - The slot a payload is sealed under (`journal_seal`)
//! - Moving the stored values of a bank (`slot_move`)
//! - The record id a sync conflict holds (`late_conflict`)
//! - Reading and locking the items a copy names (`late_copy_items`)
//! - Rows sealed under their own subject, whose write asks for the key of that subject
//!   (`subject_slot`, `postgres_subject_slot`)
//!
//! ## Boundary
//!
//! Changes to when a sync copy keeps no content should normally require changes here.
//! Changes to the sealed columns should not.
//!
//! Keep this module focused on sync copies and the erasures that take them.

use crate::bank_slot::subject_key_destroyed;
use crate::copy_owner::{CopyOwner, CopyTable, OwnedCopy, RECORDS_ERASURE};
use crate::dek::{CiphertextEnvelope, DekProvider};
use crate::erase_sync_copies::{KIND_ITEM, KIND_TRIPLE, dead_letter_subjects, unattributable};
use crate::migrate::IntoAmError;
use crate::pg_advisory_keys::UNNAMED_COPY;
use crate::postgres_subject_slot::{shred_marker_postgres, slot_in_use_postgres};
use crate::refused_push::REFUSED_SYNC_PAYLOAD;
use crate::subject_slot::{shred_marker_sqlite, slot_in_use_sqlite};
use crate::sync_store::{SyncDeadLetterRow, SyncJournalRow};
use clio_types::{AmError, subject_bank_key_slot};
use serde_json::Value;
use std::collections::BTreeSet;

#[path = "late_copy_items.rs"]
mod late_copy_items;

const KIND_PERSONA: &str = "persona";

/// Whether the persona context of bank `$1` is erased.
pub(crate) const PERSONA_ERASED: &str =
    "SELECT EXISTS (SELECT 1 FROM persona_erase_tombstones WHERE bank_id = $1)";

/// Whether the journal row of the change `$2` in bank `$1` is blanked.
const JOURNAL_ERASED: &str = r#"SELECT EXISTS (SELECT 1 FROM sync_mutations
    WHERE bank_id = $1 AND sync_mutation_id = $2 AND content_sealed = '{"erased":true}')"#;

/// The subjects that decide over a copy, each with a bank it can be erased in, in one
/// lock order.
type Names = BTreeSet<(String, String)>;

/// A sync copy and what its writer read out of the change it holds.
pub(crate) struct LateCopy<'a> {
    table: CopyTable,
    bank_id: &'a str,
    mutation_id: &'a str,
    /// The banks whose erasures count: the one that keeps the copy, and the one its
    /// change was written for.
    banks: BTreeSet<String>,
    names: Names,
    /// The items the change names. An erasure can purge one of a subject that stays.
    items: BTreeSet<String>,
    /// The subject whose key in the bank seals the copy, and whether that key is the
    /// shared one. `None` for a copy this server did not seal.
    sealed: Option<(String, bool)>,
    /// Whether the change holds content of a subject no one can name. It keeps none in
    /// a store that records any erasure.
    unnamed: bool,
    /// Whether the copy holds persona content, which belongs to its bank.
    persona: bool,
    /// Whether the copy records an owner.
    owned: bool,
}

impl<'a> LateCopy<'a> {
    /// A journal row. `unnamed` is what the writer found in the change it opened. A
    /// row this server sealed was opened here, so the row tells it as well.
    ///
    /// # Errors
    /// A key store that cannot be read.
    pub(crate) fn journal(
        row: &'a SyncJournalRow,
        unnamed: bool,
        kms: &dyn DekProvider,
    ) -> Result<Self, AmError> {
        let content = row.content_sealed.as_deref();
        let opened = content.is_some() && !row.client_encrypted;
        let mut copy = Self::new(
            CopyTable::Journal,
            &row.bank_id,
            &row.sync_mutation_id,
            row.copy_owner.as_ref(),
        );
        copy.unnamed =
            unnamed || (opened && row.entity_kind == KIND_TRIPLE && row.copy_owner.is_none());
        copy.persona = row.entity_kind == KIND_PERSONA;
        if row.entity_kind == KIND_ITEM {
            copy.items.insert(row.entity_id.clone());
        }
        copy.seal(content.filter(|_| opened), kms)
    }

    /// A dead letter. It can hold the sealed content of a journal row. Any other
    /// envelope is no sealed value.
    ///
    /// # Errors
    /// As [`Self::journal`].
    pub(crate) fn letter(
        row: &'a SyncDeadLetterRow,
        unnamed: bool,
        kms: &dyn DekProvider,
    ) -> Result<Self, AmError> {
        let mut copy = Self::new(
            CopyTable::DeadLetter,
            &row.bank_id,
            &row.sync_mutation_id,
            row.copy_owner.as_ref(),
        )
        .read(row.copy_owner.as_ref(), &row.envelope_json);
        copy.unnamed |= unnamed;
        copy.seal(Some(&row.envelope_json), kms)
    }

    /// The stored copy of `table` that gets the owner of `found`. `envelope` is what a
    /// dead letter holds.
    pub(crate) fn stored(table: CopyTable, found: &'a OwnedCopy, envelope: Option<&str>) -> Self {
        let owner = Some(&found.owner);
        let mut copy = Self::new(table, &found.bank_id, &found.sync_mutation_id, owner);
        if let Some(envelope) = envelope {
            copy = copy.read(owner, envelope);
        }
        copy.unnamed |= found.unnamed;
        copy
    }

    fn new(
        table: CopyTable,
        bank_id: &'a str,
        mutation_id: &'a str,
        owner: Option<&CopyOwner>,
    ) -> Self {
        let mut copy = Self {
            table,
            bank_id,
            mutation_id,
            banks: BTreeSet::from([bank_id.to_owned()]),
            names: Names::new(),
            items: owner.map_or_else(BTreeSet::new, |owner| owner.items.iter().cloned().collect()),
            sealed: None,
            unnamed: false,
            persona: false,
            owned: owner.is_some(),
        };
        copy.name(owner.into_iter().flat_map(CopyOwner::names));
        copy
    }

    /// Take what the envelope of a dead letter tells: the bank its change was written
    /// for, its kind, the item it changes, and the subjects its readable content names.
    fn read(mut self, owner: Option<&CopyOwner>, envelope: &str) -> Self {
        self.unnamed = unattributable(owner, envelope);
        if let Ok(change) = serde_json::from_str::<Value>(envelope) {
            self.persona = change["entity_kind"] == KIND_PERSONA;
            self.banks
                .extend(change["bank"].as_str().map(str::to_owned));
            if change["entity_kind"] == KIND_ITEM {
                self.items
                    .extend(change["entity_id"].as_str().map(str::to_owned));
            }
        }
        let named = dead_letter_subjects(envelope);
        self.name(
            named
                .iter()
                .map(String::as_str)
                .chain(owner.into_iter().flat_map(CopyOwner::names)),
        );
        self
    }

    fn name<'n>(&mut self, subjects: impl Iterator<Item = &'n str>) {
        for subject in subjects {
            let in_bank = |bank: &String| (subject.to_owned(), bank.clone());
            self.names.extend(self.banks.iter().map(in_bank));
        }
    }

    /// Add the subject whose key seals `content`. The slot of a pair names its subject
    /// last; any other slot is named by the subject.
    fn seal(mut self, content: Option<&str>, kms: &dyn DekProvider) -> Result<Self, AmError> {
        let Some(envelope) =
            content.and_then(|raw| CiphertextEnvelope::from_storage_string(raw).ok())
        else {
            return Ok(self);
        };
        let slot = envelope.subject_id;
        let own = kms.bank_slot_tag()?.and_then(|tag| {
            let head = subject_bank_key_slot(&tag, self.bank_id, "");
            slot.strip_prefix(&head).map(str::to_owned)
        });
        let sealed = own.map_or((slot, true), |subject| (subject, false));
        self.names
            .insert((sealed.0.clone(), self.bank_id.to_owned()));
        self.sealed = Some(sealed);
        Ok(self)
    }

    /// Whether no subject lock orders the write of the copy with every erasure that
    /// takes it. A dead letter without an owner can hold a journal row of any kind.
    fn needs_unnamed_lock(&self) -> bool {
        self.unnamed || self.persona || (self.table == CopyTable::DeadLetter && !self.owned)
    }

    /// The statement that blanks the copy. A change that names no subject leaves the
    /// content of a row that records an owner already. A refused push has no content,
    /// so its row keeps the refusal.
    fn blank(&self, named_erased: bool) -> String {
        let keep_owned = if named_erased || self.owned {
            ""
        } else {
            " AND copy_owner IS NULL"
        };
        let keep_refused = match self.table {
            CopyTable::Journal => String::new(),
            CopyTable::DeadLetter => format!(" AND envelope_json <> '{REFUSED_SYNC_PAYLOAD}'"),
        };
        format!(
            "{} WHERE bank_id = $1 AND sync_mutation_id = $2{keep_owned}{keep_refused}",
            self.table.blank()
        )
    }
}

/// What an erasure recorded in the store takes from a copy.
#[derive(PartialEq, Eq)]
pub(crate) enum Erased {
    /// Nothing.
    No,
    /// The subject, bank, or journal row of the copy is erased, or an item of it purged.
    Named,
    /// The copy can belong to a subject that is erased.
    Unnamed,
}

/// Decide over `copy`, which the transaction `tx` just stored, and blank it when an
/// erasure takes it. A bank that moved off the shared
/// slot gets the copy under the slot it has now.
///
/// # Errors
/// Storage failures, or a key store that cannot be read.
pub(crate) fn recheck_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
    copy: &LateCopy<'_>,
) -> Result<(), AmError> {
    let erased = erased_sqlite(tx, kms, copy)?;
    if erased != Erased::No {
        tx.execute(
            &copy.blank(erased == Erased::Named),
            [copy.bank_id, copy.mutation_id],
        )
        .am("late sync copy blank")?;
    } else if let Some((subject, true)) = &copy.sealed {
        let (slot, _) = slot_in_use_sqlite(tx, copy.bank_id, subject)?;
        if slot != *subject {
            crate::slot_move::move_sqlite(tx, kms, copy.bank_id, subject, &slot)?;
        }
    }
    Ok(())
}

/// What the erasures the store records take from `copy`, for a caller whose
/// transaction holds the write lock.
///
/// # Errors
/// As [`recheck_sqlite`].
pub(crate) fn erased_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
    copy: &LateCopy<'_>,
) -> Result<Erased, AmError> {
    for (subject, bank) in &copy.names {
        let erased = match shred_marker_sqlite(tx, bank, subject)? {
            Some(marked) => marked,
            None => subject_key_destroyed(kms, bank, subject)?,
        };
        if erased {
            return Ok(Erased::Named);
        }
    }
    if late_copy_items::purged_sqlite(tx, copy)? {
        return Ok(Erased::Named);
    }
    let holds = |sql: &str, params: &[&str]| {
        tx.query_row(sql, rusqlite::params_from_iter(params), |row| row.get(0))
            .am("late copy erasure read")
    };
    if copy.persona {
        for bank in &copy.banks {
            if holds(PERSONA_ERASED, &[bank])? {
                return Ok(Erased::Named);
            }
        }
    }
    if copy.table == CopyTable::DeadLetter
        && holds(JOURNAL_ERASED, &[copy.bank_id, copy.mutation_id])?
    {
        return Ok(Erased::Named);
    }
    if copy.unnamed && holds(RECORDS_ERASURE, &[])? {
        return Ok(Erased::Unnamed);
    }
    Ok(Erased::No)
}

/// The Postgres twin of [`recheck_sqlite`], for a caller that called
/// [`lock_copies`] before it stored the copy.
///
/// # Errors
/// Storage failures, or a key store that cannot be read.
pub(crate) fn recheck_postgres(
    tx: &mut postgres::Transaction<'_>,
    kms: &dyn DekProvider,
    copy: &LateCopy<'_>,
) -> Result<(), AmError> {
    let erased = erased_postgres(tx, kms, copy)?;
    if erased != Erased::No {
        tx.execute(
            &copy.blank(erased == Erased::Named),
            &[&copy.bank_id, &copy.mutation_id],
        )
        .am("late sync copy blank")?;
    } else if let Some((subject, true)) = &copy.sealed {
        let slot = slot_in_use_postgres(tx, copy.bank_id, subject)?;
        if slot != *subject {
            crate::slot_move::move_postgres(tx, kms, copy.bank_id, subject, &slot)?;
        }
    }
    Ok(())
}

/// The Postgres twin of [`erased_sqlite`], for a caller that holds the locks of
/// [`lock_copies`].
///
/// # Errors
/// As [`recheck_postgres`].
pub(crate) fn erased_postgres(
    tx: &mut postgres::Transaction<'_>,
    kms: &dyn DekProvider,
    copy: &LateCopy<'_>,
) -> Result<Erased, AmError> {
    for (subject, bank) in &copy.names {
        let erased = match shred_marker_postgres(tx, bank, subject)? {
            Some(marked) => marked,
            None => subject_key_destroyed(kms, bank, subject)?,
        };
        if erased {
            return Ok(Erased::Named);
        }
    }
    if late_copy_items::purged_postgres(tx, copy)? {
        return Ok(Erased::Named);
    }
    let mut holds = |sql: &str, params: &[&(dyn postgres::types::ToSql + Sync)]| {
        tx.query_one(sql, params)
            .map(|row| row.get::<_, bool>(0))
            .am("late copy erasure read")
    };
    if copy.persona {
        for bank in &copy.banks {
            if holds(PERSONA_ERASED, &[bank])? {
                return Ok(Erased::Named);
            }
        }
    }
    if copy.table == CopyTable::DeadLetter
        && holds(JOURNAL_ERASED, &[&copy.bank_id, &copy.mutation_id])?
    {
        return Ok(Erased::Named);
    }
    if copy.unnamed && holds(RECORDS_ERASURE, &[])? {
        return Ok(Erased::Unnamed);
    }
    Ok(Erased::No)
}

/// Take the locks that order the write of `copies` with an erasure, before the
/// transaction writes a row: the subjects they name first, then
/// [`lock_unnamed_copies`] when a subject lock does not order one of them, then the
/// items they name, as an erasure takes them.
///
/// # Errors
/// Storage failures.
pub(crate) fn lock_copies(
    tx: &mut postgres::Transaction<'_>,
    copies: &[LateCopy<'_>],
) -> Result<(), AmError> {
    let names: BTreeSet<_> = copies.iter().flat_map(|copy| &copy.names).collect();
    for (subject, bank) in names {
        shred_marker_postgres(tx, bank, subject)?;
    }
    if copies.iter().any(LateCopy::needs_unnamed_lock) {
        lock_unnamed_copies(tx)?;
    }
    late_copy_items::lock_items(tx, copies)
}

/// Keep erasures out until `tx` commits a copy that names no subject. No subject lock
/// orders the two, because there is no subject to lock: an erasure waits for the write
/// and finds the row, or the write waits for the erasure and finds its mark. Taken after
/// the subject locks and before any row, as an erasure takes it.
///
/// # Errors
/// Storage failures.
pub(crate) fn lock_unnamed_copies(tx: &mut postgres::Transaction<'_>) -> Result<(), AmError> {
    tx.execute("SELECT pg_advisory_xact_lock($1)", &[&UNNAMED_COPY])
        .am("unnamed sync copy lock")?;
    Ok(())
}

/// The side of an erasure in [`lock_unnamed_copies`]. Erasures share the lock, so they
/// do not wait for each other here.
///
/// # Errors
/// Storage failures.
pub(crate) fn await_unnamed_copies(tx: &mut postgres::Transaction<'_>) -> Result<(), AmError> {
    tx.execute("SELECT pg_advisory_xact_lock_shared($1)", &[&UNNAMED_COPY])
        .am("erase unnamed sync copy lock")?;
    Ok(())
}

#[cfg(test)]
#[path = "late_copy_tests.rs"]
mod late_copy_tests;

#[cfg(test)]
#[path = "late_copy_writers_tests.rs"]
mod late_copy_writers_tests;
