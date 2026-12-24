// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the key slot that seals a server-held sync
//! journal payload, and for the open-time move of journal rows an earlier
//! build sealed under another slot.
//!
//! ## Owns
//! - `journal_seal_slot`, the slot a plain journal payload is sealed under
//! - The check of that slot when the sealed row is stored
//! - The journal reseal pass for SQLite and Postgres
//!
//! ## Does not own
//! - Building a journal row from a wire mutation (`clio-sync`'s `journal_row`)
//! - The generated belief subject rule (`belief_subject`)
//! - Key custody (`dek`)
//! - Blanking the copies of a destroyed slot (`sealed_copies`)
//!
//! ## Boundary
//!
//! Changes to which slot seals a journal payload should normally require
//! changes here. Changes to the journal row shape should not.
//!
//! Keep this module focused on the journal payload's key slot.
//!
//! An earlier build sealed a payload that names no subject under the fixed
//! slot `sync-journal`, which is also a valid subject id, and sealed a belief
//! payload of a generated subject under `belief:<proposition>`, which names
//! the proposition in the plain envelope. The pass opens each such row and
//! seals it again under the slot `journal_seal_slot` names. A row is updated
//! only while it still holds the value the pass read. A row whose subject was
//! erased, under the name its payload holds or under the keyed form of it, is
//! blanked the way an erasure blanks it. A row that cannot be opened, or whose
//! new slot refuses a seal, is left as it is. No key is destroyed:
//! `sync-journal` can be a real subject's key.

use crate::belief_subject::keyed_generated_subject;
use crate::copy_owner::{BLANK_JOURNAL, READ_ROW};
use crate::dek::{CiphertextEnvelope, DekProvider, composite_row_id};
use crate::migrate::IntoAmError;
use crate::postgres_subject_slot::{
    live_subject_slot_postgres, lock_subject_writes_tx, slot_in_use_postgres,
    subject_is_shredded_postgres_tx,
};
pub(crate) use crate::sealed_copies::{blank_postgres, blank_sqlite};
use crate::subject_slot::{
    live_subject_slot_sqlite, slot_in_use_sqlite, subject_is_shredded_sqlite,
};
use crate::sync_store::{SyncJournalRow, SyncStore};
use clio_types::{AmError, ErrorCode, subject_bank_key_slot};
use serde_json::Value;
use zeroize::Zeroizing;

/// Field role of a journal payload in the envelope AAD.
pub(crate) const JOURNAL_FIELD: &str = "journal.content";

/// Envelope head of a row an earlier build sealed under the fixed slot.
const OLD_FIXED_HEAD: &str = r#"{"subject_id":"sync-journal","#;

/// Envelope head of a row sealed under a `belief:` subject.
pub(crate) const BELIEF_HEAD: &str = r#"{"subject_id":"belief:"#;

/// The payload's own `subject_id`, else its carrier item's (a task or failure
/// payload nests the subject under `item`).
fn written_subject(content: &Value) -> Option<&str> {
    [Some(content), content.get("item")]
        .into_iter()
        .flatten()
        .find_map(|holder| holder.get("subject_id")?.as_str())
}

/// The subject a plain journal payload is sealed under, or `None` when it
/// names none.
///
/// The subject the payload or its carrier item holds, so the subject's erasure
/// shreds the copy. A belief under a generated `belief:<proposition>` subject is
/// sealed under its keyed form, so no slot name holds the proposition.
#[must_use]
pub fn journal_subject(content: &Value) -> Option<String> {
    let text = |key: &str| content.get(key).and_then(Value::as_str);
    let subject = written_subject(content)?;
    let keyed = match (text("proposition"), text("id")) {
        (Some(proposition), Some(id)) => keyed_generated_subject(subject, proposition, id),
        _ => None,
    };
    Some(keyed.unwrap_or_else(|| subject.to_owned()))
}

/// The key slot that seals a plain journal payload of `bank_id`: the slot the
/// bank uses for its subject ([`journal_subject`]), or, for a payload that names
/// no subject (a persona record, say), the bank's own slot, which no subject id
/// can name. The caller seals next, so a bank and subject with no key row get
/// one here; the reseal passes below only read.
///
/// # Errors
/// An erased or denied subject, storage failures, or a key store that cannot be created,
/// written, or read.
pub fn journal_seal_slot(
    kms: &dyn DekProvider,
    sync: &dyn SyncStore,
    bank_id: &str,
    content: &Value,
) -> Result<String, AmError> {
    match journal_subject(content) {
        Some(subject) => sync.subject_seal_slot(bank_id, &subject),
        None => crate::bank_slot::bank_slot(kms, bank_id),
    }
}

/// The subject whose key in the row's bank seals `row`, and whether that key is
/// the shared one, or `None` for a row this server did not seal. The slot of a
/// pair names its subject last; any other slot is named by the subject itself.
fn sealing_subject(
    kms: &dyn DekProvider,
    row: &SyncJournalRow,
) -> Result<Option<(String, bool)>, AmError> {
    let sealed = row
        .content_sealed
        .as_deref()
        .filter(|_| !row.client_encrypted);
    let Some(envelope) = sealed.and_then(|raw| CiphertextEnvelope::from_storage_string(raw).ok())
    else {
        return Ok(None);
    };
    let slot = envelope.subject_id;
    let own = kms.bank_slot_tag()?.and_then(|tag| {
        let head = subject_bank_key_slot(&tag, &row.bank_id, "");
        slot.strip_prefix(&head).map(str::to_owned)
    });
    Ok(Some(own.map_or((slot, true), |subject| (subject, false))))
}

/// Recheck `row`, stored by the caller's transaction, against a change of its slot
/// after it was sealed. An erasure could not see the row, so it is blanked. A
/// bank that moved off the shared slot gets the row under the slot it has now.
///
/// # Errors
/// Storage failures, or a key store that cannot be read.
pub(crate) fn recheck_late_row_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
    row: &SyncJournalRow,
) -> Result<(), AmError> {
    let Some((subject, shared)) = sealing_subject(kms, row)? else {
        return Ok(());
    };
    if subject_is_shredded_sqlite(tx, &row.bank_id, &subject)? {
        tx.execute(
            &format!("{BLANK_JOURNAL} {READ_ROW}"),
            rusqlite::params![row.bank_id, row.sync_mutation_id, row.content_sealed],
        )
        .am("late journal row blank")?;
    } else if shared {
        let (slot, _) = slot_in_use_sqlite(tx, &row.bank_id, &subject)?;
        if slot != subject {
            crate::slot_move::move_sqlite(tx, kms, &row.bank_id, &subject, &slot)?;
        }
    }
    Ok(())
}

/// The Postgres twin of [`recheck_late_row_sqlite`]. The subject write lock it
/// takes makes the row wait for an erasure in flight.
///
/// # Errors
/// Storage failures, or a key store that cannot be read.
pub(crate) fn recheck_late_row_postgres(
    tx: &mut postgres::Transaction<'_>,
    kms: &dyn DekProvider,
    row: &SyncJournalRow,
) -> Result<(), AmError> {
    let Some((subject, shared)) = sealing_subject(kms, row)? else {
        return Ok(());
    };
    if subject_is_shredded_postgres_tx(tx, &row.bank_id, &subject)? {
        tx.execute(
            &format!("{BLANK_JOURNAL} {READ_ROW}"),
            &[&row.bank_id, &row.sync_mutation_id, &row.content_sealed],
        )
        .am("late journal row blank")?;
    } else if shared {
        let slot = slot_in_use_postgres(tx, &row.bank_id, &subject)?;
        if slot != subject {
            crate::slot_move::move_postgres(tx, kms, &row.bank_id, &subject, &slot)?;
        }
    }
    Ok(())
}

/// Server-sealed rows an earlier build may have sealed under another slot.
/// A belief subject that starts with `bel-` is already keyed.
fn scan() -> String {
    let belief_len = BELIEF_HEAD.len();
    format!(
        "SELECT bank_id, sync_mutation_id, content_sealed FROM sync_mutations \
         WHERE encrypted = 0 AND content_sealed IS NOT NULL \
         AND (substr(content_sealed, 1, {fixed_len}) = '{OLD_FIXED_HEAD}' \
         OR (substr(content_sealed, 1, {belief_len}) = '{BELIEF_HEAD}' \
         AND substr(content_sealed, {next}, 4) <> 'bel-'))",
        fixed_len = OLD_FIXED_HEAD.len(),
        next = belief_len + 1,
    )
}

/// One scanned journal row.
struct Row {
    bank_id: String,
    mutation_id: String,
    sealed: String,
}

/// A journal row that opened.
struct Opened {
    row: Row,
    row_id: String,
    /// The slot it is sealed under.
    slot: String,
    plain: Zeroizing<Vec<u8>>,
    /// The names of its subject: the one the payload holds, then the one it is
    /// sealed under when that differs. Empty when it names no subject.
    subjects: Vec<String>,
}

/// What the pass does with a row.
enum Change {
    /// Store this envelope.
    Seal(String),
    /// Drop the content of an erased subject.
    Blank,
}

/// Open a scanned row, or `None` when it cannot be opened.
///
/// # Errors
/// A key store that cannot be read.
fn open(kms: &dyn DekProvider, row: Row) -> Result<Option<Opened>, AmError> {
    let Ok(envelope) = CiphertextEnvelope::from_storage_string(&row.sealed) else {
        return Ok(None);
    };
    let row_id = composite_row_id(&[&row.bank_id, &row.mutation_id]);
    let plain = match kms.decrypt(JOURNAL_FIELD, &row_id, &envelope) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(e) if crate::is_unreadable_content(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let Ok(content) = serde_json::from_slice::<Value>(&plain) else {
        return Ok(None);
    };
    let mut subjects: Vec<String> = written_subject(&content)
        .map(str::to_owned)
        .into_iter()
        .chain(journal_subject(&content))
        .collect();
    subjects.dedup();
    Ok(Some(Opened {
        subjects,
        slot: envelope.subject_id,
        row_id,
        plain,
        row,
    }))
}

impl Opened {
    /// The change the row needs, or `None` when it is under its payload's slot
    /// already, or cannot be sealed. `live_slot` resolves the slot of a subject
    /// in the row's bank and refuses an erased one.
    ///
    /// A destroyed key counts as an erasure too: the key row of an erased
    /// generated subject can be gone.
    ///
    /// # Errors
    /// Storage failures, or a key store that cannot be read or written.
    fn change(
        &self,
        kms: &dyn DekProvider,
        mut live_slot: impl FnMut(&str) -> Result<String, AmError>,
    ) -> Result<Option<Change>, AmError> {
        let mut own = None;
        for subject in &self.subjects {
            let slot = match live_slot(subject) {
                Err(e) if e.code == ErrorCode::ErasedSubject => return Ok(Some(Change::Blank)),
                slot => slot?,
            };
            if kms.dek_destroyed(&slot)? {
                return Ok(Some(Change::Blank));
            }
            own = Some(slot);
        }
        let sealed = match own {
            Some(slot) => Ok(slot),
            None => crate::bank_slot::bank_slot(kms, &self.row.bank_id),
        }
        .and_then(|slot| {
            if slot == self.slot {
                return Ok(None);
            }
            kms.encrypt(JOURNAL_FIELD, &self.row_id, &slot, &self.plain)
                .map(|envelope| Some(Change::Seal(envelope.to_storage_string())))
        });
        match sealed {
            Err(e) if crate::is_unreadable_content(&e) => Ok(None),
            sealed => sealed,
        }
    }
}

const UPDATE_SQLITE: &str = "UPDATE sync_mutations SET content_sealed = ?1 \
     WHERE bank_id = ?2 AND sync_mutation_id = ?3 AND content_sealed = ?4";

const UPDATE_POSTGRES: &str = "UPDATE sync_mutations SET content_sealed = $1 \
     WHERE bank_id = $2 AND sync_mutation_id = $3 AND content_sealed = $4";

/// The row a change was read from, for [`BLANK_JOURNAL`].
const READ_SQLITE: &str = "WHERE bank_id = ?1 AND sync_mutation_id = ?2 AND content_sealed = ?3";
const READ_POSTGRES: &str = "WHERE bank_id = $1 AND sync_mutation_id = $2 AND content_sealed = $3";

/// Rows one Postgres transaction of the pass takes. Each row locks at most two
/// subjects, and the server keeps every held lock in one table of fixed size.
const BATCH: usize = 50;

/// Seal every journal row still under an earlier build's slot again under
/// its payload's slot, and blank the rows of erased subjects, inside the
/// caller's transaction. Returns the number of rows changed. A journal with nothing to move runs one filtered read and
/// creates no key material.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn reseal_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let rows: Vec<Row> = {
        let mut stmt = tx.prepare(&scan()).am("journal reseal scan")?;
        let mapped = stmt
            .query_map([], |r| {
                Ok(Row {
                    bank_id: r.get(0)?,
                    mutation_id: r.get(1)?,
                    sealed: r.get(2)?,
                })
            })
            .am("journal reseal scan")?;
        mapped
            .collect::<Result<_, _>>()
            .am("journal reseal scan row")?
    };
    let mut changed = 0;
    for row in rows {
        let Some(opened) = open(kms, row)? else {
            continue;
        };
        let row = &opened.row;
        let resolve = |subject: &str| live_subject_slot_sqlite(tx, &row.bank_id, subject);
        changed += match opened.change(kms, resolve)? {
            Some(Change::Seal(new)) => tx.execute(
                UPDATE_SQLITE,
                rusqlite::params![new, row.bank_id, row.mutation_id, row.sealed],
            ),
            Some(Change::Blank) => tx.execute(
                &format!("{BLANK_JOURNAL} {READ_SQLITE}"),
                rusqlite::params![row.bank_id, row.mutation_id, row.sealed],
            ),
            None => Ok(0),
        }
        .am("journal reseal update")?;
    }
    Ok(changed)
}

/// The Postgres twin of [`reseal_sqlite`], in one transaction for every
/// [`BATCH`] rows. Each row stands alone, so a pass that stops between two
/// batches is finished by the next open. The subjects of a batch are locked
/// before its first journal row is.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn reseal_postgres(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let rows: Vec<Row> = client
        .query(&scan(), &[])
        .am("journal reseal scan")?
        .iter()
        .map(|r| Row {
            bank_id: r.get(0),
            mutation_id: r.get(1),
            sealed: r.get(2),
        })
        .collect();
    let mut rows = rows.into_iter().peekable();
    let mut changed = 0;
    while rows.peek().is_some() {
        let mut batch = Vec::new();
        for row in rows.by_ref().take(BATCH) {
            batch.extend(open(kms, row)?);
        }
        changed += reseal_batch(client, kms, &batch)?;
    }
    usize::try_from(changed).map_err(|e| AmError::new(ErrorCode::Internal, e.to_string()))
}

/// One transaction of [`reseal_postgres`].
fn reseal_batch(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
    batch: &[Opened],
) -> Result<u64, AmError> {
    let mut tx = client.transaction().am("journal reseal begin")?;
    let subjects = batch.iter().flat_map(|row| &row.subjects);
    lock_subject_writes_tx(&mut tx, subjects.map(String::as_str).collect())?;
    let mut changed = 0;
    for opened in batch {
        let row = &opened.row;
        let resolve = |subject: &str| live_subject_slot_postgres(&mut tx, &row.bank_id, subject);
        changed += match opened.change(kms, resolve)? {
            Some(Change::Seal(new)) => tx.execute(
                UPDATE_POSTGRES,
                &[&new, &row.bank_id, &row.mutation_id, &row.sealed],
            ),
            Some(Change::Blank) => tx.execute(
                &format!("{BLANK_JOURNAL} {READ_POSTGRES}"),
                &[&row.bank_id, &row.mutation_id, &row.sealed],
            ),
            None => Ok(0),
        }
        .am("journal reseal update")?;
    }
    tx.commit().am("journal reseal commit")?;
    Ok(changed)
}

#[cfg(test)]
#[path = "journal_seal_tests.rs"]
pub(crate) mod journal_seal_tests;

#[cfg(test)]
#[path = "journal_seal_slot_tests.rs"]
mod journal_seal_slot_tests;

#[cfg(test)]
#[path = "journal_seal_erased_tests.rs"]
mod journal_seal_erased_tests;

#[cfg(test)]
#[path = "journal_seal_pg_tests.rs"]
mod journal_seal_pg_tests;
