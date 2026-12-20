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
//! - The banks that hold the subject's beliefs
//! - Deleting the subject's beliefs and their confidence history
//! - Deleting an erased carrier item's task and failure records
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

/// Every bank holding beliefs of the subject.
pub(crate) fn select_belief_banks(
    tx: &rusqlite::Transaction<'_>,
    subject_id: &str,
) -> Result<Vec<String>, AmError> {
    let mut stmt = tx
        .prepare("SELECT DISTINCT bank_id FROM beliefs WHERE subject_id = ?1 ORDER BY bank_id")
        .am("erase belief banks prepare")?;
    let rows = stmt
        .query_map(params![subject_id], |r| r.get(0))
        .am("erase belief banks query")?;
    rows.collect::<Result<Vec<_>, _>>()
        .am("erase belief banks rows")
}

/// Delete the task and failure records an erased item carries, and name them
/// with the item for the sync purge.
///
/// The record rows keep plaintext metadata (subject, task id, status, evidence
/// reference) beside their sealed bodies, so the rows go. A task's sync copies
/// are named by its `task_id`, which another subject may share in the bank, so
/// that name is used only when no other subject's record carries it; a shared
/// one is matched by the content owner instead (see `SyncErasure`).
pub(crate) fn purge_item_records(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
    sync: &mut SyncErasure,
) -> Result<(), AmError> {
    let tasks = "SELECT DISTINCT task_id FROM task_records t
                 WHERE bank_id = ?1 AND item_id = ?2
                   AND NOT EXISTS (SELECT 1 FROM task_records o
                                   WHERE o.bank_id = t.bank_id AND o.task_id = t.task_id
                                     AND o.subject_id <> t.subject_id)";
    sync.add(
        bank_id,
        KIND_TASK,
        string_column(tx, tasks, bank_id, item_id)?,
    );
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
