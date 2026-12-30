// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the item apply effects: decoding one item
//! payload, the identity, bank, and shredded-subject checks, the last-writer-wins update
//! resolution, and the create / invalidate / discard durable writes.
//!
//! ## Owns
//! - The `item` upsert, invalidate, and discard apply effects
//! - The item payload's preserve-on-absent context rule
//!
//! ## Does not own
//! - The apply engine, its dedupe guards, and its dead-letter policy (`apply`)
//! - The record effects (`apply_records`) and the history effects
//!   (`apply_history`)
//! - Item persistence SQL (`clio-store` `Store` primitives)
//! - The subject denial guard that runs before any of these effects
//!   (`denial_guard`)
//!
//! ## Boundary
//!
//! Changes to how one item mutation becomes one durable item row should
//! normally require changes here. Changes to dedupe, trust, or refusal policy
//! should not.
//!
//! Keep this module focused on the item apply effects.

use crate::apply::apply_freshness::writer_stamp_epoch;
use crate::apply::{ApplyEngine, ApplyOutcome, dead_letter, lww_loser, malformed_payload_stamp};
use crate::apply_history::keep_erased_item;
use crate::protocol::{SyncContent, SyncMutation};
use clio_types::{AmError, ErrorCode, MemoryItem};

/// Apply one `item` upsert: create the item, or update it when the incoming
/// stamp wins the LWW comparison. A stored item whose content an erasure took
/// wins over every stamp.
///
/// # Errors
/// Storage failures (retryable); schema and policy rejects become
/// `DeadLettered`.
pub(crate) fn apply_item_upsert(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
) -> Result<ApplyOutcome, AmError> {
    let SyncContent::Plain(v) = &m.content else {
        return Ok(ApplyOutcome::Applied);
    };
    let mut item: MemoryItem = match serde_json::from_value(v.clone()) {
        Ok(item) => item,
        Err(e) => {
            return crate::apply_history::reject(engine, m, envelope_json, "bad item content", &e);
        }
    };
    if m.entity_id != item.id {
        return dead_letter(
            engine,
            m,
            envelope_json,
            &AmError::new(
                ErrorCode::InvalidArgument,
                "item entity_id must be the item id",
            ),
        );
    }
    if item.bank_id != m.bank {
        return dead_letter(
            engine,
            m,
            envelope_json,
            &AmError::new(
                ErrorCode::Forbidden,
                "mutation bank does not match item bank",
            ),
        );
    }
    if engine.sync.subject_is_shredded(&m.bank, &item.subject_id)? {
        return dead_letter(
            engine,
            m,
            envelope_json,
            &AmError::new(
                ErrorCode::ErasedSubject,
                "erased subject content resurrection",
            ),
        );
    }
    if let Err(err) = item.validate() {
        return dead_letter(engine, m, envelope_json, &err);
    }
    if writer_stamp_epoch(&item.updated_at).is_none() {
        return malformed_payload_stamp(
            engine,
            m,
            envelope_json,
            "item updated_at",
            &item.updated_at,
        );
    }
    let stored = match engine.store.get_memory_item(&m.bank, &m.entity_id) {
        Ok(stored) => stored,
        Err(err) => return keep_erased_item(engine, m, &m.entity_id, err),
    };
    if let Some(existing) = stored {
        if lww_loser(engine, m, &existing.updated_at, existing.admission_score)? {
            return Ok(ApplyOutcome::ConflictLoser);
        }
        // Preserve-on-absent: a legacy peer payload
        // without a `context` field (absent or null) never clears the stored
        // context; a present value replaces it after validation.
        match v.get("context") {
            None | Some(serde_json::Value::Null) => item.context.clone_from(&existing.context),
            Some(serde_json::Value::String(context)) => {
                clio_types::validate_context(context)?;
            }
            _ => {}
        }
        match engine.store.update_memory_item(&item, "sync-apply") {
            // A payload the store refuses stays refused on every retry.
            Err(err) if err.code == ErrorCode::InvalidArgument => {
                return dead_letter(engine, m, envelope_json, &err);
            }
            // An erasure can take the content after the read above.
            Err(err) => return keep_erased_item(engine, m, &m.entity_id, err),
            Ok(()) => {}
        }
    } else {
        // The task id is given at creation; an update leaves the stored one.
        let task_id = v.get("task_id").and_then(serde_json::Value::as_str);
        match task_id.filter(|id| !id.trim().is_empty()) {
            Some(task_id) => {
                engine
                    .store
                    .create_memory_item_in_task(&item, "sync-apply", task_id)?;
            }
            None => engine.store.create_memory_item(&item, "sync-apply")?,
        }
    }
    Ok(ApplyOutcome::Applied)
}

/// Refuse an `item` invalidate or discard of an erased subject as every other
/// write of one is refused, when this node would seal the payload into its
/// journal: no key seals it, so a retry could not succeed either.
///
/// # Errors
/// Storage failures (retryable).
pub(crate) fn refuse_erased_close(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
    journal_as: &SyncMutation,
) -> Result<Option<ApplyOutcome>, AmError> {
    let SyncContent::Plain(content) = &journal_as.content else {
        return Ok(None);
    };
    let Some(subject) = clio_store::journal_subject(content).filter(|_| engine.kms.is_some())
    else {
        return Ok(None);
    };
    if !engine.sync.subject_is_shredded(&m.bank, &subject)? {
        return Ok(None);
    }
    let err = AmError::new(ErrorCode::ErasedSubject, "the item's subject is erased");
    dead_letter(engine, m, envelope_json, &err).map(Some)
}

/// Apply one `item` invalidate: close both time axes of the stored row.
///
/// # Errors
/// Storage failures (retryable); a refused close, which the caller quarantines.
pub(crate) fn apply_item_invalidate(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    _envelope_json: &str,
) -> Result<ApplyOutcome, AmError> {
    if engine
        .store
        .get_item_identity(&m.bank, &m.entity_id)?
        .is_none()
    {
        return Ok(ApplyOutcome::Applied);
    }
    let ended = engine.store.invalidate_item(
        &m.bank,
        &m.entity_id,
        &m.transaction_time,
        &m.transaction_time,
        None,
        "sync-apply",
    )?;
    if ended.closed_ids.is_empty() {
        return Ok(ApplyOutcome::Duplicate);
    }
    Ok(ApplyOutcome::Applied)
}

/// Apply one `item` discard: the documented discard path, whose repeat is a
/// duplicate rather than a second effect.
///
/// # Errors
/// Storage failures (retryable); a refused discard becomes `DeadLettered`.
pub(crate) fn apply_item_discard(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
) -> Result<ApplyOutcome, AmError> {
    if engine
        .store
        .get_item_identity(&m.bank, &m.entity_id)?
        .is_none()
    {
        return Ok(ApplyOutcome::Applied);
    }
    let identity = engine.store.discard_item(
        &m.bank,
        &m.entity_id,
        "sync discard",
        &m.transaction_time,
        "sync-apply",
    );
    match identity {
        Ok(_) => Ok(ApplyOutcome::Applied),
        Err(err) if err.message.contains("already discarded") => Ok(ApplyOutcome::Duplicate),
        Err(err) => dead_letter(engine, m, envelope_json, &err),
    }
}

#[cfg(test)]
#[path = "apply_items_discard_tree_tests.rs"]
mod apply_items_discard_tree_tests;

#[cfg(test)]
#[path = "apply_items_erased_tests.rs"]
mod apply_items_erased_tests;

#[cfg(test)]
#[path = "apply_items_purged_tests.rs"]
mod apply_items_purged_tests;

#[cfg(test)]
#[path = "apply_items_tests.rs"]
mod apply_items_tests;

#[cfg(test)]
#[path = "apply_items_task_tests.rs"]
mod apply_items_task_tests;

#[cfg(test)]
#[path = "apply_items_origin_tests.rs"]
mod apply_items_origin_tests;
