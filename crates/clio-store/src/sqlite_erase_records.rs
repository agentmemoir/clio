// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite erasure purge of the subject's
//! belief rows and association edges, and for the record-id lookups that name
//! an erased record's sync copies.
//!
//! ## Owns
//! - Deleting the subject's beliefs and their confidence history
//! - Deleting an erased item's association edges and returning their ids
//! - The task and failure record id lookups for an erased carrier item
//!
//! ## Does not own
//! - The per-bank purge orchestration (`sqlite_erase_purge`)
//! - The sync-copy purge (`sqlite_erase_triples`, `erase_sync_copies`)
//! - Postgres parity (see `postgres_erase::derived_purge`)
//!
//! ## Boundary
//!
//! Changes to which belief or edge rows the erasure deletes should normally
//! require changes here.

use crate::erase_sync_copies::{KIND_FAILURE, KIND_ITEM, KIND_TASK, SyncErasure};
use crate::migrate::IntoAmError;
use clio_types::AmError;
use rusqlite::params;

/// Name one erased item for the sync purge: the item itself, plus the task and
/// failure records it carries (their sync copies carry the item).
pub(crate) fn add_erased_item(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
    sync: &mut SyncErasure,
) -> Result<(), AmError> {
    sync.add(KIND_ITEM, [item_id.to_owned()]);
    let tasks = "SELECT task_id FROM task_records WHERE bank_id = ?1 AND item_id = ?2";
    sync.add(KIND_TASK, string_column(tx, tasks, bank_id, item_id)?);
    let failures = "SELECT id FROM failure_records WHERE bank_id = ?1 AND item_id = ?2";
    sync.add(KIND_FAILURE, string_column(tx, failures, bank_id, item_id)?);
    Ok(())
}

/// One text column of the rows `sql` selects for `(bank_id, item_id)`.
fn string_column(
    tx: &rusqlite::Transaction<'_>,
    sql: &str,
    bank_id: &str,
    item_id: &str,
) -> Result<Vec<String>, AmError> {
    let mut stmt = tx.prepare(sql).am("erase ids prepare")?;
    let rows = stmt
        .query_map(params![bank_id, item_id], |r| r.get::<_, String>(0))
        .am("erase ids query")?;
    rows.collect::<Result<Vec<_>, _>>().am("erase ids rows")
}

/// Delete the association edges touching one item; returns their ids.
pub(crate) fn delete_item_edges(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<Vec<String>, AmError> {
    let ids = string_column(
        tx,
        "SELECT id FROM assoc_edges WHERE bank_id = ?1 AND (source_id = ?2 OR target_id = ?2)",
        bank_id,
        item_id,
    )?;
    tx.execute(
        "DELETE FROM assoc_edges WHERE bank_id = ?1 AND (source_id = ?2 OR target_id = ?2)",
        params![bank_id, item_id],
    )
    .am("erase assoc")?;
    Ok(ids)
}

/// Delete the subject's beliefs in one bank and their confidence history;
/// returns the deleted belief ids.
///
/// A belief's proposition is sealed under the subject DEK, but its
/// `proposition_key` (the normalized proposition) and its confidence history
/// (evidence references) are plaintext, so shredding the DEK leaves them
/// readable. Deleting the rows is what makes the erasure complete.
pub(crate) fn purge_beliefs(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<Vec<String>, AmError> {
    let ids = string_column(
        tx,
        "SELECT id FROM beliefs WHERE bank_id = ?1 AND subject_id = ?2 ORDER BY id",
        bank_id,
        subject_id,
    )?;
    for id in &ids {
        tx.execute(
            "DELETE FROM belief_confidence_entries WHERE belief_id = ?1",
            params![id],
        )
        .am("erase belief history")?;
    }
    tx.execute(
        "DELETE FROM beliefs WHERE bank_id = ?1 AND subject_id = ?2",
        params![bank_id, subject_id],
    )
    .am("erase beliefs")?;
    Ok(ids)
}
