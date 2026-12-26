// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for refusing a distilled-unit write whose text
//! was read before an erasure: the unit quotes its hub and its sources, so an
//! erased one would become readable again under the unit's own subject.
//!
//! ## Owns
//! - The erased-source check of a unit commit and a unit revision, on both
//!   backends
//! - The subject locks and the row locks the Postgres write takes for that
//!   check
//!
//! ## Does not own
//! - The write itself (`sqlite_distilled_unit`, `postgres_distilled_unit`)
//! - The erased marker of a bank and subject (`subject_slot`,
//!   `postgres_subject_slot`)
//! - The purge of the units an erasure finds (`sqlite_erase_purge`,
//!   `postgres_erase`)
//!
//! ## Boundary
//!
//! Changes to which stored items can stop a unit write should normally require
//! changes here. Changes to what the write stores should not.
//!
//! Keep this module focused on the erased-source check.

use crate::distilled_unit::DistilledUnitRecord;
use crate::migrate::IntoAmError;
use crate::postgres_subject_slot::{lock_subject_writes_tx, subject_is_shredded_postgres_tx};
use crate::subject_slot::subject_is_shredded_sqlite;
use clio_types::{AmError, ErrorCode};
use rusqlite::OptionalExtension;

/// The subject of one stored item, and whether its content is purged.
type SourceRow = (Option<String>, bool);

fn erased_source_err() -> AmError {
    AmError::new(
        ErrorCode::ErasedSubject,
        "a source of the distilled unit was erased; the unit write is refused",
    )
}

/// The items the unit's text comes from, and the revision it replaces.
fn read_ids(record: &DistilledUnitRecord) -> Vec<String> {
    let mut ids: Vec<String> = record.claim_ids().into_iter().collect();
    ids.extend(record.prior_revision_item_id());
    ids
}

/// Refuse the write of `record` when an item it was built from is erased. An
/// item with no row is allowed: an erasure keeps the row and only purges it.
///
/// # Errors
/// [`ErrorCode::ErasedSubject`] for an erased or purged item, or storage
/// failures.
pub(crate) fn refuse_erased_sources_sqlite(
    tx: &rusqlite::Transaction<'_>,
    record: &DistilledUnitRecord,
) -> Result<(), AmError> {
    for id in read_ids(record) {
        let row: Option<SourceRow> = tx
            .query_row(
                "SELECT subject_id, COALESCE(content_ciphertext, '') = '' FROM items
                 WHERE id = ?1 AND bank_id = ?2",
                [&id, &record.bank_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .am("distilled source lookup")?;
        let Some((subject, purged)) = row else {
            continue;
        };
        let erased = match subject {
            Some(subject) => subject_is_shredded_sqlite(tx, &record.bank_id, &subject)?,
            None => false,
        };
        if purged || erased {
            return Err(erased_source_err());
        }
    }
    Ok(())
}

/// [`refuse_erased_sources_sqlite`] on Postgres. It first takes the write lock
/// of `unit_subject` and of every subject it checks, so an erasure of one of
/// them waits for the commit and then purges the unit. An erasure of any other
/// subject that is purging one of the items is waited for.
///
/// # Errors
/// [`ErrorCode::ErasedSubject`] for an erased or purged item, or storage
/// failures.
pub(crate) fn refuse_erased_sources_postgres(
    tx: &mut postgres::Transaction<'_>,
    record: &DistilledUnitRecord,
    unit_subject: &str,
) -> Result<(), AmError> {
    let ids = read_ids(record);
    // The subject of a stored item never changes, so this read can name the
    // locks before they are held.
    let subjects: Vec<String> = tx
        .query(
            "SELECT DISTINCT subject_id FROM items
             WHERE bank_id = $1 AND id = ANY($2) AND subject_id IS NOT NULL",
            &[&record.bank_id, &ids],
        )
        .am("distilled source subjects pg")?
        .iter()
        .map(|row| row.get(0))
        .collect();
    let mut locks: Vec<&str> = subjects.iter().map(String::as_str).collect();
    locks.push(unit_subject);
    lock_subject_writes_tx(tx, locks)?;
    for subject in &subjects {
        if subject_is_shredded_postgres_tx(tx, &record.bank_id, subject)? {
            return Err(erased_source_err());
        }
    }
    for id in &ids {
        if source_is_purged_postgres(tx, &record.bank_id, id)? {
            return Err(erased_source_err());
        }
    }
    Ok(())
}

/// Whether the content of one stored item is purged. A source can be a unit
/// that an erasure of another subject purges under its row lock alone, so the
/// read takes the row lock to wait for that erasure. The savepoint gives the
/// lock back: an erasure locks its rows in no fixed order, so a write that kept
/// one row while it waits for the next could deadlock with it.
fn source_is_purged_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<bool, AmError> {
    let mut probe = tx.transaction().am("distilled source savepoint pg")?;
    let row = probe
        .query_opt(
            "SELECT COALESCE(content_ciphertext, '') = '' FROM items
             WHERE bank_id = $1 AND id = $2 FOR SHARE",
            &[&bank_id, &item_id],
        )
        .am("distilled source content pg")?;
    probe.rollback().am("distilled source lock release pg")?;
    Ok(row.is_some_and(|row| row.get(0)))
}

#[cfg(test)]
#[path = "distilled_source_guard_tests.rs"]
mod distilled_source_guard_tests;
