// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the assoc-edge and triple apply effects: the
//! edge upsert and reinforce, the edge prune, and the triple invalidate.
//!
//! ## Owns
//! - The assoc edge effect, including its referential-target check and its
//!   last-writer-wins comparison
//! - The triple invalidate effect
//!
//! ## Does not own
//! - The apply order these effects run in (see `apply`)
//! - The item, record, and history effects (see `apply_items`,
//!   `apply_records`, `apply_history`)
//! - Quarantine policy and reason codes (see `apply_dead_letter`)
//!
//! ## Boundary
//!
//! Changes to edge or triple apply behavior should normally require changes
//! here. Changes to the apply order should not require changes here.
//!
//! Keep this module focused on the edge and triple effects.

use super::{ApplyEngine, ApplyOutcome, dead_letter, lww_loser, malformed_payload_stamp};
use crate::apply::apply_freshness::writer_stamp_epoch;
use crate::protocol::{SyncContent, SyncMutation};
use clio_store::AssocEdgeRecord;
use clio_types::{AmError, CloseOrigin, ErrorCode, PeerClose, TimeAxis, TripleQuery};
use serde::Deserialize as _;

pub(super) fn apply_assoc(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
    prune: bool,
) -> Result<ApplyOutcome, AmError> {
    let SyncContent::Plain(v) = &m.content else {
        return Ok(ApplyOutcome::Applied);
    };
    let edge: AssocEdgeRecord = match serde_json::from_value(v.clone()) {
        Ok(edge) => edge,
        Err(e) => {
            return crate::apply_history::reject(engine, m, envelope_json, "bad assoc content", &e);
        }
    };
    if edge.bank_id != m.bank {
        return dead_letter(
            engine,
            m,
            envelope_json,
            &AmError::new(
                ErrorCode::Forbidden,
                "mutation bank does not match edge bank",
            ),
        );
    }
    // Referential targets: both endpoints must exist locally (matrix: validate
    // referential targets). Erased endpoints regenerate via erase hooks.
    for endpoint in [&edge.source_id, &edge.target_id] {
        if engine.store.get_item_identity(&m.bank, endpoint)?.is_none() {
            return dead_letter(
                engine,
                m,
                envelope_json,
                &AmError::new(ErrorCode::NotFound, "assoc endpoint missing locally"),
            );
        }
    }
    if prune {
        engine.store.delete_assoc_edge(&m.bank, &m.entity_id)?;
        return Ok(ApplyOutcome::Applied);
    }
    if writer_stamp_epoch(&edge.last_updated_at).is_none() {
        return malformed_payload_stamp(
            engine,
            m,
            envelope_json,
            "assoc edge last_updated_at",
            &edge.last_updated_at,
        );
    }
    if let Some(existing) = engine.store.get_assoc_edge(&m.bank, &edge.id)?
        && lww_loser(engine, m, &existing.last_updated_at, None)?
    {
        return Ok(ApplyOutcome::ConflictLoser);
    }
    // The store refuses an edge whose endpoint subject was erased: that is a
    // permanent refusal of this row, so it is quarantined as the erased
    // subject, never retried.
    match engine.store.put_assoc_edge(&edge) {
        Err(err) if err.code == ErrorCode::ErasedSubject => {
            dead_letter(engine, m, envelope_json, &err)
        }
        other => other.map(|()| ApplyOutcome::Applied),
    }
}

pub(super) fn apply_triple_invalidate(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
) -> Result<ApplyOutcome, AmError> {
    let SyncContent::Plain(v) = &m.content else {
        return Ok(ApplyOutcome::Applied);
    };
    let subject = v
        .get("subject")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let predicate = v
        .get("predicate")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let object = v.get("object").and_then(serde_json::Value::as_str);
    if subject.is_empty() || predicate.is_empty() {
        return dead_letter(
            engine,
            m,
            envelope_json,
            &AmError::new(
                ErrorCode::InvalidArgument,
                "triple invalidate needs identity",
            ),
        );
    }
    if let Some(subject_id) = v.get("subject_id").and_then(serde_json::Value::as_str)
        && engine.sync.subject_is_shredded(&m.bank, subject_id)?
    {
        return dead_letter(
            engine,
            m,
            envelope_json,
            &AmError::new(ErrorCode::ErasedSubject, "the triple's subject is erased"),
        );
    }
    // The journal also has a close that found no edge to end here. A copy of a close
    // held here ends nothing, but it is journaled: the close itself can be erased, and
    // then the copy is what a later puller gets.
    let copy_of = v
        .get("copy_of")
        .and_then(|first| CloseOrigin::deserialize(first).ok());
    if let Some(first) = &copy_of
        && engine.sync.journal_get(&m.bank, &first.mutation)?.is_some()
    {
        return Ok(ApplyOutcome::Applied);
    }
    // The close ends the fact, whichever edge the peer named. An edge that began
    // after it is a later period of the same fact and stays open.
    let fact = TripleQuery {
        bank_id: m.bank.clone(),
        subject: Some(subject.to_owned()),
        predicate: Some(predicate.to_owned()),
        object: object.map(str::to_owned),
        as_of: None,
        time_axis: TimeAxis::default(),
    };
    let ended = engine.sync.triple_end_peer(&PeerClose {
        fact: &fact,
        mutation: &m.sync_mutation_id,
        edge: &m.entity_id,
        at: &m.transaction_time,
        stated: v.get("closed_at").and_then(serde_json::Value::as_str),
        copy_of: copy_of.as_ref(),
    })?;
    if ended.closed_ids.is_empty() && !ended.already_ended {
        return Ok(ApplyOutcome::Duplicate);
    }
    Ok(ApplyOutcome::Applied)
}

#[cfg(test)]
#[path = "apply_edges_copy_tests.rs"]
mod apply_edges_copy_tests;

#[cfg(test)]
#[path = "apply_edges_echo_tests.rs"]
mod apply_edges_echo_tests;

#[cfg(test)]
#[path = "apply_edges_readd_tests.rs"]
mod apply_edges_readd_tests;

#[cfg(test)]
#[path = "apply_edges_tests.rs"]
mod apply_edges_tests;
