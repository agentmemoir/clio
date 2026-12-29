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
use clio_types::AmError;
use serde_json::Value;

/// Package one closed triple as an `invalidate` mutation that names its carrier
/// item's data subject. An open triple is not an outbound change. An edge that
/// a peer's close ended names that close in `copy_of`, so whoever holds it does not end
/// a later statement of the fact. The copy keeps an identity and a subject of its own,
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
    if let Some(end) = clio_store::moved_end(&triple) {
        plain["closed_at"] = end.into();
    }
    if let Some(first) = cfg.sync.peer_close_origin(bank, &triple.id)? {
        plain["copy_of"] = serde_json::json!(first);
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

#[cfg(test)]
#[path = "client_feed_package_triple_tests.rs"]
mod tests;
