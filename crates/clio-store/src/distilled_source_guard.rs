// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tie between a distilled unit and the
//! items it quotes, its hub and its sources, so that no erasure of one of them
//! leaves its text readable under the unit's own subject.
//!
//! ## Owns
//! - The erased-source check of a unit commit and a unit revision, on both
//!   backends
//! - The edges those writes store
//! - The lock that keeps a Postgres unit write and an erasure in one bank apart
//!
//! ## Does not own
//! - The write itself (`sqlite_distilled_unit`, `postgres_distilled_unit`)
//! - The erased marker of a bank and subject (`subject_slot`,
//!   `postgres_subject_slot`)
//! - The units an erasure finds (`distilled_referrers`) and their purge
//!   (`sqlite_erase_purge`, `postgres_erase`)
//!
//! ## Boundary
//!
//! Changes to which stored items can stop a unit write, or to how it names them,
//! should normally require changes here. Changes to the unit's item and record
//! should not.
//!
//! Keep this module focused on the sources of a unit write.

use crate::assoc::explicit_id;
use crate::distilled_unit::{DistilledUnitRecord, HUB_DISTILL_EDGE_RELATIONSHIP};
use crate::migrate::{IntoAmError, now_iso};
use crate::model::{AssocEdgeRecord, AssocKind};
use crate::postgres_assoc::endpoint_subjects;
use crate::postgres_subject_slot::{lock_subject_writes_tx, subject_is_shredded_postgres_tx};
use crate::subject_slot::subject_is_shredded_sqlite;
use clio_types::{AmError, ErrorCode};
use rusqlite::OptionalExtension;
use std::collections::BTreeSet;

/// Advisory-lock label of the unit writes of one bank: shared by the writes,
/// exclusive for an erasure.
const UNIT_WRITE_LOCK: &str = "distilled-unit";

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

/// The edges from the unit's current revision to its hub and its sources.
fn source_edges(record: &DistilledUnitRecord) -> Vec<AssocEdgeRecord> {
    let unit = record.current_revision_item_id();
    let stamp = now_iso();
    let mut sources = record.claim_ids();
    sources.remove(&unit);
    sources
        .into_iter()
        .map(|source| AssocEdgeRecord {
            id: explicit_id(
                &record.bank_id,
                &unit,
                &source,
                HUB_DISTILL_EDGE_RELATIONSHIP,
            ),
            bank_id: record.bank_id.clone(),
            source_id: unit.clone(),
            assoc_kind: AssocKind::Explicit,
            relationship: Some(HUB_DISTILL_EDGE_RELATIONSHIP.to_owned()),
            weight: if source == record.hub_id { 1.0 } else { 0.5 },
            target_id: source,
            last_updated_at: stamp.clone(),
        })
        .collect()
}

/// Store the edges of the unit `record` describes, inside the transaction that
/// stores the unit, or refuse the write when an item it was built from is erased.
/// An item with no row is allowed: an erasure keeps the row and only purges it.
/// The transaction holds the write lock of the database, so no erasure runs
/// between this check and the commit.
///
/// # Errors
/// [`ErrorCode::ErasedSubject`] for an erased or purged item, or storage
/// failures.
pub(crate) fn cite_sources_sqlite(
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
    for edge in source_edges(record) {
        crate::sqlite_assoc::put_assoc_edge_tx(tx, &edge)?;
    }
    Ok(())
}

/// [`cite_sources_sqlite`] on Postgres. The write holds two kinds of lock to its
/// commit. The write lock of `unit_subject` and of every subject it checks makes
/// an erasure of one of them wait. The lock of the bank does so for an erasure of
/// any other subject, which can purge a source that is itself a unit.
///
/// # Errors
/// [`ErrorCode::ErasedSubject`] for an erased or purged item, or storage
/// failures.
pub(crate) fn cite_sources_postgres(
    tx: &mut postgres::Transaction<'_>,
    record: &DistilledUnitRecord,
    unit_subject: &str,
) -> Result<(), AmError> {
    let ids = read_ids(record);
    let named: Vec<&str> = ids.iter().map(String::as_str).collect();
    // The subject of a stored item never changes, so this read can name the
    // locks before they are held.
    let subjects = endpoint_subjects(tx, &named)?;
    let mut locks: Vec<&str> = subjects.iter().map(String::as_str).collect();
    locks.push(unit_subject);
    lock_subject_writes_tx(tx, locks)?;
    share_unit_writes(tx, &record.bank_id)?;
    let rows = tx
        .query(
            "SELECT DISTINCT subject_id, COALESCE(content_ciphertext, '') = '' FROM items
             WHERE bank_id = $1 AND id = ANY($2)",
            &[&record.bank_id, &ids],
        )
        .am("distilled source lookup pg")?;
    for row in rows {
        let (subject, purged): SourceRow = (row.get(0), row.get(1));
        let erased = match subject {
            Some(subject) => subject_is_shredded_postgres_tx(tx, &record.bank_id, &subject)?,
            None => false,
        };
        if purged || erased {
            return Err(erased_source_err());
        }
    }
    for edge in source_edges(record) {
        crate::postgres_assoc::put_assoc_edge_tx(tx, &edge)?;
    }
    Ok(())
}

/// Make an erasure of any subject in `bank_id` wait for the commit of `tx`, which
/// adds an item built from another one. An erasure asks for the bank after it holds
/// its subject and before it locks a row, so the caller does too.
///
/// # Errors
/// Storage failures.
pub(crate) fn share_unit_writes(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
) -> Result<(), AmError> {
    tx.execute(
        "SELECT pg_advisory_xact_lock_shared(hashtext($1 || ':' || $2))",
        &[&UNIT_WRITE_LOCK, &bank_id],
    )
    .am("distilled unit bank lock pg")?;
    Ok(())
}

/// Keep unit writes out of `banks` until the erasure in `tx` commits. Taken
/// before the erasure looks for the units it purges: it sees each unit that was
/// being written, and a later write sees what the erasure purged. The banks are
/// locked in byte order, so two erasures never wait for each other in a circle.
///
/// # Errors
/// Storage failures.
pub(crate) fn lock_unit_writes(
    tx: &mut postgres::Transaction<'_>,
    banks: &BTreeSet<&str>,
) -> Result<(), AmError> {
    for bank in banks {
        tx.execute(
            "SELECT pg_advisory_xact_lock(hashtext($1 || ':' || $2))",
            &[&UNIT_WRITE_LOCK, bank],
        )
        .am("erase distilled unit bank lock")?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "distilled_source_guard_tests.rs"]
mod distilled_source_guard_tests;
