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
//!
//! ## Boundary
//!
//! Changes to how a generated belief subject is stored should normally
//! require changes here. Changes to belief SQL should not.
//!
//! Keep this module focused on moving generated belief subjects.
//!
//! The pass runs inside one transaction, and
//! updates a belief only while it still holds the values it read, so a crash
//! leaves every belief under one of its two subjects and the next open
//! finishes the work. It destroys no live key. A belief whose proposition does
//! not open, or whose subject is not `belief:` followed by its own
//! proposition, is left as it is. The old subject's key row is marked moved;
//! once the open has committed, `belief_subject_sweep` removes the row and the
//! key-store slot of the same name, because both hold the proposition text.
//! The belief rows of a generated subject that was erased before the move are
//! dropped for the same reason; the keyed subject of each such belief is
//! destroyed first, so a replayed or imported copy is still refused. Erasing
//! the new subject erases the belief and the sync copies that name it, as for
//! any subject.

use crate::belief_store::{seal_belief_context, seal_proposition};
use crate::dek::{CiphertextEnvelope, DekProvider};
use crate::migrate::{IntoAmError, now_iso};
use clio_types::{AmError, BeliefObject, ErrorCode};
use std::fmt::Write as _;
use zeroize::Zeroizing;

/// Prefix of a generated belief subject.
const PREFIX: &str = "belief:";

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
/// generated subject, unless the key of the text form was destroyed. That form
/// is then kept, so the erasure refuses the write.
pub(crate) fn restored_subject(
    kms: &dyn DekProvider,
    belief: &BeliefObject,
) -> Result<String, AmError> {
    match keyed_generated_subject(&belief.subject_id, &belief.proposition, &belief.id) {
        Some(keyed) if !kms.dek_destroyed(&belief.subject_id)? => Ok(keyed),
        _ => Ok(belief.subject_id.clone()),
    }
}

/// Key rows of erased subjects that can name a proposition. A belief id starts
/// with `bel-`, so the keyed form is not listed.
const SCAN_ERASED: &str = "SELECT subject_id FROM subject_keys \
     WHERE shredded_at IS NOT NULL AND substr(subject_id, 1, 7) = 'belief:' \
     AND substr(subject_id, 8, 4) <> 'bel-'";

/// An earlier version's erasure destroyed the key and left the belief rows,
/// which still name the proposition; they are purged as an erasure purges them.
const PURGE_HISTORY_SQLITE: &str = "DELETE FROM belief_confidence_entries \
     WHERE belief_id IN (SELECT id FROM beliefs WHERE subject_id = ?1)";
const PURGE_HISTORY_POSTGRES: &str = "DELETE FROM belief_confidence_entries \
     WHERE belief_id IN (SELECT id FROM beliefs WHERE subject_id = $1)";
const PURGE_SQLITE: &str = "DELETE FROM beliefs WHERE subject_id = ?1";
const PURGE_POSTGRES: &str = "DELETE FROM beliefs WHERE subject_id = $1";

/// The belief ids under an erased subject, read before the purge.
const ERASED_IDS_SQLITE: &str = "SELECT id FROM beliefs WHERE subject_id = ?1";
const ERASED_IDS_POSTGRES: &str = "SELECT id FROM beliefs WHERE subject_id = $1";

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
fn mark(p: &str, shredded: bool) -> String {
    let not = if shredded { "NOT " } else { "" };
    format!(
        "UPDATE subject_keys SET dek_ref = '{MOVED}' WHERE subject_id = {p} \
         AND shredded_at IS {not}NULL{}",
        unnamed(p)
    )
}

/// Drop the key row of an erased subject that had no belief left to keep
/// refusing. The destroyed key slot stays and keeps refusing the subject.
fn drop_erased(p: &str) -> String {
    format!(
        "DELETE FROM subject_keys WHERE subject_id = {p} AND shredded_at IS NOT NULL{}",
        unnamed(p)
    )
}

/// Destroy the keyed subject of each belief an erased generated subject held,
/// so the erasure still refuses a copy of the belief once the text form is
/// gone. Returns `true` when there was one.
///
/// # Errors
/// A key store that cannot be written.
fn refuse_keyed(kms: &dyn DekProvider, ids: &[String]) -> Result<bool, AmError> {
    for id in ids {
        kms.destroy_dek(&format!("{PREFIX}{id}"))?;
    }
    Ok(!ids.is_empty())
}

/// Beliefs under a `belief:` subject that is not yet their own id's.
const SCAN: &str = "SELECT id, subject_id, proposition_ciphertext, context_cipher \
     FROM beliefs WHERE substr(subject_id, 1, 7) = 'belief:' \
     AND subject_id <> 'belief:' || id";

const MOVE_SQLITE: &str = "UPDATE beliefs SET subject_id = ?1, proposition_ciphertext = ?2, \
     context_cipher = ?3 WHERE id = ?4 AND subject_id = ?5 AND proposition_ciphertext = ?6 \
     AND context_cipher IS ?7";

const MOVE_POSTGRES: &str = "UPDATE beliefs SET subject_id = $1, proposition_ciphertext = $2, \
     context_cipher = $3 WHERE id = $4 AND subject_id = $5 AND proposition_ciphertext = $6 \
     AND context_cipher IS NOT DISTINCT FROM $7";

/// The new subject's key row; zero rows when that subject was shredded.
const KEY_SQLITE: &str = "INSERT INTO subject_keys (subject_id, dek_ref, status, created_at, updated_at) \
     VALUES (?1, ?2, 'active', ?3, ?3) ON CONFLICT (subject_id) DO UPDATE SET \
     updated_at = excluded.updated_at WHERE subject_keys.shredded_at IS NULL";

const KEY_POSTGRES: &str = "INSERT INTO subject_keys (subject_id, dek_ref, status, created_at, updated_at) \
     VALUES ($1, $2, 'active', $3, $3) ON CONFLICT (subject_id) DO UPDATE SET \
     updated_at = EXCLUDED.updated_at WHERE subject_keys.shredded_at IS NULL";

/// One scanned belief row.
struct Row {
    id: String,
    subject_id: String,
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
    /// The move for a belief under a generated subject, or `None` when the
    /// belief stays as it is.
    ///
    /// The new subject is `belief:<belief id>`: the id holds no proposition
    /// text, and every replica of the belief carries the same id, so every
    /// replica moves it to the same subject.
    ///
    /// # Errors
    /// A key store that cannot be read or written.
    fn plan(&self, kms: &dyn DekProvider) -> Result<Option<Moved>, AmError> {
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
        // A destroyed key under the new subject refuses the seal: the belief
        // stays where it is rather than failing the open.
        let sealed = (|| {
            Ok::<_, AmError>(Moved {
                dek_ref: kms.ensure_dek(&subject_id)?,
                proposition_cipher: seal_proposition(kms, &self.id, &subject_id, &proposition)?,
                context_cipher: seal_belief_context(
                    kms,
                    &self.id,
                    &subject_id,
                    context.as_deref().map(String::as_str),
                )?,
                subject_id: subject_id.clone(),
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
                    subject_id: r.get(1)?,
                    proposition_cipher: r.get(2)?,
                    context_cipher: r.get(3)?,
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

fn drop_erased_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
) -> Result<(), AmError> {
    let subjects: Vec<String> = {
        let mut stmt = tx.prepare(SCAN_ERASED).am("erased subject scan")?;
        let mapped = stmt.query_map([], |r| r.get(0)).am("erased subject scan")?;
        mapped
            .collect::<Result<_, _>>()
            .am("erased subject scan row")?
    };
    for subject in subjects {
        // A row whose key still waits to be destroyed stays.
        if !kms.dek_destroyed(&subject)? {
            continue;
        }
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(ERASED_IDS_SQLITE).am("erased subject ids")?;
            let mapped = stmt
                .query_map([&subject], |r| r.get(0))
                .am("erased subject ids")?;
            mapped.collect::<Result<_, _>>().am("erased subject id")?
        };
        let last = if refuse_keyed(kms, &ids)? {
            mark("?1", true)
        } else {
            drop_erased("?1")
        };
        // No key opens a journal row still sealed under the subject, and its
        // plain envelope names the proposition.
        crate::journal_seal::blank_sqlite(tx, &subject)?;
        for sql in [PURGE_HISTORY_SQLITE, PURGE_SQLITE, last.as_str()] {
            tx.execute(sql, [&subject]).am("erased subject drop")?;
        }
    }
    Ok(())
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
            proposition_cipher: r.get(2),
            context_cipher: r.get(3),
        })
        .collect();
    let mut moved = 0;
    for row in &rows {
        let Some(to) = row.plan(kms)? else { continue };
        // The erasure's lock order: subject locks first, in a fixed order.
        let mut subjects = [row.subject_id.as_str(), to.subject_id.as_str()];
        subjects.sort_unstable();
        for subject in subjects {
            crate::postgres_memory::lock_subject_write_tx(&mut tx, subject)?;
        }
        let key_rows = tx
            .execute(KEY_POSTGRES, &[&to.subject_id, &to.dek_ref, &now_iso()])
            .am("belief subject key")?;
        if key_rows == 0 {
            continue;
        }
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
                    &row.context_cipher,
                ],
            )
            .am("belief subject move")?;
        tx.execute(&mark("$1", false), &[&row.subject_id])
            .am("belief subject mark")?;
    }
    for row in tx.query(SCAN_ERASED, &[]).am("erased subject scan")? {
        let subject: String = row.get(0);
        crate::postgres_memory::lock_subject_write_tx(&mut tx, &subject)?;
        // A row whose key still waits to be destroyed stays.
        if !kms.dek_destroyed(&subject)? {
            continue;
        }
        let ids: Vec<String> = tx
            .query(ERASED_IDS_POSTGRES, &[&subject])
            .am("erased subject ids")?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let last = if refuse_keyed(kms, &ids)? {
            mark("$1", true)
        } else {
            drop_erased("$1")
        };
        crate::journal_seal::blank_postgres(&mut tx, &subject)?;
        for sql in [PURGE_HISTORY_POSTGRES, PURGE_POSTGRES, last.as_str()] {
            tx.execute(sql, &[&subject]).am("erased subject drop")?;
        }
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
