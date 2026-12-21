// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sync dead-letter quarantine helpers of
//! the apply engine: operator-forced quarantine, reason-code mapped quarantine
//! of permanently unapplicable mutations, and the operator-visible record of a
//! stale-envelope refusal.
//!
//! ## Owns
//! - `quarantine` (operator-facing permanent reject, e.g. unusable local key)
//! - `dead_letter` (reason-code mapped quarantine for apply rejects)
//! - `quarantine_stale`, the dead letter and status record of a freshness
//!   refusal, under `stale_envelope` or `malformed_stamp`
//! - The `stale_refused` counter and the `__status` last-refusal line
//! - The content-free envelope kept for a refusal of an erased subject's
//!   content
//!
//! ## Does not own
//! - The apply matrix and LWW conflict resolution (`apply`)
//! - Cursor advance policy (`client`) or dead-letter row persistence
//!   (the `clio-store` sync backend)
//! - The freshness decision itself (`apply_freshness`)
//!
//! ## Boundary
//!
//! Changes to the quarantine row shape or reason-code mapping should normally
//! require changes here. Changes to the apply matrix should not require
//! changes here.
//!
//! Keep this module focused on sync dead-letter quarantine helpers.

use crate::apply::apply_freshness::writer_stamp_epoch;
use crate::apply::{ApplyEngine, ApplyOutcome};
use crate::clock::now_utc;
use crate::protocol::{
    REASON_ERASED_SUBJECT, REASON_MALFORMED_STAMP, REASON_STALE_ENVELOPE, SyncMutation,
    reason_code_for,
};
use clio_store::{DeadLetterStatus, SyncDeadLetterRow, SyncStore};
use clio_types::AmError;

/// The per-bank cursor label that holds the monotonic stale-refusal count.
pub(crate) const STALE_REFUSED_KEY: &str = "stale_refused";

/// The `__status` slot key that holds the last stale refusal's line, beside the
/// `last_error` line that slot already carries.
pub(crate) const LAST_STALE_REFUSAL_KEY: &str = "last_stale_refusal";

/// The bank id of the node-wide status slot.
const STATUS_SLOT: &str = "__status";

/// Quarantine one mutation as a permanent reject (operator-facing helper for
/// transports that must freeze cursors on unusable rows, e.g. missing key).
///
/// The row lands in `bank_id`, which for a transport refusal is the bank the
/// request was already authorized for, so a refusal never writes into the
/// bank it refused.
///
/// # Errors
/// Storage failures.
pub fn quarantine(
    engine: &ApplyEngine<'_>,
    bank_id: &str,
    m: &SyncMutation,
    envelope_json: &str,
    reason_code: &str,
    detail: &str,
) -> Result<ApplyOutcome, AmError> {
    // Per-credential scoping makes a bank a tenant boundary, so a refusal must
    // not write rows into a bank the credential cannot reach: `bank_id` is
    // inside the credential's own scope, so the row stays visible to the
    // credential that caused it and to the operator, and nothing lands in the
    // other tenant's bank.
    engine.sync.dead_letter_open(&SyncDeadLetterRow {
        sync_mutation_id: m.sync_mutation_id.clone(),
        bank_id: bank_id.to_owned(),
        reason_code: reason_code.to_owned(),
        detail: detail.to_owned(),
        envelope_json: kept_envelope(engine.sync, reason_code, envelope_json)?.to_owned(),
        status: DeadLetterStatus::Open,
        first_seen: crate::clock::now_utc(),
        last_error: None,
        updated_at: None,
    })?;
    Ok(ApplyOutcome::DeadLettered {
        reason_code: reason_code.to_owned(),
    })
}

/// Content-free envelope kept for a mutation refused because its subject is
/// erased: the quarantine row and its ack bookkeeping stay, the erased content
/// does not. The store's erasure purge writes the same marker, and a reopen of
/// an existing row with it replaces the stored envelope.
pub(crate) const ERASED_ENVELOPE: &str = clio_store::ERASED_SYNC_PAYLOAD;

/// The envelope a dead-letter row may keep. A mutation refused because its
/// subject is erased keeps none of its content, and neither does any other
/// refusal (stale, malformed, invalid) of plaintext an erased subject owns, so
/// a late sync copy cannot put erased content back on this node.
///
/// # Errors
/// Storage failures of the shred probe.
fn kept_envelope<'a>(
    sync: &dyn SyncStore,
    reason_code: &str,
    envelope_json: &'a str,
) -> Result<&'a str, AmError> {
    if reason_code == REASON_ERASED_SUBJECT {
        return Ok(ERASED_ENVELOPE);
    }
    for subject in clio_store::dead_letter_subjects(envelope_json) {
        if sync.subject_is_shredded(&subject)? {
            return Ok(ERASED_ENVELOPE);
        }
    }
    Ok(envelope_json)
}

/// Dead-letter one mutation with the mapped reason code (shared with the
/// domain-record apply effects in `apply_records`).
pub(crate) fn dead_letter(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
    err: &AmError,
) -> Result<ApplyOutcome, AmError> {
    let reason = reason_code_for(err);
    engine.sync.dead_letter_open(&SyncDeadLetterRow {
        sync_mutation_id: m.sync_mutation_id.clone(),
        bank_id: m.bank.clone(),
        reason_code: reason.to_owned(),
        detail: err.message.clone(),
        envelope_json: kept_envelope(engine.sync, reason, envelope_json)?.to_owned(),
        status: DeadLetterStatus::Open,
        first_seen: now_utc(),
        last_error: None,
        updated_at: None,
    })?;
    Ok(ApplyOutcome::DeadLettered {
        reason_code: reason.to_owned(),
    })
}

/// Quarantine one freshness refusal and record it where an operator can see it:
/// a dead-letter row, one increment of the bank's monotonic `stale_refused`
/// count, and the last-refusal line in the node-wide status slot.
///
/// The reason code names which refusal this was. A stamp outside the bounds is
/// [`REASON_STALE_ENVELOPE`]; a stamp this build cannot place is
/// [`REASON_MALFORMED_STAMP`], so a legacy or corrupt stamp is never reported
/// as age. A refused row writes no durable content, so without this record a
/// sender's watermark could move past a row the receiver dropped and nothing
/// would show it. The row lands in `bank_id`, the bank the apply was authorized
/// for, so a refusal never writes into another bank.
///
/// # Errors
/// Storage failures.
pub(crate) fn quarantine_stale(
    engine: &ApplyEngine<'_>,
    bank_id: &str,
    m: &SyncMutation,
    envelope_json: &str,
) -> Result<ApplyOutcome, AmError> {
    let at = now_utc();
    let (reason_code, detail) = match writer_stamp_epoch(&m.transaction_time) {
        Some(_) => (
            REASON_STALE_ENVELOPE,
            format!(
                "refused stale envelope: writer stamp {} is outside this node's freshness bounds at {at}",
                m.transaction_time
            ),
        ),
        None => (
            REASON_MALFORMED_STAMP,
            format!(
                "refused malformed stamp: writer stamp {:?} is not in a writer-stamp form this build accepts, at {at}",
                m.transaction_time
            ),
        ),
    };
    let outcome = quarantine(engine, bank_id, m, envelope_json, reason_code, &detail)?;
    record_refusal(
        engine.sync,
        bank_id,
        &m.sync_mutation_id,
        &m.transaction_time,
        &at,
        reason_code,
    )?;
    Ok(outcome)
}

/// Quarantine an item or edge whose payload stamp is not in a writer-stamp form
/// this build accepts, before the value can be stored as the row's stamp.
///
/// The refusal names the field and the value, so an operator can see which
/// payload carried it.
///
/// # Errors
/// Storage failures.
pub(crate) fn malformed_payload_stamp(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
    field: &str,
    value: &str,
) -> Result<ApplyOutcome, AmError> {
    let detail = format!(
        "refused malformed stamp: {field} {value:?} is not in a writer-stamp form this build accepts"
    );
    quarantine(
        engine,
        &m.bank,
        m,
        envelope_json,
        REASON_MALFORMED_STAMP,
        &detail,
    )
}

/// Bump the bank's refusal count and write the last-refusal line. The count is
/// read-add-write through the existing cursor slot, so it only ever grows and
/// an unrelated cursor write leaves it alone.
///
/// The record names the refused row by `mutation_id` and `transaction_time`
/// rather than by a mutation value, because a push-side packaging refusal
/// happens before any mutation reaches the wire: it holds the row's own kind
/// and reports the value here, so the refusal is visible to an operator instead
/// of only in a returned error.
pub(crate) fn record_refusal(
    sync: &dyn SyncStore,
    bank_id: &str,
    mutation_id: &str,
    transaction_time: &str,
    at: &str,
    reason_code: &str,
) -> Result<(), AmError> {
    let next = stale_refused(sync, bank_id)?.saturating_add(1);
    sync.cursor_set(bank_id, STALE_REFUSED_KEY, &next.to_string())?;
    sync.cursor_set(
        STATUS_SLOT,
        LAST_STALE_REFUSAL_KEY,
        &format!(
            "{at} {reason_code}: refused mutation {mutation_id} carrying writer stamp \
             {transaction_time}"
        ),
    )
}

/// How many stale envelopes this node has refused for `bank_id` (`0` when it
/// has refused none).
///
/// # Errors
/// Storage failures.
pub(crate) fn stale_refused(sync: &dyn SyncStore, bank_id: &str) -> Result<i64, AmError> {
    Ok(sync
        .cursor_get(bank_id, STALE_REFUSED_KEY)?
        .and_then(|count| count.parse().ok())
        .unwrap_or(0))
}

/// The last stale refusal this node recorded, if any.
///
/// # Errors
/// Storage failures.
pub(crate) fn last_stale_refusal(sync: &dyn SyncStore) -> Result<Option<String>, AmError> {
    sync.cursor_get(STATUS_SLOT, LAST_STALE_REFUSAL_KEY)
}

#[cfg(test)]
#[path = "apply_dead_letter_tests.rs"]
mod apply_dead_letter_tests;
