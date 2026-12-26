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
//! - The reads that name the hub-distilled referrers, and their purge
//!
//! ## Does not own
//! - The SPO triple-row purge and its sync-derived copies
//!   (`postgres_erase::triple_purge`)
//!
//! ## Does not own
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
use crate::distilled_referrers::UnitLinks;
use crate::distilled_unit::HUB_DISTILL_EDGE_RELATIONSHIP;
use crate::erase_sync_copies::{
    KIND_ASSOC, KIND_BELIEF, KIND_FAILURE, KIND_ITEM, KIND_TASK, KIND_TRIPLE, SyncErasure,
};
use crate::migrate::IntoAmError;
use crate::postgres_distilled_unit::list_tx;
use crate::postgres_erase::triple_purge::purge_item_triples;
use clio_types::AmError;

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
    let derived = distilled_referrers(tx, bank_id, &erased_ids)?;
    let mut out = BankPurge {
        derived_items: derived.clone(),
        ..BankPurge::default()
    };
    sync.add(
        bank_id,
        KIND_ITEM,
        erased_ids.iter().chain(&derived).cloned(),
    );
    for item_id in &erased_ids {
        purge_item_records(tx, bank_id, item_id, sync)?;
    }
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
        out.memtree += purge_memtree(tx, bank_id, &row.item_id)?;
        let purged = purge_item_triples(tx, bank_id, &row.item_id)?;
        out.triples += purged.rows;
        sync.add(bank_id, KIND_TRIPLE, purged.ids);
    }
    for item_id in &derived {
        let (v, e, m, t) = purge_derived_item(tx, bank_id, item_id)?;
        out.vectors += v;
        out.edges += e.len();
        sync.add(bank_id, KIND_ASSOC, e);
        out.memtree += m;
        out.triples += t.rows;
        sync.add(bank_id, KIND_TRIPLE, t.ids);
    }
    let subject_id = sync.subject_id.clone();
    let beliefs = purge_beliefs(tx, bank_id, &subject_id)?;
    sync.add(bank_id, KIND_BELIEF, beliefs);
    Ok(out)
}

/// Delete the task and failure records an erased item carries, and name them
/// with the item for the sync purge. See
/// `crate::sqlite_erase_records::purge_item_records` for why a task id another
/// subject shares is not used as a name.
fn purge_item_records(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
    sync: &mut SyncErasure,
) -> Result<(), AmError> {
    let tasks = string_column(
        tx,
        "SELECT DISTINCT task_id FROM task_records t
         WHERE bank_id = $1 AND item_id = $2
           AND NOT EXISTS (SELECT 1 FROM task_records o
                           WHERE o.bank_id = t.bank_id AND o.task_id = t.task_id
                             AND o.subject_id <> t.subject_id)",
        bank_id,
        item_id,
    )?;
    sync.add(bank_id, KIND_TASK, tasks);
    let failures = string_column(
        tx,
        "DELETE FROM failure_records WHERE bank_id = $1 AND item_id = $2 RETURNING id",
        bank_id,
        item_id,
    )?;
    sync.add(bank_id, KIND_FAILURE, failures);
    tx.execute(
        "DELETE FROM task_records WHERE bank_id = $1 AND item_id = $2",
        &[&bank_id, &item_id],
    )
    .am("erase task records")?;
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

/// Delete the subject's MemTree leaf nodes and dirty their ancestor chain.
fn purge_memtree(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<usize, AmError> {
    let Some(row) = tx
        .query_opt(
            "SELECT id, parent_id FROM memtree_nodes WHERE bank_id = $1 AND item_id = $2",
            &[&bank_id, &item_id],
        )
        .am("erase memtree leaf")?
    else {
        return Ok(0);
    };
    let node_id: String = row.get(0);
    let mut parent: Option<String> = row.get(1);
    tx.execute("DELETE FROM memtree_nodes WHERE id = $1", &[&node_id])
        .am("erase memtree delete")?;
    let mut purged = 1usize;
    let mut hops = 0usize;
    while let Some(pid) = parent.take() {
        hops += 1;
        if hops > 64 {
            break;
        }
        let updated = tx
            .execute(
                "UPDATE memtree_nodes SET dirty = 1, summary_gist = NULL,
                        generation = generation + 1
                 WHERE id = $1 AND bank_id = $2",
                &[&pid, &bank_id],
            )
            .am("erase memtree dirty")?;
        if updated == 0 {
            break;
        }
        purged += updated.try_into().unwrap_or(0usize);
        parent = tx
            .query_opt("SELECT parent_id FROM memtree_nodes WHERE id = $1", &[&pid])
            .am("erase memtree parent")?
            .and_then(|r| r.get::<_, Option<String>>(0));
    }
    Ok(purged)
}

/// The hub-distilled items built from an erased item, see
/// [`UnitLinks::built_from`]. Every unit found is purged: Clio keeps no retention
/// path for an affirmatively anonymized derivative.
fn distilled_referrers(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_ids: &[String],
) -> Result<Vec<String>, AmError> {
    let mut pairs = |sql: &str, matched: &str| {
        let rows = tx
            .query(sql, &[&bank_id, &matched])
            .am("erase derived query")?;
        Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
    };
    let edges = pairs(
        "SELECT source_id, target_id FROM assoc_edges WHERE bank_id = $1 AND relationship = $2",
        HUB_DISTILL_EDGE_RELATIONSHIP,
    )?;
    let removed = pairs(
        "SELECT item_id, detail_json FROM audit_events
         WHERE bank_id = $1 AND operation = $2
           AND item_id IN (SELECT item_id FROM distilled_units WHERE bank_id = $1)",
        "hub_distill_source_removed",
    )?;
    let links = UnitLinks {
        edges,
        records: list_tx(tx, bank_id)?,
        removed,
    };
    Ok(links.built_from(item_ids))
}

/// Purge a derived item's index rows, its SPO triple rows, and its sealed content.
fn purge_derived_item(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<(usize, Vec<String>, usize, PurgedTriples), AmError> {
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
    let memtree = purge_memtree(tx, bank_id, item_id)?;
    let triples = purge_item_triples(tx, bank_id, item_id)?;
    Ok((vectors, edges, memtree, triples))
}

#[cfg(test)]
#[path = "postgres_erase_records_tests.rs"]
mod postgres_erase_records_tests;
