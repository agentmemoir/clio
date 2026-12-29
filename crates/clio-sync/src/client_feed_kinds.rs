// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading one page of one feed kind and
//! packaging each of its rows for the wire.
//!
//! ## Owns
//! - `feed_page`, the one read of the eight feed kinds, for a page past a
//!   watermark and for one queued record alike
//! - What becomes of a row: sent, passed over, or held (`Packed`)
//!
//! ## Does not own
//! - What the push does with the rows (`client_feed`)
//! - Per-row mutation packaging (`client_feed_package`)
//! - Change-feed SQL (see `clio-store` `SyncStore`)
//!
//! ## Boundary
//!
//! Changes to how a feed row is read and packaged should normally require changes
//! here. Changes to when a cursor advances should not.
//!
//! Keep this module focused on reading and packaging feed rows.

use super::package::{
    assoc_mutation, belief_mutation, changed_belief_mutation, fact_outlives_edge, failure_mutation,
    item_mutation, persona_pref_mutation, persona_stable_mutation, task_mutation, triple_mutation,
};
use crate::apply::{apply_freshness::unplaceable_stamp_value, record_refusal};
use crate::client::SyncClientConfig;
use crate::clock::now_utc;
use crate::protocol::{REASON_MALFORMED_STAMP as MALFORMED, SyncMutation};
use clio_store::{FeedRecord, SyncFeedRow, is_unreadable_content};
use clio_types::{AmError, ErrorCode, MemoryItem};

/// What becomes of one feed row.
pub(crate) enum Packed {
    /// It goes out.
    Send(Box<SyncMutation>),
    /// An erasure left nothing to send, or the change concerns this node alone.
    Nothing,
    /// It cannot be sent yet.
    Hold,
    /// This device cannot open its content, for example an item from the ciphertext
    /// bundle of another device.
    Unopened,
}

/// One row of a feed page.
pub(crate) struct FeedRow {
    /// The id the feed orders by. For a task it is the version record id, because
    /// several versions share one task id.
    pub(crate) id: String,
    /// The stamp the feed orders by, in the text of the store.
    pub(crate) stamp: String,
    /// What the settlement compares (`SyncFeedRow::change_mark`).
    pub(crate) mark: String,
    pub(crate) packed: Packed,
}

/// Read and package up to `limit` rows of `kind` past `since`. `changed` tells
/// whether a record was queued because it changed without a new stamp.
///
/// # Errors
/// Storage or seal failures.
pub(crate) fn feed_page(
    cfg: &SyncClientConfig,
    bank: &str,
    kind: &str,
    since: &str,
    limit: usize,
    changed: impl Fn(&str) -> bool,
) -> Result<Vec<FeedRow>, AmError> {
    let row = |id: &str, stamp: &str, packed| {
        Ok(FeedRow {
            id: id.to_owned(),
            stamp: stamp.to_owned(),
            mark: stamp.to_owned(),
            packed: outcome(cfg, bank, kind, packed)?,
        })
    };
    let feed = cfg.sync.as_ref();
    match kind {
        "item" => {
            let rows = feed.feed_items(bank, since, limit)?;
            rows.iter().map(|row| item_row(cfg, bank, row)).collect()
        }
        "assoc_edge" => {
            let rows = feed.feed_assoc(bank, since, limit)?;
            let pack = |r: &SyncFeedRow| {
                let edge = cfg.store.get_assoc_edge(bank, &r.entity_id)?;
                edge.map(|edge| assoc_mutation(cfg, bank, &edge))
                    .transpose()
            };
            rows.iter()
                .map(|r| row(&r.entity_id, &r.transaction_time, pack(r)))
                .collect()
        }
        "triple" => {
            let rows = feed.feed_triples(bank, since, limit)?;
            let pack = |r: &SyncFeedRow| triple_mutation(cfg, bank, &r.entity_id);
            rows.iter()
                .map(|r| {
                    let mut entry = row(&r.entity_id, &r.transaction_time, pack(r))?;
                    if matches!(entry.packed, Packed::Send(_))
                        && fact_outlives_edge(cfg, bank, &r.entity_id)?
                    {
                        entry.packed = Packed::Nothing;
                    }
                    Ok(entry)
                })
                .collect()
        }
        "persona_stable" => {
            let rows = feed.feed_persona_stable(bank, since, limit)?;
            record_rows(&rows, |at, entry| {
                let packed = persona_stable_mutation(cfg, bank, at, entry);
                row(&entry.key, at, packed.map(Some))
            })
        }
        "persona_preference" => {
            let rows = feed.feed_persona_preferences(bank, since, limit)?;
            record_rows(&rows, |at, pref| {
                let packed = persona_pref_mutation(cfg, bank, at, pref);
                row(&pref.key, at, packed.map(Some))
            })
        }
        "belief" => {
            let rows = feed.feed_beliefs(bank, since, limit)?;
            record_rows(&rows, |at, belief| {
                let packed = if changed(&belief.id) {
                    changed_belief_mutation(cfg, bank, at, belief)
                } else {
                    belief_mutation(cfg, bank, at, belief)
                };
                row(&belief.id, at, packed.map(Some))
            })
        }
        "task" => {
            let rows = feed.feed_tasks(bank, since, limit)?;
            rows.iter()
                .map(|(at, task)| {
                    let packed = carrier(cfg, bank, &task.item_id, |item| {
                        task_mutation(cfg, bank, at, task, item)
                    });
                    row(&task.id, at, packed)
                })
                .collect()
        }
        "failure" => {
            let rows = feed.feed_failures(bank, since, limit)?;
            rows.iter()
                .map(|(at, failure)| {
                    let packed = carrier(cfg, bank, &failure.item_id, |item| {
                        failure_mutation(cfg, bank, at, failure, item)
                    });
                    row(&failure.id, at, packed)
                })
                .collect()
        }
        _ => Ok(Vec::new()),
    }
}

/// Package each row of a record feed. A row the store cannot open has nothing to
/// package.
fn record_rows<T>(
    rows: &[(String, FeedRecord<T>)],
    pack: impl Fn(&str, &T) -> Result<FeedRow, AmError>,
) -> Result<Vec<FeedRow>, AmError> {
    rows.iter()
        .map(|(at, record)| match record {
            Ok(record) => pack(at, record),
            Err(id) => Ok(FeedRow {
                id: id.clone(),
                stamp: at.clone(),
                mark: at.clone(),
                packed: Packed::Unopened,
            }),
        })
        .collect()
}

/// Package one item row. A missing local item is held, never jumped over.
fn item_row(cfg: &SyncClientConfig, bank: &str, row: &SyncFeedRow) -> Result<FeedRow, AmError> {
    let packed = cfg
        .store
        .get_memory_item(bank, &row.entity_id)
        .and_then(|item| {
            item.map(|item| item_mutation(cfg, &item, row.op.as_str()))
                .transpose()
        });
    let packed = match packed {
        Err(err) if err.code != ErrorCode::ErasedSubject && is_unreadable_content(&err) => {
            Packed::Unopened
        }
        packed => outcome(cfg, bank, "item", packed)?,
    };
    Ok(FeedRow {
        id: row.entity_id.clone(),
        stamp: row.transaction_time.clone(),
        mark: row.change_mark.clone(),
        packed,
    })
}

/// What becomes of a row, given its packaging result: a row without a mutation, and
/// a row whose writer stamp cannot be placed, are held instead of failing the push.
///
/// Only that one refusal is contained; a storage or seal failure still fails
/// the push. It is reported once through `record_refusal`, so the row holds
/// with an operator-visible record rather than disappearing. The
/// record names the kind alone: no erasure reaches it, and an edge id or a
/// persona key is text a caller chose. A row
/// whose key an erasure destroyed has nothing left to send.
fn outcome(
    cfg: &SyncClientConfig,
    bank: &str,
    kind: &str,
    result: Result<Option<SyncMutation>, AmError>,
) -> Result<Packed, AmError> {
    let err = match result {
        Ok(Some(mutation)) => return Ok(Packed::Send(Box::new(mutation))),
        Ok(None) => return Ok(Packed::Hold),
        Err(err) if err.code == ErrorCode::ErasedSubject => return Ok(Packed::Nothing),
        Err(err) => err,
    };
    let Some(stamp) = unplaceable_stamp_value(&err).map(str::to_owned) else {
        return Err(err);
    };
    record_refusal(
        cfg.sync.as_ref(),
        bank,
        &format!("(an unsent {kind} row)"),
        &stamp,
        &now_utc(),
        MALFORMED,
    )?;
    Ok(Packed::Hold)
}

/// Package a record with its carrier item, or `None` when the item is missing: the
/// carrier travels on the item feed, and its structured row is only sent once the
/// item exists.
fn carrier(
    cfg: &SyncClientConfig,
    bank: &str,
    item_id: &str,
    package: impl FnOnce(&MemoryItem) -> Result<SyncMutation, AmError>,
) -> Result<Option<SyncMutation>, AmError> {
    cfg.store
        .get_memory_item(bank, item_id)?
        .map(|item| package(&item))
        .transpose()
}

#[cfg(test)]
#[path = "client_feed_kinds_tests.rs"]
mod client_feed_kinds_tests;
