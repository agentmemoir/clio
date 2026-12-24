// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the check of a sync copy that was sealed
//! before the slot of its subject changed and stored after it.
//!
//! ## Owns
//! - `LateCopy`: a journal row or a dead letter the caller just stored
//! - `recheck_sqlite` / `recheck_postgres`: blank it, or seal it again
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

use crate::copy_owner::{BLANK_DEAD_LETTER, BLANK_JOURNAL, READ_ROW};
use crate::dek::{CiphertextEnvelope, DekProvider};
use crate::migrate::IntoAmError;
use crate::postgres_subject_slot::{slot_in_use_postgres, subject_is_shredded_postgres_tx};
use crate::subject_slot::{slot_in_use_sqlite, subject_is_shredded_sqlite};
use crate::sync_store::{SyncDeadLetterRow, SyncJournalRow};
use clio_types::{AmError, subject_bank_key_slot};

/// A sync copy the caller's transaction just stored.
pub(crate) struct LateCopy<'a> {
    bank_id: &'a str,
    mutation_id: &'a str,
    /// The content, unless a client sealed it.
    content: Option<&'a str>,
    /// Blanks the copy while it holds `content`.
    blank: String,
}

impl<'a> LateCopy<'a> {
    pub(crate) fn journal(row: &'a SyncJournalRow) -> Self {
        Self {
            bank_id: &row.bank_id,
            mutation_id: &row.sync_mutation_id,
            content: row
                .content_sealed
                .as_deref()
                .filter(|_| !row.client_encrypted),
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
            blank: format!(
                "{BLANK_DEAD_LETTER} \
                 WHERE bank_id = $1 AND sync_mutation_id = $2 AND envelope_json = $3"
            ),
        }
    }

    /// The subject whose key in the bank seals the copy, and whether that key is
    /// the shared one, or `None` for a copy this server did not seal. The slot of
    /// a pair names its subject last; any other slot is named by the subject.
    fn sealing_subject(&self, kms: &dyn DekProvider) -> Result<Option<(String, bool)>, AmError> {
        let Some(envelope) = self
            .content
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
}

/// Recheck `copy` against a change of its slot after it was sealed. An erasure
/// could not see the copy, so it is blanked. A bank that moved off the shared slot
/// gets the copy under the slot it has now.
///
/// # Errors
/// Storage failures, or a key store that cannot be read.
pub(crate) fn recheck_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
    copy: &LateCopy<'_>,
) -> Result<(), AmError> {
    let Some((subject, shared)) = copy.sealing_subject(kms)? else {
        return Ok(());
    };
    if subject_is_shredded_sqlite(tx, copy.bank_id, &subject)? {
        tx.execute(
            &copy.blank,
            rusqlite::params![copy.bank_id, copy.mutation_id, copy.content],
        )
        .am("late sync copy blank")?;
    } else if shared {
        let (slot, _) = slot_in_use_sqlite(tx, copy.bank_id, &subject)?;
        if slot != subject {
            crate::slot_move::move_sqlite(tx, kms, copy.bank_id, &subject, &slot)?;
        }
    }
    Ok(())
}

/// The Postgres twin of [`recheck_sqlite`]. The subject write lock it takes
/// makes the copy wait for an erasure in flight.
///
/// # Errors
/// Storage failures, or a key store that cannot be read.
pub(crate) fn recheck_postgres(
    tx: &mut postgres::Transaction<'_>,
    kms: &dyn DekProvider,
    copy: &LateCopy<'_>,
) -> Result<(), AmError> {
    let Some((subject, shared)) = copy.sealing_subject(kms)? else {
        return Ok(());
    };
    if subject_is_shredded_postgres_tx(tx, copy.bank_id, &subject)? {
        tx.execute(
            &copy.blank,
            &[&copy.bank_id, &copy.mutation_id, &copy.content],
        )
        .am("late sync copy blank")?;
    } else if shared {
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
