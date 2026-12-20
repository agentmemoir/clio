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
//! `belief:<identity key>`, which holds the keyed digest the identity column
//! already holds, and seals its proposition and context again under that
//! subject's key.
//!
//! ## Owns
//! - Recognizing a generated belief subject, and its keyed replacement
//! - The move for SQLite and Postgres
//!
//! ## Does not own
//! - The identity key and its open-time rewrite (`belief_key`)
//! - The belief seal helpers (`belief_store`)
//!
//! ## Boundary
//!
//! Changes to how a generated belief subject is stored should normally
//! require changes here. Changes to belief SQL should not.
//!
//! Keep this module focused on moving generated belief subjects.
//!
//! The pass runs after the identity-key rewrite, inside one transaction, and
//! updates a belief only while it still holds the values it read, so a crash
//! leaves every belief under one of its two subjects and the next open
//! finishes the work. It destroys no key. A belief whose proposition does not
//! open, or whose subject is not `belief:` followed by its own proposition,
//! is left as it is. Erasing the new subject erases the belief and the sync
//! copies that name it, as for any subject.

use crate::belief_store::{open_proposition, seal_belief_context, seal_proposition};
use crate::dek::{CiphertextEnvelope, DekProvider};
use crate::migrate::{IntoAmError, now_iso};
use clio_types::{AmError, ErrorCode};
use zeroize::Zeroizing;

/// Prefix of a generated belief subject.
const PREFIX: &str = "belief:";

/// Beliefs under a `belief:` subject whose identity key is already keyed.
const SCAN: &str = "SELECT id, subject_id, proposition_key, proposition_ciphertext, context_cipher \
     FROM beliefs WHERE substr(subject_id, 1, 7) = 'belief:' \
     AND substr(proposition_key, 1, 3) = 'K1:'";

const MOVE_SQLITE: &str = "UPDATE beliefs SET subject_id = ?1, proposition_ciphertext = ?2, \
     context_cipher = ?3 WHERE id = ?4 AND subject_id = ?5 AND proposition_ciphertext = ?6";

const MOVE_POSTGRES: &str = "UPDATE beliefs SET subject_id = $1, proposition_ciphertext = $2, \
     context_cipher = $3 WHERE id = $4 AND subject_id = $5 AND proposition_ciphertext = $6";

const KEY_SQLITE: &str = "INSERT INTO subject_keys (subject_id, dek_ref, status, created_at, updated_at) \
     VALUES (?1, ?2, 'active', ?3, ?3) ON CONFLICT (subject_id) DO NOTHING";

const KEY_POSTGRES: &str = "INSERT INTO subject_keys (subject_id, dek_ref, status, created_at, updated_at) \
     VALUES ($1, $2, 'active', $3, $3) ON CONFLICT (subject_id) DO NOTHING";

/// Drop the old subject's key row once no record names that subject. The row
/// holds the proposition text; the key itself stays in the key store.
const FORGET_SQLITE: &str = "DELETE FROM subject_keys WHERE subject_id = ?1 \
     AND shredded_at IS NULL \
     AND NOT EXISTS (SELECT 1 FROM beliefs WHERE subject_id = ?1) \
     AND NOT EXISTS (SELECT 1 FROM items WHERE subject_id = ?1) \
     AND NOT EXISTS (SELECT 1 FROM task_records WHERE subject_id = ?1) \
     AND NOT EXISTS (SELECT 1 FROM failure_records WHERE subject_id = ?1)";

const FORGET_POSTGRES: &str = "DELETE FROM subject_keys WHERE subject_id = $1 \
     AND shredded_at IS NULL \
     AND NOT EXISTS (SELECT 1 FROM beliefs WHERE subject_id = $1) \
     AND NOT EXISTS (SELECT 1 FROM items WHERE subject_id = $1) \
     AND NOT EXISTS (SELECT 1 FROM task_records WHERE subject_id = $1) \
     AND NOT EXISTS (SELECT 1 FROM failure_records WHERE subject_id = $1)";

/// One scanned belief row.
struct Row {
    id: String,
    subject_id: String,
    proposition_key: String,
    proposition_cipher: String,
    context_cipher: Option<String>,
}

/// A belief ready to move: its new subject, dek ref, and resealed columns.
struct Moved {
    subject_id: String,
    dek_ref: String,
    proposition_cipher: String,
    context_cipher: Option<String>,
}

impl Row {
    /// The move for a belief under a generated subject, or `None` when the
    /// belief stays as it is.
    ///
    /// # Errors
    /// A key store that cannot be read or written.
    fn plan(&self, kms: &dyn DekProvider) -> Result<Option<Moved>, AmError> {
        let subject_id = format!("{PREFIX}{}", self.proposition_key);
        if self.subject_id == subject_id {
            return Ok(None);
        }
        let proposition = match open_proposition(kms, &self.id, &self.proposition_cipher) {
            Ok(text) => Zeroizing::new(text),
            Err(e) if crate::is_unreadable_content(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        if self.subject_id.strip_prefix(PREFIX) != Some(proposition.as_str()) {
            return Ok(None);
        }
        let context = match self.context_cipher.as_deref().filter(|c| !c.is_empty()) {
            None => None,
            Some(cipher) => {
                let envelope = CiphertextEnvelope::from_storage_string(cipher)?;
                match kms.decrypt("belief.context", &self.id, &envelope) {
                    Ok(bytes) => Some(Zeroizing::new(String::from_utf8(bytes).map_err(|_| {
                        AmError::new(ErrorCode::UnreadableContent, "belief context is not UTF-8")
                    })?)),
                    Err(e) if crate::is_unreadable_content(&e) => return Ok(None),
                    Err(e) => return Err(e),
                }
            }
        };
        let dek_ref = kms.ensure_dek(&subject_id)?;
        Ok(Some(Moved {
            proposition_cipher: seal_proposition(kms, &self.id, &subject_id, &proposition)?,
            context_cipher: seal_belief_context(
                kms,
                &self.id,
                &subject_id,
                context.as_deref().map(String::as_str),
            )?,
            subject_id,
            dek_ref,
        }))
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
                    subject_id: r.get(1)?,
                    proposition_key: r.get(2)?,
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
    for row in &rows {
        let Some(to) = row.plan(kms)? else { continue };
        tx.execute(
            KEY_SQLITE,
            rusqlite::params![to.subject_id, to.dek_ref, now_iso()],
        )
        .am("belief subject key")?;
        moved += tx
            .execute(
                MOVE_SQLITE,
                rusqlite::params![
                    to.subject_id,
                    to.proposition_cipher,
                    to.context_cipher,
                    row.id,
                    row.subject_id,
                    row.proposition_cipher
                ],
            )
            .am("belief subject move")?;
        tx.execute(FORGET_SQLITE, [&row.subject_id])
            .am("belief subject forget")?;
    }
    Ok(moved)
}

/// The Postgres twin of [`move_generated_subjects_sqlite`], in one
/// transaction.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn move_generated_subjects_postgres(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let mut tx = client.transaction().am("belief subject begin")?;
    let rows: Vec<Row> = tx
        .query(SCAN, &[])
        .am("belief subject scan")?
        .iter()
        .map(|r| Row {
            id: r.get(0),
            subject_id: r.get(1),
            proposition_key: r.get(2),
            proposition_cipher: r.get(3),
            context_cipher: r.get(4),
        })
        .collect();
    let mut moved = 0;
    for row in &rows {
        let Some(to) = row.plan(kms)? else { continue };
        tx.execute(KEY_POSTGRES, &[&to.subject_id, &to.dek_ref, &now_iso()])
            .am("belief subject key")?;
        moved += tx
            .execute(
                MOVE_POSTGRES,
                &[
                    &to.subject_id,
                    &to.proposition_cipher,
                    &to.context_cipher,
                    &row.id,
                    &row.subject_id,
                    &row.proposition_cipher,
                ],
            )
            .am("belief subject move")?;
        tx.execute(FORGET_POSTGRES, &[&row.subject_id])
            .am("belief subject forget")?;
    }
    tx.commit().am("belief subject commit")?;
    usize::try_from(moved).map_err(|e| AmError::new(ErrorCode::Internal, e.to_string()))
}

#[cfg(test)]
#[path = "belief_subject_tests.rs"]
mod belief_subject_tests;

#[cfg(test)]
#[path = "belief_subject_pg_tests.rs"]
mod belief_subject_pg_tests;
