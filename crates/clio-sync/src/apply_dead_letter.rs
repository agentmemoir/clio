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
//!   content or of a change no one can attribute, and the content-free record
//!   kept for a refused push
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
use crate::apply_history::purged_item;
use crate::clock::now_utc;
use crate::copy_owner::{copy_owner, opened_unnamed};
use crate::protocol::{
    ENTITY_KIND_BELIEF, ENTITY_KIND_PERSONA, REASON_ERASED_SUBJECT, REASON_HELD_ROW_UNOPENABLE,
    REASON_MALFORMED_STAMP, REASON_STALE_ENVELOPE, SyncMutation, reason_code_for,
};
use clio_store::{DeadLetterStatus, SyncDeadLetterRow, SyncStore, is_unreadable_content};
use clio_types::{AmError, ErrorCode};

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
    open_row(engine, bank_id, m, envelope_json, reason_code, detail)?;
    Ok(ApplyOutcome::DeadLettered {
        reason_code: reason_code.to_owned(),
    })
}

/// The longest text a refused push keeps in a detail or a status line, in
/// bytes: enough for every refusal text this node writes, so only a value the
/// sender chose is ever cut.
const REFUSED_TEXT_MAX_BYTES: usize = 512;

/// What a refused push's record says in place of a value the sender wrote.
const NOT_KEPT: &str = "(not kept)";

/// The detail of a refused push the apply effects rejected. Their own message
/// can quote the payload, which a refused push does not keep.
const REFUSED_PUSH_DETAIL: &str = "refused on push: the payload did not pass this node's checks. \
     The reason code names the refusal, and the payload's own text is not kept; the sending node \
     still holds the record";

/// `true` when the refusal belongs to the push route, which passes the
/// content-free marker where a pulling client passes the envelope it received.
fn is_refused_push(envelope_json: &str) -> bool {
    envelope_json == clio_store::REFUSED_SYNC_PAYLOAD
}

/// `text` cut to [`REFUSED_TEXT_MAX_BYTES`] at a character boundary.
fn bounded(text: &str) -> &str {
    &text[..text.floor_char_boundary(REFUSED_TEXT_MAX_BYTES)]
}

/// Write one dead-letter row. A refused push stores none when its bank is at the
/// limit of what a server keeps for refused pushes; the refusal stands. A row this node pulled is always stored, envelope
/// included, because the frozen pull cursor needs it.
fn open_row(
    engine: &ApplyEngine<'_>,
    bank_id: &str,
    m: &SyncMutation,
    envelope_json: &str,
    reason_code: &str,
    detail: &str,
) -> Result<(), AmError> {
    let refused_push = is_refused_push(envelope_json);
    let owner = if refused_push {
        None
    } else {
        copy_owner(engine.sync, bank_id, m)?
    };
    // A change that names an item whose content an erasure purged keeps none.
    let mut purged = false;
    if let Some(owner) = &owner {
        for bank in [bank_id, m.bank.as_str()] {
            purged = purged || purged_item(engine, bank, &owner.items)?.is_some();
        }
    }
    let erased = purged || reason_code == REASON_ERASED_SUBJECT;
    // The store judges the stored form by itself, and a refused push holds no content.
    let unnamed = !refused_push && opened_unnamed(m, owner.as_ref());
    let row = SyncDeadLetterRow {
        sync_mutation_id: m.sync_mutation_id.clone(),
        bank_id: bank_id.to_owned(),
        reason_code: reason_code.to_owned(),
        detail: if refused_push {
            bounded(detail)
        } else if purged {
            // The refusal's own text can quote the payload.
            "content erased"
        } else {
            detail
        }
        .to_owned(),
        envelope_json: if erased {
            ERASED_ENVELOPE
        } else {
            envelope_json
        }
        .to_owned(),
        status: DeadLetterStatus::Open,
        first_seen: now_utc(),
        last_error: None,
        updated_at: None,
        copy_owner: owner.filter(|_| !erased),
    };
    if refused_push {
        engine.sync.dead_letter_open_refused(&row)?;
        return Ok(());
    }
    if unnamed {
        return engine.sync.dead_letter_open_unnamed(&row);
    }
    engine.sync.dead_letter_open(&row)
}

/// Content-free envelope kept for a mutation refused because its subject is
/// erased: the quarantine row and its ack bookkeeping stay, the erased content
/// does not. The store's erasure purge writes the same marker, and a reopen of
/// an existing row with it replaces the stored envelope.
pub(crate) const ERASED_ENVELOPE: &str = clio_store::ERASED_SYNC_PAYLOAD;

/// Dead-letter one mutation with the mapped reason code (shared with the
/// domain-record apply effects in `apply_records`).
pub(crate) fn dead_letter(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
    err: &AmError,
) -> Result<ApplyOutcome, AmError> {
    dead_letter_as(engine, m, envelope_json, reason_code_for(err), err)
}

/// Whether `err` says that the persona or belief row this node holds cannot be
/// opened, so the record is not applied over it. A key store without the blind
/// index key cannot even name the held belief.
pub(crate) fn meets_unopenable_row(m: &SyncMutation, err: &AmError) -> bool {
    let unopened = err.code != ErrorCode::ErasedSubject && is_unreadable_content(err);
    match m.entity_kind.as_str() {
        ENTITY_KIND_PERSONA => unopened,
        ENTITY_KIND_BELIEF => unopened || err.code == ErrorCode::ConfigCorrupt,
        _ => false,
    }
}

/// Dead-letter a record that [`meets_unopenable_row`]. The error code alone
/// would name another reason.
pub(crate) fn dead_letter_unopenable_row(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
    err: &AmError,
) -> Result<ApplyOutcome, AmError> {
    dead_letter_as(engine, m, envelope_json, REASON_HELD_ROW_UNOPENABLE, err)
}

/// [`dead_letter`] under a reason the caller names.
fn dead_letter_as(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
    reason: &'static str,
    err: &AmError,
) -> Result<ApplyOutcome, AmError> {
    let detail = if is_refused_push(envelope_json) {
        REFUSED_PUSH_DETAIL
    } else {
        &err.message
    };
    open_row(engine, &m.bank, m, envelope_json, reason, detail)?;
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
/// A refused push past the bank's limit stores no row and still updates the
/// count and the line. A stamp it could not place is not repeated in either.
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
    let placed = writer_stamp_epoch(&m.transaction_time).is_some();
    let (id, stamp) = match (is_refused_push(envelope_json), placed) {
        (false, _) => (m.sync_mutation_id.as_str(), m.transaction_time.as_str()),
        (true, true) => (bounded(&m.sync_mutation_id), bounded(&m.transaction_time)),
        (true, false) => (bounded(&m.sync_mutation_id), NOT_KEPT),
    };
    let (reason_code, detail) = if placed {
        (
            REASON_STALE_ENVELOPE,
            format!(
                "refused stale envelope: writer stamp {stamp} is outside this node's freshness bounds at {at}"
            ),
        )
    } else {
        (
            REASON_MALFORMED_STAMP,
            format!(
                "refused malformed stamp: writer stamp {stamp:?} is not in a writer-stamp form this build accepts, at {at}"
            ),
        )
    };
    open_row(engine, bank_id, m, envelope_json, reason_code, &detail)?;
    record_refusal(engine.sync, bank_id, id, stamp, &at, reason_code)?;
    Ok(ApplyOutcome::DeadLettered {
        reason_code: reason_code.to_owned(),
    })
}

/// Quarantine an item or edge whose payload stamp is not in a writer-stamp form
/// this build accepts, before the value can be stored as the row's stamp.
///
/// The refusal names the field and the value, so an operator can see which
/// payload carried it. A refused push names the field alone.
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
    let value = if is_refused_push(envelope_json) {
        NOT_KEPT
    } else {
        value
    };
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
