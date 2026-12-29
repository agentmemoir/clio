// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sync apply engine:
//! idempotent dedupe on `sync_mutation_id`, the `remote_admission_trust`
//! apply matrix, the default LWW conflict rule, erased-subject fail-closed,
//! and the sync dead-letter quarantine.
//!
//! ## Owns
//! - `ApplyEngine` and the per-op apply matrix
//! - The guarded apply entry (`apply_mutation_guarded`) and `ApplyResult`,
//!   which carries the durable proof one denial operation answers with
//! - LWW resolution + conflict journal recording
//! - The journal self-heal contract (see `ApplyOutcome::Applied` / `Duplicate`)
//! - Re-exports of the dead-letter quarantine helpers (defined in
//!   `apply_dead_letter`)
//!
//! ## Does not own
//! - Cursor advance policy (see `client` — cursors advance only after durable
//!   apply, quarantine, or a documented stale refusal)
//! - Transport (`server` / `client`)
//! - The item apply effects (`apply_items`), the edge and triple effects
//!   (`apply_edges`), the record effects (`apply_records`), and the history
//!   effects (`apply_history`)
//! - The freshness decision itself (`apply_freshness`)
//! - Denial semantics: the wire carrier and the proof (`denial`), and the
//!   guards that consult the authority (`denial_guard`)
//! - Local admission scoring: trusted peer creates apply without θ re-scoring
//!   by design (schema/category/authz/erasure checks only)
//!
//! ## Boundary
//!
//! Changes to apply semantics or conflict behavior should normally require
//! changes here. Changes to transport or cursor persistence should not
//! require changes here.
//!
//! Keep this module focused on the sync apply engine.

use crate::apply_records;
use crate::clock::now_utc;
use crate::denial::DenialProof;
use crate::denial_guard::CarrierAuthority;
use crate::journal_row::append_journal;
use crate::protocol::{
    ENTITY_KIND_BELIEF, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM, ENTITY_KIND_PERSONA,
    ENTITY_KIND_TASK, ENTITY_KIND_TRIPLE, OP_DISCARD, OP_INVALIDATE, OP_PRUNE, OP_REINFORCE,
    OP_UPSERT, REASON_HELD_ROW_UNOPENABLE, SyncMutation,
};
use clio_store::{
    DeadLetterStatus, DekProvider, ErasureDenial, Store, SyncConflictRow, SyncStore,
    is_unreadable_content,
};
use clio_types::{AmError, ErrorCode};

#[path = "apply_dead_letter.rs"]
mod apply_dead_letter;

#[path = "apply_edges.rs"]
mod apply_edges;

#[path = "apply_freshness.rs"]
pub(crate) mod apply_freshness;

#[path = "apply_items.rs"]
mod apply_items;

use apply_edges::{apply_assoc, apply_triple_invalidate};
use apply_items::{
    apply_item_discard, apply_item_invalidate, apply_item_upsert, refuse_erased_close,
};

pub use apply_dead_letter::quarantine;

pub(crate) use apply_dead_letter::{
    dead_letter, dead_letter_as, last_stale_refusal, malformed_payload_stamp, quarantine_stale,
    record_refusal, stale_refused,
};

/// Outcome of applying one sync mutation (transitions).
#[derive(Debug, Clone, PartialEq)]
pub enum ApplyOutcome {
    /// Durable apply done (created or updated the durable row), or an
    /// equal-state redelivery whose durable row already existed: the engine
    /// journals the mutation either way, so the row becomes relayable via
    /// pull (journal self-heal).
    Applied,
    /// Idempotent hit caught by the pre-checked guards (`journal_get`, an
    /// operator-acked skip, or the content-hash guard) or an item/triple
    /// no-op branch: no durable effect and nothing journaled. Domain-record
    /// equal-state branches do NOT return this — reaching them means the
    /// mutation id was never journaled, so they return `Applied` to self-heal
    /// the journal.
    Duplicate,
    /// LWW resolved against a more recent local row: incoming mutation is the
    /// documented loser, recorded in the conflict journal, never deleted.
    ConflictLoser,
    /// The writer stamp is outside the freshness bounds, or names no instant
    /// this build can place. Nothing is applied and nothing is journaled, so
    /// the caller's cursor advances rather than freezes. Apply itself writes no
    /// row here; each transport records the refusal so an operator can see and
    /// count it (`client` on pull, `server_push` on push), and no ack-skip is
    /// needed to keep moving.
    Stale,
    /// Permanent apply failure: quarantined in `sync_dead_letter`; cursors
    /// must not advance past this id until operator ack-skip.
    DeadLettered {
        /// Stable reason code (`malformed`, `erased_subject`, ...).
        reason_code: String,
    },
}

/// The result of one guarded apply: the transition, plus the durable denial
/// proof the mutation produced.
///
/// The proof is present only for a denial operation whose authority is wired:
/// on its first delivery and on every redelivery, which re-proves the same
/// durable record without repeating any effect.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyResult {
    /// The apply transition.
    pub outcome: ApplyOutcome,
    /// The durable proof a denial operation answers with, when it produced
    /// one. `None` for every other mutation.
    pub denial_proof: Option<DenialProof>,
}

impl ApplyResult {
    /// A result with no denial proof.
    pub(crate) fn plain(outcome: ApplyOutcome) -> Self {
        Self {
            outcome,
            denial_proof: None,
        }
    }

    /// A result carrying the durable proof one denial operation produced.
    pub(crate) fn proven(outcome: ApplyOutcome, proof: DenialProof) -> Self {
        Self {
            outcome,
            denial_proof: Some(proof),
        }
    }
}

/// Apply context: local durable state plus this node's identity.
pub struct ApplyEngine<'a> {
    /// Local durable repository (ungated `Store` primitives).
    pub store: &'a dyn Store,
    /// Sync journal / cursors / conflicts / dead letters.
    pub sync: &'a dyn SyncStore,
    /// This node's device id (LWW tie-breaker participant).
    pub device_id: String,
    /// Local DEK provider used to seal journaled content at rest (server role).
    /// `None` marks a pure client applied-log, which journals ids/hashes only.
    pub kms: Option<&'a dyn DekProvider>,
    /// The clock this engine reads, in epoch seconds. A seam: production passes
    /// the local clock, a test pins it, and the freshness guard reads only this.
    pub clock: &'a dyn Fn() -> i64,
    /// How far in the past a writer stamp may sit from this engine's clock, in
    /// seconds: the age bound on an applied envelope. `0` disables it, which is
    /// the shipped default, because a store-and-forward backlog is legitimately
    /// old.
    pub max_envelope_skew_secs: u64,
}

/// Apply one remote mutation under the trust matrix.
///
/// Permanent rejects are quarantined (dead-letter) and reported as
/// `DeadLettered`; transient storage failures propagate as `Err` so callers
/// retry without advancing cursors.
///
/// # Errors
/// Storage failures (retryable; never advance cursors past them).
pub fn apply_mutation(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
) -> Result<ApplyOutcome, AmError> {
    apply_mutation_guarded(engine, None, m, envelope_json).map(|result| result.outcome)
}

/// Apply one remote mutation with the deployment's erasure-denial authority.
///
/// The authority adds two guards and one effect, all before any
/// acknowledgement: a payload's subject is quarantined when a current denial
/// covers it and refused transiently when the authority cannot be read; a
/// denial operation records its denial durably and answers with the durable
/// proof; and a redelivery of that operation re-proves the same record without
/// repeating any effect. With no authority wired the behavior is exactly
/// [`apply_mutation`]'s.
///
/// # Errors
/// Storage failures and an unreadable authority (retryable; never advance
/// cursors past them).
pub fn apply_mutation_guarded(
    engine: &ApplyEngine<'_>,
    denial: Option<&dyn ErasureDenial>,
    m: &SyncMutation,
    envelope_json: &str,
) -> Result<ApplyResult, AmError> {
    guarded(engine, denial, None, m, envelope_json, m)
}

/// [`apply_mutation_guarded`] for a row this node opened: the effects run on
/// `m`, while `journal_as` is the row the journal relays. A serving peer opens a
/// sealed row so its subject is guarded and its effects apply, but the journal
/// keeps relaying the row the writer sealed: a reader downstream opens that row
/// under the same key and refuses the plaintext one this node would write.
///
/// `authority` is the presenting credential's authority over a denial carrier.
/// It gates the carrier before any marker, denial, or journal row is written,
/// whether the carrier arrived plaintext or sealed.
///
/// # Errors
/// The same failures [`apply_mutation_guarded`] reports.
pub(crate) fn apply_mutation_guarded_relaying(
    engine: &ApplyEngine<'_>,
    denial: Option<&dyn ErasureDenial>,
    authority: Option<&dyn CarrierAuthority>,
    m: &SyncMutation,
    envelope_json: &str,
    journal_as: &SyncMutation,
) -> Result<ApplyResult, AmError> {
    guarded(engine, denial, authority, m, envelope_json, journal_as)
}

/// Whether an operator discarded this change in its bank.
fn skipped(engine: &ApplyEngine<'_>, m: &SyncMutation) -> Result<bool, AmError> {
    let status = engine
        .sync
        .dead_letter_status(&m.bank, &m.sync_mutation_id)?;
    Ok(status == Some(DeadLetterStatus::AckedSkip))
}

/// Run the effect of one mutation on the store.
///
/// # Errors
/// Storage failures (retryable), or the store's refusal of the payload.
fn run_effect(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    envelope_json: &str,
) -> Result<ApplyOutcome, AmError> {
    match (m.entity_kind.as_str(), m.op.as_str()) {
        (ENTITY_KIND_ITEM, OP_UPSERT) => apply_item_upsert(engine, m, envelope_json),
        (ENTITY_KIND_ITEM, OP_INVALIDATE) => apply_item_invalidate(engine, m, envelope_json),
        (ENTITY_KIND_ITEM, OP_DISCARD) => apply_item_discard(engine, m, envelope_json),
        (crate::protocol::ENTITY_KIND_ASSOC, OP_UPSERT | OP_REINFORCE) => {
            apply_assoc(engine, m, envelope_json, false)
        }
        (crate::protocol::ENTITY_KIND_ASSOC, OP_PRUNE) => {
            apply_assoc(engine, m, envelope_json, true)
        }
        (ENTITY_KIND_TRIPLE, OP_INVALIDATE) => apply_triple_invalidate(engine, m, envelope_json),
        (ENTITY_KIND_PERSONA, OP_UPSERT) => apply_records::persona_apply(engine, m, envelope_json),
        (ENTITY_KIND_BELIEF, OP_UPSERT) => apply_records::belief_apply(engine, m, envelope_json),
        (ENTITY_KIND_TASK, OP_UPSERT) => crate::apply_history::task_apply(engine, m, envelope_json),
        (ENTITY_KIND_FAILURE, OP_UPSERT) => {
            crate::apply_history::failure_apply(engine, m, envelope_json)
        }
        _ => dead_letter(
            engine,
            m,
            envelope_json,
            &AmError::not_implemented(&format!("{} / {}", m.entity_kind, m.op)),
        ),
    }
}

/// Whether `err` says that the persona or belief row this node holds cannot be
/// opened, so the record is not applied over it.
fn meets_unopenable_row(m: &SyncMutation, err: &AmError) -> bool {
    matches!(
        m.entity_kind.as_str(),
        ENTITY_KIND_PERSONA | ENTITY_KIND_BELIEF
    ) && err.code != ErrorCode::ErasedSubject
        && is_unreadable_content(err)
}

fn guarded(
    engine: &ApplyEngine<'_>,
    denial: Option<&dyn ErasureDenial>,
    authority: Option<&dyn CarrierAuthority>,
    m: &SyncMutation,
    envelope_json: &str,
    journal_as: &SyncMutation,
) -> Result<ApplyResult, AmError> {
    if let Err(err) = m.validate() {
        return dead_letter(engine, m, envelope_json, &err).map(ApplyResult::plain);
    }
    if let Some(journaled) = engine.sync.journal_get(&m.bank, &m.sync_mutation_id)? {
        // A journaled denial operation still owes its proof: the durable
        // record is already in place, so the redelivery re-proves it — which
        // repeats no effect — instead of reporting a bare duplicate. A
        // redelivery the authority cannot bind refuses rather than
        // acknowledges, and a presenting credential that may not record the
        // carrier, or a carrier with other content than the journaled one, is
        // refused before its proof rebuilds any marker.
        if let Some(denial) = denial {
            if let Some(refused) = crate::denial_carrier::guard_redelivery(
                engine,
                authority,
                m,
                envelope_json,
                &journaled.content_hash,
            )? {
                return Ok(ApplyResult::plain(refused));
            }
            if let Some(proof) =
                crate::denial_carrier::redelivery_proof(denial, &engine.device_id, m)?
            {
                return Ok(ApplyResult::proven(ApplyOutcome::Duplicate, proof));
            }
        }
        return Ok(ApplyResult::plain(ApplyOutcome::Duplicate));
    }
    // Operator-acked skips stay skipped: re-delivery of an acked poison id is
    // a documented no-op and may never re-open the row.
    if skipped(engine, m)? {
        return Ok(ApplyResult::plain(ApplyOutcome::Duplicate));
    }
    // Freshness sits after the id pre-checks and before the content-hash guard:
    // an id still in the journal keeps answering `Duplicate`, and only a
    // journal miss can be refused as stale. Nothing is written here, so the
    // caller's cursor advances over the loser.
    if apply_freshness::is_stale(engine, &m.transaction_time) {
        return Ok(ApplyResult::plain(ApplyOutcome::Stale));
    }
    if engine.sync.journal_apply_guard_hit(
        &m.bank,
        &m.entity_kind,
        &m.entity_id,
        &m.op,
        &m.content_hash,
    )? {
        return Ok(ApplyResult::plain(ApplyOutcome::Duplicate));
    }
    // The subject a payload carries, consulted before any upsert or mint path
    // can run: a denied subject never becomes readable again, and an
    // unreadable authority refuses the mutation instead of clearing it.
    if let Some(denial) = denial
        && let Some(refused) = crate::denial_guard::guard_subject(engine, denial, m, envelope_json)?
    {
        return Ok(ApplyResult::plain(refused));
    }
    // The one denial operation: record the denial durably, journal the row for
    // relay, and answer with the durable proof. With no authority wired the
    // mutation falls through to the ordinary matrix below, exactly as it did
    // before the guards existed.
    if let Some(denial) = denial
        && let Some(result) = crate::denial_carrier::apply_carrier(
            engine,
            denial,
            authority,
            m,
            envelope_json,
            journal_as,
        )?
    {
        return Ok(result);
    }
    if m.entity_kind == ENTITY_KIND_ITEM
        && matches!(m.op.as_str(), OP_INVALIDATE | OP_DISCARD)
        && let Some(refused) = refuse_erased_close(engine, m, envelope_json, journal_as)?
    {
        return Ok(ApplyResult::plain(refused));
    }
    if let Some(skipped) = crate::apply_history::skip_purged(engine, m)? {
        return Ok(ApplyResult::plain(skipped));
    }
    let outcome = match run_effect(engine, m, envelope_json) {
        // An error here would stop the whole push or pull at this record.
        Err(err) if meets_unopenable_row(m, &err) => {
            let reason = REASON_HELD_ROW_UNOPENABLE;
            dead_letter_as(engine, m, envelope_json, reason, &err)?
        }
        // A payload the store refuses stays refused on every retry.
        Err(err) if matches!(err.code, ErrorCode::InvalidArgument | ErrorCode::OutOfRange) => {
            dead_letter(engine, m, envelope_json, &err)?
        }
        other => other?,
    };
    if outcome == ApplyOutcome::Applied {
        let appended = append_journal(engine, m, journal_as)?;
        // The journal append is the only atomic dedupe in the path (a
        // per-bank unique key inside one transaction). A concurrent apply of
        // the same mutation id can pass every check above before either of
        // them journals, so the append is what decides which one is the real
        // first apply. A push of this mutation then reports `Duplicate`
        // instead of acking a second apply that never happened.
        if !appended.inserted {
            return Ok(ApplyResult::plain(ApplyOutcome::Duplicate));
        }
    }
    Ok(ApplyResult::plain(outcome))
}

/// The admission score one origin receipt carries, read tolerantly: a missing
/// or non-numeric `score` yields `None`, which `lww_compare` maps to `0.0`.
/// Shared by the conflict comparison and the pull-side receipt restoration, so
/// both read the same key the same way and a malformed value degrades to the
/// documented fallback rather than to an error.
pub(crate) fn admission_score(receipt: &serde_json::Value) -> Option<f64> {
    receipt.get("score").and_then(serde_json::Value::as_f64)
}

pub(crate) fn lww_loser(
    engine: &ApplyEngine<'_>,
    m: &SyncMutation,
    existing_time: &str,
    existing_score: Option<f64>,
) -> Result<bool, AmError> {
    let incoming_score = m.admission_receipt.as_ref().and_then(admission_score);
    // The stored row does not carry its origin device id, so the local node's
    // device id stands in as the existing side of the tie-break. That removes
    // the old empty-string asymmetry where any remote device always won a
    // full tie. Locally held rows are the common case; a peer-origin row is
    // resolved from this node's perspective consistently.
    let incoming_wins = crate::protocol::lww_compare(
        &m.transaction_time,
        incoming_score,
        &m.device_id,
        existing_time,
        existing_score,
        &engine.device_id,
    ) == std::cmp::Ordering::Greater;
    if incoming_wins {
        return Ok(false);
    }
    engine.sync.conflict_insert(&SyncConflictRow {
        bank_id: m.bank.clone(),
        entity_kind: m.entity_kind.clone(),
        entity_id: m.entity_id.clone(),
        winner_mutation_id: format!("local:{}", m.entity_id),
        loser_mutation_id: m.sync_mutation_id.clone(),
        winner_transaction_time: existing_time.to_owned(),
        loser_transaction_time: m.transaction_time.clone(),
        winner_device_id: engine.device_id.clone(),
        loser_device_id: m.device_id.clone(),
        created_at: now_utc(),
    })?;
    Ok(true)
}

#[cfg(test)]
#[path = "apply_bank_marker_tests.rs"]
mod apply_bank_marker_tests;
#[cfg(test)]
#[path = "apply_concurrency_tests.rs"]
mod apply_concurrency_tests;
#[cfg(test)]
#[path = "apply_denial_tests.rs"]
mod apply_denial_tests;
#[cfg(test)]
#[path = "apply_matrix_tests.rs"]
mod apply_matrix_tests;
#[cfg(test)]
#[path = "apply_tests.rs"]
pub(crate) mod apply_tests;
