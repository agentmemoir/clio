// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for packaging one closed triple edge as a wire
//! mutation.
//!
//! ## Owns
//! - The close an edge sends, and the peer's close it names as the one it copies
//! - Which closed edge did not end its fact, so that nothing is sent for it
//!
//! ## Does not own
//! - The packaging the kinds share (`client_feed_package`)
//! - Keeping a peer's close on the edge it ends (`clio-store`)
//!
//! ## Boundary
//!
//! Changes to how a triple close is named on the wire should normally require
//! changes here. Changes to how a peer's close is applied should not.
//!
//! Keep this module focused on triple mutations.

use super::{content_hash, finish_mutation, mutation_id, wire_receipt};
use crate::client::SyncClientConfig;
use crate::protocol::{ENTITY_KIND_TRIPLE, OP_INVALIDATE, SyncContent, SyncMutation};
use clio_store::is_unreadable_content;
use clio_types::{AmError, TimeAxis, TripleQuery};
use serde_json::Value;

/// Package one closed triple as an `invalidate` mutation that names its carrier
/// item's data subject. An open triple is not an outbound change. An edge that
/// a peer's close ended names that close in `copy_of`, so whoever holds it does not end
/// a later statement of the fact, and a node that has only the copy gives the fact the
/// end of the first close, not the one this edge has. A close of this node's own states
/// its end in `closed_at`, unless that is the time it was recorded. The copy keeps an identity and a subject of its own,
/// so an erasure of the peer's close leaves it.
pub(crate) fn triple_mutation(
    cfg: &SyncClientConfig,
    bank: &str,
    entity_id: &str,
) -> Result<Option<SyncMutation>, AmError> {
    let Some(triple) = cfg.store.get_triple(bank, entity_id)? else {
        return Ok(None);
    };
    let Some(close) = triple
        .tx_until
        .clone()
        .or_else(|| triple.valid_until.clone())
    else {
        return Ok(None);
    };
    let mut plain = serde_json::json!({
        "subject": triple.subject,
        "predicate": triple.predicate,
        "object": triple.object,
        "subject_id": cfg.sync.item_subjects(bank, std::slice::from_ref(&triple.item_id))?.first(),
    });
    if let Some(first) = cfg.sync.peer_close_origin(bank, &triple.id)? {
        plain["copy_of"] = serde_json::json!(first);
    } else if triple.tx_until.is_none() || triple.valid_until.as_ref() != Some(&close) {
        plain["closed_at"] = triple.valid_until.into();
    }
    let content_hash = content_hash(cfg, &plain);
    let m = SyncMutation {
        sync_mutation_id: mutation_id(cfg, &triple.id, &close, OP_INVALIDATE),
        bank: bank.to_owned(),
        entity_kind: ENTITY_KIND_TRIPLE.into(),
        // A triple id is machine-generated, so it travels as it is.
        entity_id: triple.id.clone(),
        op: OP_INVALIDATE.into(),
        transaction_time: close,
        device_id: cfg.device_id.clone(),
        content: SyncContent::Plain(Value::Null),
        content_hash,
        admission_receipt: wire_receipt(cfg, None),
    };
    finish_mutation(cfg, m, &plain, None).map(Some)
}

/// Whether the node still held the fact on another edge when it closed this one, as when
/// the fact is added again. Such a close ends an edge and not the fact, so no peer needs
/// it. A peer's close did end the fact, for that peer.
pub(crate) fn fact_outlives_edge(
    cfg: &SyncClientConfig,
    bank: &str,
    entity_id: &str,
) -> Result<bool, AmError> {
    let Some(triple) = cfg.store.get_triple(bank, entity_id)? else {
        return Ok(false);
    };
    if triple.tx_until.is_none() || cfg.sync.peer_close_origin(bank, entity_id)?.is_some() {
        return Ok(false);
    }
    let held = cfg.store.query_triples(&TripleQuery {
        bank_id: triple.bank_id,
        subject: Some(triple.subject),
        predicate: Some(triple.predicate),
        object: Some(triple.object),
        as_of: triple.tx_until,
        time_axis: TimeAxis::Transaction,
    });
    match held {
        Ok(edges) => Ok(!edges.is_empty()),
        // Another edge this device cannot open does not show that the fact is held.
        Err(err) if is_unreadable_content(&err) => Ok(false),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
#[path = "client_feed_package_triple_tests.rs"]
mod tests;
