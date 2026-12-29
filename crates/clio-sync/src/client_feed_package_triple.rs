// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for packaging one closed triple edge as a wire
//! mutation.
//!
//! ## Owns
//! - Which close an edge sends, under what identity: the peer's close that ended
//!   it, or its own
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
use clio_types::{AmError, CloseOrigin};
use serde_json::Value;

/// Package one closed triple as an `invalidate` mutation that names its carrier
/// item's data subject. An open triple is not an outbound change. An edge a peer's
/// close ended sends that close again, under the identity it came with, so whoever
/// holds it drops the copy instead of ending a later statement of the fact.
pub(crate) fn triple_mutation(
    cfg: &SyncClientConfig,
    bank: &str,
    entity_id: &str,
) -> Result<Option<SyncMutation>, AmError> {
    let Some(triple) = cfg.store.get_triple(bank, entity_id)? else {
        return Ok(None);
    };
    let Some(end) = triple.tx_until.as_deref().or(triple.valid_until.as_deref()) else {
        return Ok(None);
    };
    let close = match cfg.sync.peer_close_origin(bank, &triple.id)? {
        Some(peer) => peer,
        None => CloseOrigin {
            mutation: mutation_id(cfg, &triple.id, end, OP_INVALIDATE),
            edge: triple.id.clone(),
            at: end.to_owned(),
            stated: clio_store::moved_end(&triple).map(str::to_owned),
        },
    };
    let mut plain = serde_json::json!({
        "subject": triple.subject,
        "predicate": triple.predicate,
        "object": triple.object,
        "subject_id": cfg.sync.item_subjects(bank, std::slice::from_ref(&triple.item_id))?.first(),
    });
    if let Some(stated) = close.stated {
        plain["closed_at"] = stated.into();
    }
    let content_hash = content_hash(cfg, &plain);
    let m = SyncMutation {
        sync_mutation_id: close.mutation,
        bank: bank.to_owned(),
        entity_kind: ENTITY_KIND_TRIPLE.into(),
        // A triple id is machine-generated, so it travels as it is.
        entity_id: close.edge,
        op: OP_INVALIDATE.into(),
        transaction_time: close.at,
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
