// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the open-time move of beliefs an earlier
//! build stored without a `subject_id`. That build stored each one under the
//! generated subject `belief:<proposition as first written>`, so the
//! proposition text sat readable in `beliefs.subject_id` and
//! `subject_keys.subject_id`. This pass moves each such belief to the subject
//! `belief:<belief id>`, which holds no proposition text, and seals its
//! proposition and context again under that subject's key.
//!
//! ## Owns
//! - Recognizing a generated belief subject, and its keyed replacement
//! - The move for SQLite and Postgres
//!
//! ## Does not own
//! - The belief seal helpers (`belief_store`)
//! - Beliefs whose generated subject was erased before the move
//!   (`belief_subject_erased`)
//! - Which slot a bank uses for a subject (`subject_slot`)
//!
//! ## Boundary
//!
//! Changes to how a generated belief subject is stored should normally
//! require changes here. Changes to belief SQL should not.
//!
//! Keep this module focused on moving generated belief subjects.
//!
//! The pass runs inside one transaction on SQLite, and in one for each group of
//! rows on Postgres, whose lock table has a fixed size. It updates a belief only
//! while it still holds the values it read, so a crash leaves every belief under
//! one of its two subjects and the next open finishes the work. It destroys no
//! live key. A belief whose proposition does not open, or whose subject is not
//! `belief:` followed by its own proposition, is left as it is. The old
//! subject's key row is marked moved;
//! once the open has committed, `belief_subject_sweep` removes the row and the
//! key-store slot of the same name, because both hold the proposition text.
//! The belief rows of a generated subject that was erased before the move are
//! dropped for the same reason (`belief_subject_erased`). Erasing
//! the new subject erases the belief and the sync copies that name it, as for
//! any subject.

use crate::bank_slot::subject_key_destroyed;
use crate::belief_store::{seal_belief_context, seal_proposition};
use crate::belief_subject_erased::{drop_erased_postgres, drop_erased_sqlite, erased_postgres};
use crate::dek::{CiphertextEnvelope, DekProvider};
use crate::journal_seal::BATCH;
use crate::migrate::{IntoAmError, now_iso};
use crate::postgres_live_slots::LiveSlots;
use crate::postgres_subject_slot::{lock_subject_writes_tx, record_subject_key_postgres};
use crate::subject_slot::{live_subject_slot_sqlite, record_subject_key_sqlite};
use crate::sync_store::SyncStore;
use clio_types::{AmError, BeliefObject, ErrorCode};
use std::fmt::Write as _;
use zeroize::Zeroizing;

/// Prefix of a generated belief subject.
pub(crate) const PREFIX: &str = "belief:";

/// The keyed form of a generated subject, for a belief an earlier version
/// stored without `subject_id`: `belief:<belief id>` when `subject_id` is
/// `belief:` followed by `proposition`, otherwise `None`.
#[must_use]
pub fn keyed_generated_subject(
    subject_id: &str,
    proposition: &str,
    belief_id: &str,
) -> Option<String> {
    (subject_id.strip_prefix(PREFIX) == Some(proposition)).then(|| format!("{PREFIX}{belief_id}"))
}

/// The subject a belief from an older copy restores under: the keyed form of a
/// generated subject, unless the text form was erased in `bank_id` or the key
/// the bank uses for it was destroyed. That form is then kept, so the erasure
/// refuses the write.
pub(crate) fn restored_subject(
    kms: &dyn DekProvider,
    sync: &dyn SyncStore,
    bank_id: &str,
    belief: &BeliefObject,
) -> Result<String, AmError> {
    let text = &belief.subject_id;
    let Some(keyed) = keyed_generated_subject(text, &belief.proposition, &belief.id) else {
        return Ok(text.clone());
    };
    let erased = match sync.subject_key_slot(bank_id, text) {
        Err(e) if e.code == ErrorCode::ErasedSubject => true,
        Err(e) => return Err(e),
        // Also the answer for a bank whose key row of its own is missing.
        Ok(slot) if slot == *text => subject_key_destroyed(kms, bank_id, text)?,
        Ok(slot) => kms.dek_destroyed(&slot)?,
    };
    Ok(if erased { text.clone() } else { keyed })
}

/// `dek_ref` of a key row whose subject moved. The row and its key-store slot
/// are removed after the open (`belief_subject_sweep`).
pub(crate) const MOVED: &str = "moved";

/// SQL that holds when no record names the subject bound to `p`.
pub(crate) fn unnamed(p: &str) -> String {
    let mut sql = String::new();
    for t in ["beliefs", "items", "task_records", "failure_records"] {
        let _ = write!(
            sql,
            " AND NOT EXISTS (SELECT 1 FROM {t} WHERE subject_id = {p})"
        );
    }
    sql
}

/// Mark the key row of a subject no record names any more as moved:
/// `shredded` picks an erased or a live row.
pub(crate) fn mark(p: &str, shredded: bool) -> String {
    let not = if shredded { "NOT " } else { "" };
    format!(
        "UPDATE subject_keys SET dek_ref = '{MOVED}' WHERE subject_id = {p} \
         AND shredded_at IS {not}NULL{}",
        unnamed(p)
    )
}

/// Beliefs under a `belief:` subject that is not yet their own id's.
const SCAN: &str = "SELECT id, bank_id, subject_id, proposition_ciphertext, context_cipher \
     FROM beliefs WHERE substr(subject_id, 1, 7) = 'belief:' \
     AND subject_id <> 'belief:' || id";

const MOVE_SQLITE: &str = "UPDATE beliefs SET subject_id = ?1, proposition_ciphertext = ?2, \
     context_cipher = ?3 WHERE id = ?4 AND subject_id = ?5 AND proposition_ciphertext = ?6 \
     AND context_cipher IS ?7";

const MOVE_POSTGRES: &str = "UPDATE beliefs SET subject_id = $1, proposition_ciphertext = $2, \
     context_cipher = $3 WHERE id = $4 AND subject_id = $5 AND proposition_ciphertext = $6 \
     AND context_cipher IS NOT DISTINCT FROM $7";

/// One scanned belief row.
struct Row {
    id: String,
    bank_id: String,
    subject_id: String,
    proposition_cipher: String,
    context_cipher: Option<String>,
}

/// An opened belief under a generated subject, and the subject it moves to.
struct Generated {
    row: Row,
    subject_id: String,
    proposition: Zeroizing<String>,
    context: Option<Zeroizing<String>>,
}

/// A belief ready to move: its dek ref and resealed columns.
struct Moved {
    dek_ref: String,
    proposition_cipher: String,
    context_cipher: Option<String>,
}

/// Open one sealed field of a belief, or `None` when it cannot be opened:
/// a damaged envelope, a destroyed key, or a body that is not UTF-8.
///
/// # Errors
/// A key store that cannot be read.
fn open(
    kms: &dyn DekProvider,
    field: &str,
    row_id: &str,
    cipher: &str,
) -> Result<Option<Zeroizing<String>>, AmError> {
    let Ok(envelope) = CiphertextEnvelope::from_storage_string(cipher) else {
        return Ok(None);
    };
    match kms.decrypt(field, row_id, &envelope) {
        Ok(bytes) => Ok(String::from_utf8(bytes).ok().map(Zeroizing::new)),
        Err(e) if crate::is_unreadable_content(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

impl Row {
    /// The opened belief when its subject is a generated one, or `None` when the
    /// belief stays as it is.
    ///
    /// The new subject is `belief:<belief id>`: the id holds no proposition
    /// text, and every replica of the belief carries the same id, so every
    /// replica moves it to the same subject.
    ///
    /// # Errors
    /// A key store that cannot be read.
    fn open(self, kms: &dyn DekProvider) -> Result<Option<Generated>, AmError> {
        let Some(proposition) = open(
            kms,
            "belief.proposition",
            &self.id,
            &self.proposition_cipher,
        )?
        else {
            return Ok(None);
        };
        let Some(subject_id) = keyed_generated_subject(&self.subject_id, &proposition, &self.id)
        else {
            return Ok(None);
        };
        let context = match self.context_cipher.as_deref().filter(|c| !c.is_empty()) {
            None => None,
            Some(cipher) => match open(kms, "belief.context", &self.id, cipher)? {
                Some(text) => Some(text),
                None => return Ok(None),
            },
        };
        Ok(Some(Generated {
            row: self,
            subject_id,
            proposition,
            context,
        }))
    }
}

impl Generated {
    /// The belief sealed under the slot of its new subject, or `None` when it
    /// stays as it is. `live_slot` resolves the slot of a subject in the
    /// belief's bank and refuses an erased one.
    ///
    /// # Errors
    /// Storage failures, or a key store that cannot be read or written.
    fn seal(
        &self,
        kms: &dyn DekProvider,
        mut live_slot: impl FnMut(&str) -> Result<String, AmError>,
    ) -> Result<Option<Moved>, AmError> {
        let id = &self.row.id;
        // An erased subject on either side, or a destroyed key, refuses the
        // move: the belief stays where it is rather than failing the open.
        let sealed = (|| {
            live_slot(&self.row.subject_id)?;
            let slot = live_slot(&self.subject_id)?;
            let context = self.context.as_deref().map(String::as_str);
            Ok::<_, AmError>(Moved {
                dek_ref: kms.ensure_dek(&slot)?,
                proposition_cipher: seal_proposition(kms, id, &slot, &self.proposition)?,
                context_cipher: seal_belief_context(kms, id, &slot, context)?,
            })
        })();
        match sealed {
            Ok(moved) => Ok(Some(moved)),
            Err(e) if crate::is_unreadable_content(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Move every belief under a generated subject to its keyed subject, inside
/// the caller's transaction. Returns the number of beliefs moved. A database
/// with nothing to move runs one filtered read and creates no key material.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn move_generated_subjects_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let rows: Vec<Row> = {
        let mut stmt = tx.prepare(SCAN).am("belief subject scan")?;
        let mapped = stmt
            .query_map([], |r| {
                Ok(Row {
                    id: r.get(0)?,
                    bank_id: r.get(1)?,
                    subject_id: r.get(2)?,
                    proposition_cipher: r.get(3)?,
                    context_cipher: r.get(4)?,
                })
            })
            .am("belief subject scan")?;
        mapped
            .collect::<Result<_, _>>()
            .am("belief subject scan row")?
    };
    let mut moved = 0;
    for row in rows {
        let Some(from) = row.open(kms)? else { continue };
        let (row, subject) = (&from.row, &from.subject_id);
        let slot = |subject: &str| live_subject_slot_sqlite(tx, &row.bank_id, subject);
        let Some(to) = from.seal(kms, slot)? else {
            continue;
        };
        record_subject_key_sqlite(tx, &row.bank_id, subject, &to.dek_ref, &now_iso())?;
        moved += tx
            .execute(
                MOVE_SQLITE,
                rusqlite::params![
                    subject,
                    to.proposition_cipher,
                    to.context_cipher,
                    row.id,
                    row.subject_id,
                    row.proposition_cipher,
                    row.context_cipher
                ],
            )
            .am("belief subject move")?;
        tx.execute(&mark("?1", false), [&row.subject_id])
            .am("belief subject mark")?;
    }
    drop_erased_sqlite(tx, kms)?;
    Ok(moved)
}

/// The Postgres twin of [`move_generated_subjects_sqlite`], in one transaction
/// for every [`BATCH`] beliefs and then for every [`BATCH`] erased subjects.
/// Each belief stands alone, so a pass that stops between two transactions is
/// finished by the next open.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn move_generated_subjects_postgres(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let mut rows = client
        .query(SCAN, &[])
        .am("belief subject scan")?
        .into_iter()
        .map(|r| Row {
            id: r.get(0),
            bank_id: r.get(1),
            subject_id: r.get(2),
            proposition_cipher: r.get(3),
            context_cipher: r.get(4),
        })
        .peekable();
    let mut moved = 0;
    while rows.peek().is_some() {
        let mut batch = Vec::new();
        for row in rows.by_ref().take(BATCH) {
            batch.extend(row.open(kms)?);
        }
        moved += move_batch(client, kms, &batch)?;
    }
    // After the moves: an erased subject's key row goes once no belief names it.
    for subjects in erased_postgres(client)?.chunks(BATCH) {
        let mut tx = client.transaction().am("erased subject begin")?;
        lock_subject_writes_tx(&mut tx, subjects.iter().map(String::as_str).collect())?;
        drop_erased_postgres(&mut tx, kms, subjects)?;
        tx.commit().am("erased subject commit")?;
    }
    usize::try_from(moved).map_err(|e| AmError::new(ErrorCode::Internal, e.to_string()))
}

/// One transaction of [`move_generated_subjects_postgres`].
fn move_batch(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
    batch: &[Generated],
) -> Result<u64, AmError> {
    let mut tx = client.transaction().am("belief subject begin")?;
    // The erasure's lock order: every subject lock comes before a row lock.
    // No move changes the slot or the erased marker of another belief's subjects.
    let pairs = batch.iter().flat_map(|from| {
        let bank_id = from.row.bank_id.as_str();
        [&from.row.subject_id, &from.subject_id].map(|s| (bank_id, s.as_str()))
    });
    let slots = LiveSlots::lock(&mut tx, &pairs.collect())?;
    let mut moved = 0;
    for from in batch {
        let (row, subject) = (&from.row, &from.subject_id);
        let slot = |subject: &str| slots.of(&row.bank_id, subject);
        let Some(to) = from.seal(kms, slot)? else {
            continue;
        };
        record_subject_key_postgres(&mut tx, &row.bank_id, subject, &to.dek_ref, &now_iso())?;
        moved += tx
            .execute(
                MOVE_POSTGRES,
                &[
                    subject,
                    &to.proposition_cipher,
                    &to.context_cipher,
                    &row.id,
                    &row.subject_id,
                    &row.proposition_cipher,
                    &row.context_cipher,
                ],
            )
            .am("belief subject move")?;
        tx.execute(&mark("$1", false), &[&row.subject_id])
            .am("belief subject mark")?;
    }
    tx.commit().am("belief subject commit")?;
    Ok(moved)
}

#[cfg(test)]
#[path = "belief_subject_tests.rs"]
mod belief_subject_tests;

#[cfg(test)]
#[path = "belief_subject_slot_tests.rs"]
pub(crate) mod belief_subject_slot_tests;

#[cfg(test)]
#[path = "belief_subject_pg_tests.rs"]
mod belief_subject_pg_tests;
