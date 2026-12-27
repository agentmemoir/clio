// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the beliefs an earlier build left under a
//! generated subject that was erased before the open-time move, and for the
//! key row of that subject. Both name the proposition.
//!
//! ## Owns
//! - Finding those subjects, and dropping their beliefs and key rows, for
//!   SQLite and Postgres
//! - Destroying the keyed subject of each dropped belief
//! - Having the notes about those beliefs cleared
//!
//! ## Does not own
//! - The move of a live generated subject, and the moved mark
//!   (`belief_subject`)
//! - Erasure itself
//!
//! ## Boundary
//!
//! Changes to what is left of a generated subject erased before the move
//! should normally require changes here. Changes to the move should not.
//!
//! Keep this module focused on generated subjects erased before the move.
//!
//! The keyed subject of each belief is destroyed before its row is dropped, so
//! a replayed or imported copy is still refused. The shared key row decides
//! only for the banks without a key row of their own for the subject, so the
//! beliefs of a bank that has one stay.

use crate::belief_subject::{PREFIX, mark, unnamed};
use crate::dek::DekProvider;
use crate::erase_sync_copies::CopyBanks;
use crate::migrate::IntoAmError;
use crate::sqlite_erase_notes::purge_lost_belief_notes;
use clio_types::AmError;

/// Key rows of erased subjects that can name a proposition. A belief id starts
/// with `bel-`, so the keyed form is not listed. A proposition can start so too:
/// its subject is listed while a belief of another id is stored under it.
const SCAN_ERASED: &str = "SELECT subject_id FROM subject_keys \
     WHERE shredded_at IS NOT NULL AND substr(subject_id, 1, 7) = 'belief:' \
     AND (substr(subject_id, 8, 4) <> 'bel-' OR EXISTS (SELECT 1 FROM beliefs b \
     WHERE b.subject_id = subject_keys.subject_id AND b.subject_id <> 'belief:' || b.id))";

/// The beliefs an erased subject left behind. A bank with a live key row of
/// its own for the subject is left out: that row decides for its beliefs.
fn left_behind(p: &str) -> String {
    format!(
        "FROM beliefs WHERE subject_id = {p} AND NOT EXISTS \
         (SELECT 1 FROM subject_bank_keys k WHERE k.bank_id = beliefs.bank_id \
         AND k.subject_id = beliefs.subject_id AND k.shredded_at IS NULL)"
    )
}

/// An earlier version's erasure destroyed the key and left the belief rows,
/// which still name the proposition; they are purged as an erasure purges them.
fn purge(p: &str) -> [String; 2] {
    let left = left_behind(p);
    [
        format!("DELETE FROM belief_confidence_entries WHERE belief_id IN (SELECT id {left})"),
        format!("DELETE {left}"),
    ]
}

/// What becomes of the key row of an erased `subject` once its beliefs are gone,
/// or `None` when the row stays. `p` is the parameter of the subject, and `kept`
/// tells whether a keyed subject refuses each belief it held.
///
/// A subject that can be the keyed form of another belief is that belief's erasure
/// marker, so its row stays. A belief id has no white space.
fn settle_key_row(subject: &str, p: &str, kept: bool) -> Option<String> {
    let can_be_keyed = subject
        .strip_prefix(PREFIX)
        .is_some_and(|id| id.starts_with("bel-") && !id.contains(char::is_whitespace));
    if can_be_keyed {
        None
    } else if kept {
        Some(mark(p, true))
    } else {
        Some(drop_erased(p))
    }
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

/// Drop what each erased generated subject left, inside the caller's
/// transaction.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn drop_erased_sqlite(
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
    let mut dropped = false;
    for subject in subjects {
        // A row whose key still waits to be destroyed stays.
        if !kms.dek_destroyed(&subject)? {
            continue;
        }
        let ids: Vec<String> = {
            let sql = format!("SELECT id {}", left_behind("?1"));
            let mut stmt = tx.prepare(&sql).am("erased subject ids")?;
            let mapped = stmt
                .query_map([&subject], |r| r.get(0))
                .am("erased subject ids")?;
            mapped.collect::<Result<_, _>>().am("erased subject id")?
        };
        let last = settle_key_row(&subject, "?1", refuse_keyed(kms, &ids)?);
        // No key opens a journal row still sealed under the subject, and its
        // plain envelope names the proposition.
        crate::journal_seal::blank_sqlite(tx, &subject)?;
        for sql in purge("?1").iter().chain(&last) {
            tx.execute(sql, [&subject]).am("erased subject drop")?;
        }
        dropped = true;
    }
    // No repeat of the erasure finds a subject once its key row is gone.
    if dropped {
        purge_lost_belief_notes(tx, &CopyBanks::All)?;
    }
    Ok(())
}

/// The erased subjects [`drop_erased_postgres`] takes. The caller locks them
/// before it locks a row.
///
/// # Errors
/// Storage failures.
pub(crate) fn erased_postgres(
    client: &mut impl postgres::GenericClient,
) -> Result<Vec<String>, AmError> {
    let rows = client.query(SCAN_ERASED, &[]).am("erased subject scan")?;
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

/// The Postgres twin of [`drop_erased_sqlite`], for the subjects the caller
/// locked.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn drop_erased_postgres(
    tx: &mut postgres::Transaction<'_>,
    kms: &dyn DekProvider,
    erased: &[String],
) -> Result<(), AmError> {
    let mut dropped = false;
    for subject in erased {
        // A row whose key still waits to be destroyed stays.
        if !kms.dek_destroyed(subject)? {
            continue;
        }
        let ids: Vec<String> = tx
            .query(&format!("SELECT id {}", left_behind("$1")), &[subject])
            .am("erased subject ids")?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let last = settle_key_row(subject, "$1", refuse_keyed(kms, &ids)?);
        crate::journal_seal::blank_postgres(tx, subject)?;
        for sql in purge("$1").iter().chain(&last) {
            tx.execute(sql, &[subject]).am("erased subject drop")?;
        }
        dropped = true;
    }
    if dropped {
        crate::postgres_erase::note_purge::purge_lost_belief_notes(tx, &CopyBanks::All)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "belief_subject_erased_tests.rs"]
mod belief_subject_erased_tests;
