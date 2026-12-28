// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the check of a sync copy that was read or
//! sealed before its subject was erased or moved and stored after it, or that names
//! no subject in a store that records an erasure.
//!
//! ## Owns
//! - `LateCopy`: a journal row or a dead letter the caller just stored
//! - `recheck_sqlite` / `recheck_postgres`: blank it, or seal it again
//! - `unnamed_after_erasure_*`: the same check for an owner recorded later
//! - The Postgres lock that orders a dead letter without a subject with an erasure
//!
//! ## Does not own
//! - The slot a payload is sealed under (`journal_seal`)
//! - Moving the stored values of a bank (`slot_move`)
//!
//! ## Boundary
//!
//! Changes to what happens to a copy that misses an erasure or a move should
//! normally require changes here. Changes to the sealed columns should not.
//!
//! Keep this module focused on copies that arrive late.

use crate::copy_owner::{
    BLANK_DEAD_LETTER, BLANK_JOURNAL, CopyOwner, OwnedCopy, READ_ROW, RECORDS_ERASURE,
};
use crate::dek::{CiphertextEnvelope, DekProvider};
use crate::erase_sync_copies::unattributable;
use crate::migrate::IntoAmError;
use crate::pg_advisory_keys::UNNAMED_LETTER;
use crate::postgres_subject_slot::{slot_in_use_postgres, subject_is_shredded_postgres_tx};
use crate::subject_slot::{slot_in_use_sqlite, subject_is_shredded_sqlite};
use crate::sync_store::{SyncDeadLetterRow, SyncJournalRow};
use clio_types::{AmError, subject_bank_key_slot};
use rusqlite::OptionalExtension;
use std::collections::BTreeSet;

/// A sync copy the caller's transaction just stored.
pub(crate) struct LateCopy<'a> {
    bank_id: &'a str,
    mutation_id: &'a str,
    content: Option<&'a str>,
    /// Whether a client sealed `content`.
    client_sealed: bool,
    /// The data subjects the copy records as its owner, in one lock order.
    owners: BTreeSet<&'a str>,
    /// Whether the copy is a dead letter that belongs to no known subject. It keeps
    /// no content in a store that records an erasure.
    unnamed: bool,
    /// Blanks the copy while it holds `content`.
    blank: String,
}

impl<'a> LateCopy<'a> {
    pub(crate) fn journal(row: &'a SyncJournalRow) -> Self {
        Self {
            bank_id: &row.bank_id,
            mutation_id: &row.sync_mutation_id,
            content: row.content_sealed.as_deref(),
            client_sealed: row.client_encrypted,
            owners: owners(row.copy_owner.as_ref()),
            unnamed: false,
            blank: format!("{BLANK_JOURNAL} {READ_ROW}"),
        }
    }

    /// A dead letter can take the sealed content of a journal row. Any other
    /// envelope is no sealed value and stays as it is.
    pub(crate) fn letter(row: &'a SyncDeadLetterRow) -> Self {
        Self {
            bank_id: &row.bank_id,
            mutation_id: &row.sync_mutation_id,
            content: Some(&row.envelope_json),
            client_sealed: false,
            owners: owners(row.copy_owner.as_ref()),
            unnamed: unattributable(row.copy_owner.as_ref(), &row.envelope_json),
            blank: format!(
                "{BLANK_DEAD_LETTER} \
                 WHERE bank_id = $1 AND sync_mutation_id = $2 AND envelope_json = $3"
            ),
        }
    }

    /// [`Self::letter`] for a change the caller opened and found no owner for. The
    /// row keeps an owner that it records already, and its content with it.
    pub(crate) fn unowned_letter(row: &'a SyncDeadLetterRow) -> Self {
        let letter = Self::letter(row);
        Self {
            unnamed: true,
            blank: format!("{} AND copy_owner IS NULL", letter.blank),
            ..letter
        }
    }

    /// The subject whose key in the bank seals the copy, and whether that key is
    /// the shared one, or `None` for a copy this server did not seal. The slot of
    /// a pair names its subject last; any other slot is named by the subject.
    fn sealing_subject(&self, kms: &dyn DekProvider) -> Result<Option<(String, bool)>, AmError> {
        let Some(envelope) = self
            .content
            .filter(|_| !self.client_sealed)
            .and_then(|raw| CiphertextEnvelope::from_storage_string(raw).ok())
        else {
            return Ok(None);
        };
        let slot = envelope.subject_id;
        let own = kms.bank_slot_tag()?.and_then(|tag| {
            let head = subject_bank_key_slot(&tag, self.bank_id, "");
            slot.strip_prefix(&head).map(str::to_owned)
        });
        Ok(Some(own.map_or((slot, true), |subject| (subject, false))))
    }

    /// The subjects whose erasure blanks the copy: its owners and the one its key
    /// belongs to.
    fn subjects<'s>(&'s self, sealed: Option<&'s (String, bool)>) -> BTreeSet<&'s str> {
        let sealing = sealed.map(|(subject, _)| subject.as_str());
        self.owners.iter().copied().chain(sealing).collect()
    }
}

fn owners(owner: Option<&CopyOwner>) -> BTreeSet<&str> {
    owner.into_iter().flat_map(CopyOwner::names).collect()
}

/// Recheck `copy` against an erasure of its owner, or a change of its slot after
/// it was sealed. An erasure could not see the copy, so it is blanked. A bank
/// that moved off the shared slot gets the copy under the slot it has now.
///
/// # Errors
/// Storage failures, or a key store that cannot be read.
pub(crate) fn recheck_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
    copy: &LateCopy<'_>,
) -> Result<(), AmError> {
    let sealed = copy.sealing_subject(kms)?;
    let mut erased = copy.unnamed && records_erasure_sqlite(tx)?;
    for subject in copy.subjects(sealed.as_ref()) {
        erased |= subject_is_shredded_sqlite(tx, copy.bank_id, subject)?;
    }
    if erased {
        tx.execute(
            &copy.blank,
            rusqlite::params![copy.bank_id, copy.mutation_id, copy.content],
        )
        .am("late sync copy blank")?;
    } else if let Some((subject, true)) = sealed {
        let (slot, _) = slot_in_use_sqlite(tx, copy.bank_id, &subject)?;
        if slot != subject {
            crate::slot_move::move_sqlite(tx, kms, copy.bank_id, &subject, &slot)?;
        }
    }
    Ok(())
}

fn records_erasure_sqlite(tx: &rusqlite::Transaction<'_>) -> Result<bool, AmError> {
    tx.query_row(RECORDS_ERASURE, [], |row| row.get(0))
        .am("late copy erasure read")
}

/// Whether the dead letter that gets the owner of `copy` names no subject while the
/// store records an erasure. Such a dead letter is blanked.
///
/// # Errors
/// Storage failures.
pub(crate) fn unnamed_after_erasure_sqlite(
    tx: &rusqlite::Transaction<'_>,
    copy: &OwnedCopy,
) -> Result<bool, AmError> {
    let envelope: Option<String> = tx
        .query_row(
            "SELECT envelope_json FROM sync_dead_letter
             WHERE bank_id = ?1 AND sync_mutation_id = ?2",
            [&copy.bank_id, &copy.sync_mutation_id],
            |row| row.get(0),
        )
        .optional()
        .am("late copy envelope read")?;
    Ok(
        envelope.is_some_and(|envelope| unattributable(Some(&copy.owner), &envelope))
            && records_erasure_sqlite(tx)?,
    )
}

/// The Postgres twin of [`unnamed_after_erasure_sqlite`], for a caller that holds
/// [`lock_unnamed_letters`].
///
/// # Errors
/// Storage failures.
pub(crate) fn unnamed_after_erasure_postgres(
    tx: &mut postgres::Transaction<'_>,
    copy: &OwnedCopy,
) -> Result<bool, AmError> {
    let envelope = tx
        .query_opt(
            "SELECT envelope_json FROM sync_dead_letter
             WHERE bank_id = $1 AND sync_mutation_id = $2",
            &[&copy.bank_id, &copy.sync_mutation_id],
        )
        .am("late copy envelope read")?;
    Ok(
        envelope.is_some_and(|row| unattributable(Some(&copy.owner), row.get(0)))
            && records_erasure_postgres(tx)?,
    )
}

fn records_erasure_postgres(tx: &mut postgres::Transaction<'_>) -> Result<bool, AmError> {
    Ok(tx
        .query_one(RECORDS_ERASURE, &[])
        .am("late copy erasure read")?
        .get(0))
}

/// Keep erasures out until `tx` commits a dead letter that names no subject. No
/// subject lock orders the two, because there is no subject to lock: an erasure waits
/// for the write and finds the row, or the write waits for the erasure and finds its
/// mark. Taken after the subject locks and before any row, as an erasure takes it.
///
/// # Errors
/// Storage failures.
pub(crate) fn lock_unnamed_letters(tx: &mut postgres::Transaction<'_>) -> Result<(), AmError> {
    tx.execute("SELECT pg_advisory_xact_lock($1)", &[&UNNAMED_LETTER])
        .am("unnamed dead letter lock")?;
    Ok(())
}

/// The side of an erasure in [`lock_unnamed_letters`]. Erasures share the lock, so
/// they do not wait for each other here.
///
/// # Errors
/// Storage failures.
pub(crate) fn await_unnamed_letters(tx: &mut postgres::Transaction<'_>) -> Result<(), AmError> {
    tx.execute(
        "SELECT pg_advisory_xact_lock_shared($1)",
        &[&UNNAMED_LETTER],
    )
    .am("erase unnamed dead letter lock")?;
    Ok(())
}

/// Take the locks that order the write of `copy` with an erasure, before the write
/// locks a row: the subjects it names first, then [`lock_unnamed_letters`].
///
/// # Errors
/// Storage failures.
pub(crate) fn lock_letter_postgres(
    tx: &mut postgres::Transaction<'_>,
    copy: &LateCopy<'_>,
) -> Result<(), AmError> {
    owner_erased_postgres(tx, copy, None)?;
    if copy.unnamed {
        lock_unnamed_letters(tx)?;
    }
    Ok(())
}

/// Whether a subject of `copy` is erased. It locks the key rows it reads until
/// the caller commits.
///
/// # Errors
/// Storage failures.
fn owner_erased_postgres(
    tx: &mut postgres::Transaction<'_>,
    copy: &LateCopy<'_>,
    sealed: Option<&(String, bool)>,
) -> Result<bool, AmError> {
    let mut erased = false;
    for subject in copy.subjects(sealed) {
        erased |= subject_is_shredded_postgres_tx(tx, copy.bank_id, subject)?;
    }
    Ok(erased)
}

/// The Postgres twin of [`recheck_sqlite`]. The subject write lock it takes
/// makes the copy wait for an erasure in flight. A dead letter that names no subject
/// has waited in [`lock_letter_postgres`].
///
/// # Errors
/// Storage failures, or a key store that cannot be read.
pub(crate) fn recheck_postgres(
    tx: &mut postgres::Transaction<'_>,
    kms: &dyn DekProvider,
    copy: &LateCopy<'_>,
) -> Result<(), AmError> {
    let sealed = copy.sealing_subject(kms)?;
    let missed = copy.unnamed && records_erasure_postgres(tx)?;
    if owner_erased_postgres(tx, copy, sealed.as_ref())? || missed {
        tx.execute(
            &copy.blank,
            &[&copy.bank_id, &copy.mutation_id, &copy.content],
        )
        .am("late sync copy blank")?;
    } else if let Some((subject, true)) = sealed {
        let slot = slot_in_use_postgres(tx, copy.bank_id, &subject)?;
        if slot != subject {
            crate::slot_move::move_postgres(tx, kms, copy.bank_id, &subject, &slot)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "late_copy_tests.rs"]
mod late_copy_tests;
