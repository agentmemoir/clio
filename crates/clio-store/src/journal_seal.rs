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
//! - The journal reseal pass for SQLite and Postgres
//!
//! ## Does not own
//! - Building a journal row from a wire mutation (`clio-sync`'s `journal_row`)
//! - The generated belief subject rule (`belief_subject`)
//! - Key custody (`dek`)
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
//! only while it still holds the value the pass read. A row that cannot be
//! opened, or whose new slot refuses a seal, is left as it is. No key is
//! destroyed: `sync-journal` can be a real subject's key.

use crate::belief_subject::keyed_generated_subject;
use crate::dek::{CiphertextEnvelope, DekProvider, composite_row_id};
use crate::migrate::IntoAmError;
use clio_types::AmError;
use serde_json::Value;
use zeroize::Zeroizing;

/// Field role of a journal payload in the envelope AAD.
pub(crate) const JOURNAL_FIELD: &str = "journal.content";

/// Envelope head of a row an earlier build sealed under the fixed slot.
const OLD_FIXED_HEAD: &str = r#"{"subject_id":"sync-journal","#;

/// Envelope head of a row sealed under a `belief:` subject.
pub(crate) const BELIEF_HEAD: &str = r#"{"subject_id":"belief:"#;

/// The subject a plain journal payload is sealed under, or `None` when it
/// names none.
///
/// The payload's own `subject_id`, else its carrier item's (a task or failure
/// payload nests the subject under `item`), so the subject's erasure shreds
/// the copy. A belief under a generated `belief:<proposition>` subject is
/// sealed under its keyed form, so no slot name holds the proposition.
pub(crate) fn journal_subject(content: &Value) -> Option<String> {
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let subject = text(content, "subject_id")
        .or_else(|| content.get("item").and_then(|i| text(i, "subject_id")))?;
    match (text(content, "proposition"), text(content, "id")) {
        (Some(proposition), Some(id)) => {
            keyed_generated_subject(&subject, &proposition, &id).or(Some(subject))
        }
        _ => Some(subject),
    }
}

/// The key slot that seals a plain journal payload of `bank_id`: its subject
/// ([`journal_subject`]), or, for a payload that names no subject (a persona
/// record, say), the bank's own slot, which no subject id can name.
///
/// # Errors
/// The key store cannot be created, written, or read.
pub fn journal_seal_slot(
    kms: &dyn DekProvider,
    bank_id: &str,
    content: &Value,
) -> Result<String, AmError> {
    journal_subject(content).map_or_else(|| crate::bank_slot::bank_slot(kms, bank_id), Ok)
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

/// The row sealed again under its payload's slot, or `None` when it already
/// is, or cannot be opened or sealed.
///
/// # Errors
/// A key store that cannot be read or written.
fn reseal(
    kms: &dyn DekProvider,
    bank_id: &str,
    mutation_id: &str,
    sealed: &str,
) -> Result<Option<String>, AmError> {
    let Ok(envelope) = CiphertextEnvelope::from_storage_string(sealed) else {
        return Ok(None);
    };
    let row_id = composite_row_id(&[bank_id, mutation_id]);
    let plain = match kms.decrypt(JOURNAL_FIELD, &row_id, &envelope) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(e) if crate::is_unreadable_content(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let Ok(content) = serde_json::from_slice::<Value>(&plain) else {
        return Ok(None);
    };
    let slot = journal_seal_slot(kms, bank_id, &content)?;
    if slot == envelope.subject_id {
        return Ok(None);
    }
    match kms.encrypt(JOURNAL_FIELD, &row_id, &slot, &plain) {
        Ok(envelope) => Ok(Some(envelope.to_storage_string())),
        Err(e) if crate::is_unreadable_content(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

const UPDATE_SQLITE: &str = "UPDATE sync_mutations SET content_sealed = ?1 \
     WHERE bank_id = ?2 AND sync_mutation_id = ?3 AND content_sealed = ?4";

const UPDATE_POSTGRES: &str = "UPDATE sync_mutations SET content_sealed = $1 \
     WHERE bank_id = $2 AND sync_mutation_id = $3 AND content_sealed = $4";

/// Seal every journal row still under an earlier build's slot again under
/// its payload's slot, inside the caller's transaction. Returns the number of
/// rows moved. A journal with nothing to move runs one filtered read and
/// creates no key material.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn reseal_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let rows: Vec<(String, String, String)> = {
        let mut stmt = tx.prepare(&scan()).am("journal reseal scan")?;
        let mapped = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .am("journal reseal scan")?;
        mapped
            .collect::<Result<_, _>>()
            .am("journal reseal scan row")?
    };
    let mut moved = 0;
    for (bank, id, sealed) in &rows {
        if let Some(new) = reseal(kms, bank, id, sealed)? {
            moved += tx
                .execute(UPDATE_SQLITE, rusqlite::params![new, bank, id, sealed])
                .am("journal reseal update")?;
        }
    }
    Ok(moved)
}

/// The Postgres twin of [`reseal_sqlite`], in one transaction.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn reseal_postgres(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let mut tx = client.transaction().am("journal reseal begin")?;
    let mut moved = 0;
    for row in tx.query(&scan(), &[]).am("journal reseal scan")? {
        let (bank, id, sealed): (String, String, String) = (row.get(0), row.get(1), row.get(2));
        if let Some(new) = reseal(kms, &bank, &id, &sealed)? {
            moved += tx
                .execute(UPDATE_POSTGRES, &[&new, &bank, &id, &sealed])
                .am("journal reseal update")?;
        }
    }
    tx.commit().am("journal reseal commit")?;
    usize::try_from(moved).map_err(|e| AmError::new(clio_types::ErrorCode::Internal, e.to_string()))
}

/// Blank the server-sealed journal rows still sealed under `slot`, whose key
/// is destroyed, with the erasure's content-free marker. Their plain envelope
/// names the slot.
const BLANK_SQLITE: &str = "UPDATE sync_mutations SET content_sealed = ?1 \
     WHERE encrypted = 0 AND substr(content_sealed, 1, length(?2)) = ?2";
const BLANK_POSTGRES: &str = "UPDATE sync_mutations SET content_sealed = $1 \
     WHERE encrypted = 0 AND substr(content_sealed, 1, length($2::text)) = $2::text";

/// The head of an envelope sealed under `slot`.
fn envelope_head(slot: &str) -> String {
    format!(r#"{{"subject_id":{},"#, Value::from(slot))
}

/// [`BLANK_SQLITE`] inside the caller's transaction.
///
/// # Errors
/// Storage failures.
pub(crate) fn blank_sqlite(tx: &rusqlite::Transaction<'_>, slot: &str) -> Result<usize, AmError> {
    tx.execute(
        BLANK_SQLITE,
        [crate::ERASED_SYNC_PAYLOAD, &envelope_head(slot)],
    )
    .am("journal blank")
}

/// [`BLANK_POSTGRES`] inside the caller's transaction.
///
/// # Errors
/// Storage failures.
pub(crate) fn blank_postgres(
    tx: &mut postgres::Transaction<'_>,
    slot: &str,
) -> Result<u64, AmError> {
    tx.execute(
        BLANK_POSTGRES,
        &[&crate::ERASED_SYNC_PAYLOAD, &envelope_head(slot)],
    )
    .am("journal blank")
}

#[cfg(test)]
#[path = "journal_seal_tests.rs"]
pub(crate) mod journal_seal_tests;

#[cfg(test)]
#[path = "journal_seal_pg_tests.rs"]
mod journal_seal_pg_tests;
