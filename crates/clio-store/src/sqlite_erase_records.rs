// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite erasure purge of the subject's
//! belief rows, task and failure records, and association edges, and for
//! naming those records for the sync-copy purge.
//!
//! ## Owns
//! - Deleting the subject's beliefs and their confidence history
//! - Deleting the task and failure records of every purged carrier item
//! - Deleting an erased item's association edges and returning their ids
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

use crate::erase_sync_copies::{KIND_FAILURE, KIND_TASK, SyncErasure};
use crate::migrate::IntoAmError;
use clio_types::AmError;
use rusqlite::params;
use std::collections::BTreeSet;

/// Delete the task and failure records the purged `items` of a bank carry, and
/// name them for the sync purge.
///
/// The record rows keep plaintext metadata (subject, task id, status, evidence
/// reference) beside their sealed bodies, so the rows go. A task's sync copies
/// are named by its `task_id`, which a version on an item that stays may share,
/// so that name is used only when no record of the bank carries it any more; a
/// shared one is matched by the content owner instead (see `SyncErasure`).
pub(crate) fn purge_item_records<'i>(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    items: impl Iterator<Item = &'i String>,
    sync: &mut SyncErasure,
) -> Result<(), AmError> {
    let mut tasks = BTreeSet::new();
    for item_id in items {
        let of_item = "SELECT task_id FROM task_records WHERE bank_id = ?1 AND item_id = ?2";
        tasks.extend(string_column(tx, of_item, bank_id, item_id)?);
        let failures = "SELECT id FROM failure_records WHERE bank_id = ?1 AND item_id = ?2";
        sync.add(
            bank_id,
            KIND_FAILURE,
            string_column(tx, failures, bank_id, item_id)?,
        );
        for table in ["failure_records", "task_records"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE bank_id = ?1 AND item_id = ?2"),
                params![bank_id, item_id],
            )
            .am("erase item records")?;
        }
    }
    for task_id in tasks {
        let kept = "SELECT id FROM task_records WHERE bank_id = ?1 AND task_id = ?2 LIMIT 1";
        if string_column(tx, kept, bank_id, &task_id)?.is_empty() {
            sync.add(bank_id, KIND_TASK, [task_id]);
        }
    }
    Ok(())
}

/// One text column of the rows `sql` selects for `(bank_id, id)`.
fn string_column(
    tx: &rusqlite::Transaction<'_>,
    sql: &str,
    bank_id: &str,
    id: &str,
) -> Result<Vec<String>, AmError> {
    let mut stmt = tx.prepare(sql).am("erase ids prepare")?;
    let rows = stmt
        .query_map(params![bank_id, id], |r| r.get::<_, String>(0))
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
/// `proposition_key` (a keyed digest of the normalized proposition, which the
/// store's key can still match) and its confidence history (evidence
/// references, plaintext) outlive the DEK. Deleting the rows is what makes the
/// erasure complete.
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

#[cfg(test)]
#[path = "sqlite_erase_subject_copies_tests.rs"]
mod sqlite_erase_subject_copies_tests;

#[cfg(test)]
#[path = "sqlite_erase_records_derived_tests.rs"]
mod sqlite_erase_records_derived_tests;
