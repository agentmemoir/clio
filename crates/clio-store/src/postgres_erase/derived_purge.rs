// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres erasure transaction's
//! derived-row purge SQL: item selection plus deletion of vectors,
//! tsvector, index-outbox rows, association edges, and MemTree nodes per bank.
//!
//! ## Owns
//! - Postgres item selection for erasure
//! - The Postgres derived-row purge (vectors, tsvector, assoc edges, MemTree)
//! - The purge of the items built from an erased one
//!
//! ## Does not own
//! - The SPO triple-row purge and its sync-derived copies
//!   (`postgres_erase::triple_purge`)
//! - The reads that name those items (`distilled_referrer_rows`)
//! - The erasure transaction orchestration and tombstone writes (`postgres_erase`)
//! - The persona-context purge (`postgres_erase::persona_purge`)
//! - SQLite parity (see `sqlite_erase_purge`)
//!
//! ## Boundary
//!
//! Changes to which derived rows the erasure deletes should normally require
//! changes here. Changes to transaction ordering should require `postgres_erase`.
//!
//! Keep this module focused on the Postgres erasure purge SQL.

use crate::compliance_store::{BankPurge, EraseRow, PurgedTriples};
use crate::distilled_referrer_rows::distilled_referrers_postgres;
use crate::erase_sync_copies::{
    KIND_ASSOC, KIND_BELIEF, KIND_FAILURE, KIND_ITEM, KIND_TASK, KIND_TRIPLE, SyncErasure,
};
use crate::migrate::IntoAmError;
use crate::postgres_erase::triple_purge::purge_item_triples;
use clio_types::AmError;
use std::collections::BTreeSet;

/// Item rows (metadata only) for one subject in one bank.
pub(crate) fn select_items(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<Vec<EraseRow>, AmError> {
    let rows = tx
        .query(
            "SELECT id, category FROM items
             WHERE bank_id = $1 AND subject_id = $2 ORDER BY id",
            &[&bank_id, &subject_id],
        )
        .am("erase items")?;
    Ok(rows
        .iter()
        .map(|r| EraseRow {
            item_id: r.get(0),
            category: r.get(1),
        })
        .collect())
}

/// Purge one bank's index rows for the subject's items and their distilled
/// referrers, their task and failure records, and the subject's beliefs, and
/// name every purged record in `sync` for the sync-copy purge.
pub(crate) fn purge_bank(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    items: &[EraseRow],
    sync: &mut SyncErasure,
) -> Result<BankPurge, AmError> {
    let erased_ids: Vec<String> = items.iter().map(|r| r.item_id.clone()).collect();
    let derived = distilled_referrers_postgres(tx, bank_id, &erased_ids)?;
    let mut out = BankPurge {
        derived_items: derived.clone(),
        ..BankPurge::default()
    };
    sync.add(
        bank_id,
        KIND_ITEM,
        erased_ids.iter().chain(&derived).cloned(),
    );
    purge_item_records(tx, bank_id, erased_ids.iter().chain(&derived), sync)?;
    for row in items {
        // The item row is locked before its index row, as in an item update.
        tx.execute(
            "UPDATE items SET content_tsv = NULL WHERE id = $1 AND bank_id = $2",
            &[&row.item_id, &bank_id],
        )
        .am("erase tsv")?;
        out.vectors += tx
            .execute(
                "DELETE FROM item_embeddings WHERE item_id = $1 AND bank_id = $2",
                &[&row.item_id, &bank_id],
            )
            .am("erase vector")?
            .try_into()
            .unwrap_or(0usize);
        tx.execute(
            "DELETE FROM index_pending WHERE item_id = $1 AND bank_id = $2",
            &[&row.item_id, &bank_id],
        )
        .am("erase outbox")?;
        let edges = delete_item_edges(tx, bank_id, &row.item_id)?;
        out.edges += edges.len();
        sync.add(bank_id, KIND_ASSOC, edges);
        let purged = purge_item_triples(tx, bank_id, &row.item_id)?;
        out.triples += purged.rows;
        sync.add(bank_id, KIND_TRIPLE, purged.ids);
    }
    for item_id in &derived {
        let (v, e, t) = purge_derived_item(tx, bank_id, item_id)?;
        out.vectors += v;
        out.edges += e.len();
        sync.add(bank_id, KIND_ASSOC, e);
        out.triples += t.rows;
        sync.add(bank_id, KIND_TRIPLE, t.ids);
    }
    let cleared: Vec<&String> = erased_ids.iter().chain(&derived).collect();
    out.memtree = crate::memtree_erasures::purge_postgres(tx, bank_id, &cleared)?;
    let subject_id = sync.subject_id.clone();
    let beliefs = purge_beliefs(tx, bank_id, &subject_id)?;
    sync.add(bank_id, KIND_BELIEF, beliefs);
    Ok(out)
}

/// Delete the task and failure records the purged `items` of a bank carry, and
/// name them for the sync purge. See
/// `crate::sqlite_erase_records::purge_item_records` for why a task id that a
/// version on another item shares is not used as a name.
fn purge_item_records<'i>(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    items: impl Iterator<Item = &'i String>,
    sync: &mut SyncErasure,
) -> Result<(), AmError> {
    let mut tasks = BTreeSet::new();
    for item_id in items {
        let failures = string_column(
            tx,
            "DELETE FROM failure_records WHERE bank_id = $1 AND item_id = $2 RETURNING id",
            bank_id,
            item_id,
        )?;
        sync.add(bank_id, KIND_FAILURE, failures);
        tasks.extend(string_column(
            tx,
            "DELETE FROM task_records WHERE bank_id = $1 AND item_id = $2 RETURNING task_id",
            bank_id,
            item_id,
        )?);
    }
    for task_id in tasks {
        let kept = "SELECT id FROM task_records WHERE bank_id = $1 AND task_id = $2 LIMIT 1";
        if string_column(tx, kept, bank_id, &task_id)?.is_empty() {
            sync.add(bank_id, KIND_TASK, [task_id]);
        }
    }
    Ok(())
}

/// One text column of the rows `sql` selects for `($1, $2)`.
fn string_column(
    tx: &mut postgres::Transaction<'_>,
    sql: &str,
    first: &str,
    second: &str,
) -> Result<Vec<String>, AmError> {
    let rows = tx.query(sql, &[&first, &second]).am("erase ids")?;
    Ok(rows.iter().map(|r| r.get(0)).collect())
}

/// Delete the association edges touching one item; returns their ids.
fn delete_item_edges(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<Vec<String>, AmError> {
    string_column(
        tx,
        "DELETE FROM assoc_edges WHERE bank_id = $1 AND (source_id = $2 OR target_id = $2)
         RETURNING id",
        bank_id,
        item_id,
    )
}

/// Delete the subject's beliefs in one bank and their confidence history;
/// returns the deleted belief ids. The `proposition_key` (a keyed digest the
/// store's key can still match) and the plaintext confidence history outlive
/// the DEK, so shredding it alone does not erase them.
fn purge_beliefs(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<Vec<String>, AmError> {
    let ids = string_column(
        tx,
        "SELECT id FROM beliefs WHERE bank_id = $1 AND subject_id = $2 ORDER BY id FOR UPDATE",
        bank_id,
        subject_id,
    )?;
    tx.execute(
        "DELETE FROM belief_confidence_entries WHERE belief_id = ANY($1)",
        &[&ids],
    )
    .am("erase belief history")?;
    tx.execute(
        "DELETE FROM beliefs WHERE bank_id = $1 AND subject_id = $2",
        &[&bank_id, &subject_id],
    )
    .am("erase beliefs")?;
    Ok(ids)
}

/// Purge a derived item's index rows, its SPO triple rows, and its sealed content.
fn purge_derived_item(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<(usize, Vec<String>, PurgedTriples), AmError> {
    // The item row is locked before its index row, as in an item update.
    tx.execute(
        "UPDATE items SET content_tsv = NULL, content_ciphertext = NULL
         WHERE id = $1 AND bank_id = $2",
        &[&item_id, &bank_id],
    )
    .am("erase derived content")?;
    let vectors: usize = tx
        .execute(
            "DELETE FROM item_embeddings WHERE item_id = $1 AND bank_id = $2",
            &[&item_id, &bank_id],
        )
        .am("erase derived vector")?
        .try_into()
        .unwrap_or(0usize);
    tx.execute(
        "DELETE FROM index_pending WHERE item_id = $1 AND bank_id = $2",
        &[&item_id, &bank_id],
    )
    .am("erase derived outbox")?;
    let edges = delete_item_edges(tx, bank_id, item_id)?;
    let triples = purge_item_triples(tx, bank_id, item_id)?;
    Ok((vectors, edges, triples))
}

#[cfg(test)]
#[path = "postgres_erase_records_tests.rs"]
mod postgres_erase_records_tests;
