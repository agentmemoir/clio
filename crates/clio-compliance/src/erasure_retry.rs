// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the retry contract of a confirmed erasure:
//! one durable intent per erasure action, the durable step probes that decide
//! what a retry still has to run, and the settled outcome the flow writes.
//!
//! ## Owns
//! - `erase_confirmed_request`, the internal request-bound erasure entry
//! - `probe_erasure_steps` and `ErasureStepStatus`, the durable step state,
//!   declared in `erasure_step_probe.rs` and re-exported here
//! - The erasure action id, derived from the request id alone
//! - The settle the flow and reconciliation both write
//!
//! ## Does not own
//! - The reconciliation pass over pending actions (`erasure_reconcile.rs`)
//! - The erasure workflow and its denial-before-key-loss ordering (`erase.rs`)
//! - The coordination preflight (`subject_bank_coordination.rs`)
//! - The close of a request whose erasure found nothing (`erasure_not_found.rs`)
//! - The durable record mapping and closure facts
//!   (`subject_request_store_wiring.rs`)
//! - The durable event writer and its SQL (`clio-store`)
//!
//! ## Boundary
//!
//! The flow checks the caller's live bank set once, before the intent and any
//! effect, and refuses a changed set; the unguarded window runs from that read
//! to the store's own in-transaction bank re-select. Changes to how a
//! confirmed erasure is retried should normally require changes here; changes
//! to the erasure workflow itself or to the durable event writer should not.
//!
//! The retry entries are internal: no command is bound to them yet, while the
//! crate-root re-export keeps the two entries a command binding must call
//! available. The probe and action-id helpers stay crate-private because no
//! caller outside this crate needs them, and the derived refresh cannot fail
//! by construction (`propagate` returns a count), so the refresh's fault point
//! is the store-side purge fault, not a seam here.
//!
//! Keep this module focused on the confirmed-erasure retry contract.

use crate::bank_value_denial::keeps_values;
use crate::erase::{EraseArgs, EraseOutcome, authorize};
use crate::erase_slots::{completed_outcome, erase_banks, refresh_banks};
use crate::erasure_not_found::{close_not_found, refuse_not_found};
use crate::subject_bank_coordination::preflight_erase_request;
use crate::subject_peer::{peer_row_settled, row_of};
use crate::subject_request::{RequestScope, SubjectRequestRecord};
use crate::subject_request_events::ProtectedAction;
use crate::subject_request_store_wiring::{peer_row_closure_facts, row_to_record};
use clio_store::{
    DurableRequestStore, LocalEventIntent, LocalEventState, LocalEventStore, LocalEventView,
    PeerActionRow, PeerActionStore, VALUES_KEPT,
};
use clio_types::{AmError, ErrorCode};

/// The outcome text recorded when the erasure's outstanding work is done.
pub(crate) const OUTCOME_COMPLETED: &str = "erasure completed";
/// The outcome text recorded when reconciliation closes an action without
/// running an effect.
pub(crate) const OUTCOME_RECONCILED: &str = "reconciled without an effect";

/// The status the erasure workflow reports for a complete run.
pub(crate) const STATUS_COMPLETED: &str = "COMPLETED";
/// The status the erasure workflow reports for an incomplete run.
pub(crate) const STATUS_PROCESSING: &str = "PROCESSING";

/// The durable action id one request's erasure is keyed by.
///
/// It is derived from the request id alone, so it is stable across retries
/// and carries no subject content.
#[must_use]
pub(crate) fn erasure_action_id(request_id: &str) -> String {
    format!("{}:{request_id}", ProtectedAction::Erasure.producer_id())
}

/// The request id an erasure action id was derived from, if it has the shape.
pub(crate) fn request_id_of(action_id: &str) -> Option<&str> {
    action_id
        .strip_prefix(ProtectedAction::Erasure.producer_id())
        .and_then(|rest| rest.strip_prefix(':'))
}

// The durable step state and its probes live in `erasure_step_probe` and are
// re-exported here so the retry's callers keep one path.
pub(crate) use crate::erasure_step_probe::{ErasureSteps, intent_scope, probe_erasure_steps};

/// Erase a confirmed request through its durable record, one durable intent,
/// and only the steps that are still pending.
///
/// The caller's actor is authorized before anything durable is written, so an
/// unprivileged call leaves no intent, no denial, and no key loss; an
/// unconfirmed call is refused just as early, before any intent is recorded.
/// The record is then loaded from the durable store and preflighted before any
/// write, and a missing row or a refusal changes nothing. One durable intent is
/// recorded under the request's erasure action id; an event that already
/// exists for that id with this erasure's kind in a non-denied state is a
/// resume, so a retry never rewrites the intent, while a same-id row of
/// another kind — or a denied row of this kind, because a denial is terminal —
/// refuses instead of mutating or resuming it. A concurrent caller that won
/// the intent write is judged by the same guard; a row still absent returns the
/// original intent error, so a failed intent refuses before the journal denial
/// and before any store effect. The step probes then decide what runs: when the
/// key destruction and the store work are already done, only the derived
/// refresh runs — over the erased subject's surviving identity rows, whose
/// memtree leaves must still be detached — and no destructive work repeats;
/// otherwise the effect runs once. An intent or a committed purge that names
/// another subject runs no step and leaves the event pending, because a request
/// id stays with the subject its first attempt named. The event
/// settles allowed only when the durable record's current action slots are
/// complete and every coordinating peer carries durable evidence — an
/// acknowledged row or a recorded deletion evidence; otherwise it stays
/// pending and the outcome reports processing, with the same status
/// vocabulary the erasure workflow uses. A hard effect error writes no
/// outcome: the action stays pending, so a later resume can still complete it.
/// The error is returned while no key is destroyed; after that, and for a
/// failed settle, the outcome reports processing with the error as its reason.
/// An erasure that finds nothing is no such error when no earlier attempt under
/// the id can have had an effect: the request names one subject, or this call
/// wrote the intent. It then closes the request, so no retry of the id erases
/// content that is written later. That close and
/// reconciliation's own settle are the only denied outcomes, and only when no
/// effect was observed.
///
/// # Errors
/// A refused actor, an unconfirmed call, a missing or undecodable row, a
/// preflight refusal, a failed intent write, or an erasure workflow failure
/// before any key is destroyed.
pub fn erase_confirmed_request(
    durable: &dyn DurableRequestStore,
    events: &dyn LocalEventStore,
    peers: &dyn PeerActionStore,
    request_id: &str,
    args: &EraseArgs<'_>,
    live_banks: &[String],
) -> Result<EraseOutcome, AmError> {
    authorize(args.ctx.actor)?;
    if !args.confirm {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            "erase_confirmed_request requires confirm=true; unconfirmed calls never mutate",
        ));
    }
    let row = durable.load(request_id)?.ok_or_else(|| {
        AmError::new(
            ErrorCode::NotFound,
            format!("no durable request {request_id}"),
        )
    })?;
    let record = row_to_record(&row)?;
    preflight_erase_request(args, &record, live_banks)?;
    let steps = match probe_erasure_steps(args, live_banks) {
        // No plan covers the confirmed banks: refused like the preflight,
        // before any intent.
        Err(err) if err.code == ErrorCode::Forbidden => return Err(err),
        steps => steps,
    };
    let scope = intent_scope(&record.scope, args);
    let action_id = erasure_action_id(request_id);
    let earlier = match ensure_erasure_intent(events, &action_id, args, &scope) {
        Ok(earlier) => earlier,
        Err(err) => {
            // An earlier run can have stopped between the two writes of its close.
            refuse_not_found(durable, events, request_id)?;
            return Err(err);
        }
    };
    let steps = steps?;
    if earlier
        .as_ref()
        .is_some_and(|event| steps.intent_names_another_subject(&event.scope, &record.scope, args))
    {
        return Ok(pending_outcome(args));
    }
    // Only the attempt that wrote the intent of a whole-bank request closes it.
    let may_close = earlier.is_none() || matches!(record.scope, RequestScope::Subject { .. });
    run_erasure_steps(durable, events, peers, args, live_banks, &steps, may_close)
}

/// Write the action's durable intent unless this action's event already exists.
/// Returns that earlier event, or nothing when this call wrote the intent, so no
/// earlier attempt ran under the id.
///
/// An existing event of this erasure's kind that is not denied is the resume
/// case: the intent is durable, so it is not rewritten. A denied row of this
/// kind refuses instead of resuming, because reconciliation denies only an
/// effect it could not observe and a denial is terminal; the row is never
/// rewritten. A same-id event of another kind refuses, so a foreign action row
/// is never mutated. A duplicate-intent failure is re-read and judged by the
/// same guard: a pending or allowed row of this erasure's kind is a concurrent
/// caller's win and resumes, a foreign kind or a denied row refuses as above,
/// and only a row still absent returns the original error. The event kind is the
/// erasure producer's own, so reconciliation finds the event by it, and `scope`
/// is the text of [`intent_scope`].
fn ensure_erasure_intent(
    events: &dyn LocalEventStore,
    action_id: &str,
    args: &EraseArgs<'_>,
    scope: &str,
) -> Result<Option<LocalEventView>, AmError> {
    let producer = ProtectedAction::Erasure.producer_id();
    if let Some(event) = find_action(events, action_id)? {
        return resume_intent_row(action_id, producer, &event).map(|()| Some(event));
    }
    let written = events.record_intent(&LocalEventIntent {
        action_id,
        actor: args.ctx.actor.as_str(),
        scope,
        kind: producer,
        event_time: args.timestamp,
    });
    match written {
        Ok(()) => Ok(None),
        // A concurrent caller may have won the write. The re-read row is judged
        // by the direct path's guard, so a denied or foreign winner refuses
        // here exactly as it does there; only a row still absent returns the
        // original write error.
        Err(err) => match find_action(events, action_id)? {
            Some(event) => resume_intent_row(action_id, producer, &event).map(|()| Some(event)),
            None => Err(err),
        },
    }
}

/// Judge an action row this id already holds: only a pending or allowed row of
/// this erasure's own kind may be resumed.
///
/// A denied row is terminal, and a row of another kind belongs to another
/// producer, so neither is ever resumed or rewritten, whether the row was
/// found on the direct path or after a lost duplicate-intent race.
fn resume_intent_row(
    action_id: &str,
    producer: &str,
    event: &LocalEventView,
) -> Result<(), AmError> {
    if event.kind != producer {
        return Err(AmError::new(
            ErrorCode::Internal,
            format!(
                "the erasure action id `{action_id}` is held by a `{}` event",
                event.kind
            ),
        ));
    }
    if event.state == LocalEventState::Denied {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            format!("the erasure action `{action_id}` is denied and is never resumed"),
        ));
    }
    Ok(())
}

/// The event row held by an action id, if one exists.
pub(crate) fn find_action(
    events: &dyn LocalEventStore,
    action_id: &str,
) -> Result<Option<LocalEventView>, AmError> {
    Ok(events
        .list_events()?
        .into_iter()
        .find(|event| event.action_id == action_id))
}

/// Whether every coordinating peer of an erasure is settled by durable
/// evidence.
///
/// A peer is settled only when its own durable action row carries the evidence
/// the completion gate accepts: the peer's acknowledgement, or its recorded
/// removal evidence with its proof reference. The row's state alone never
/// settles: a delivered row, a refusal without a disposition, an approved
/// retention, an unknown disposition, a removal evidence without its proof,
/// and a missing or foreign row all leave the peer unsettled, so completion
/// stays open until reconciliation or an explicit operator disposition.
pub(crate) fn peers_settled(record: &SubjectRequestRecord, rows: &[PeerActionRow]) -> bool {
    record
        .peers
        .keys()
        .all(|peer_id| peer_settled(record, peer_id, rows))
}

/// Whether one peer's own durable row carries the evidence completion needs.
fn peer_settled(record: &SubjectRequestRecord, peer_id: &str, rows: &[PeerActionRow]) -> bool {
    row_of(record, peer_id, rows).is_some_and(peer_row_settled)
}

/// Run the work a confirmed erasure still owes, then settle its event.
///
/// The erasure covers `banks`, the confirmed set. The caller supplies the step
/// probes it already read; a run over several slots reads each slot again, just
/// before it, to pass over a finished one. A committed purge whose tombstones name another subject keeps
/// the run pending with no outcome: the committed evidence binds the retry to
/// the subject the purge ran for, so neither the refresh nor a destructive
/// step may run for a subject it does not name. When nothing of the subject is
/// found, the request is closed before that error is returned, but only with
/// `may_close`: no earlier attempt under its id can have had an effect. Any
/// other hard effect error is returned with no outcome written. The workflow reports
/// `PROCESSING` itself when a failed effect has lost a key, and an error becomes
/// `PROCESSING` here when `steps` show a key lost earlier, or when the settle
/// fails after the effect. So an error can follow a key loss in two cases only:
/// it is a refusal (`Forbidden`), which is returned even after a loss, or
/// `steps` show no loss and the workflow cannot read the key state, which it
/// counts as no loss. Reconciliation reuses this run for the steps a restart
/// resumed.
pub(crate) fn run_erasure_steps(
    durable: &dyn DurableRequestStore,
    events: &dyn LocalEventStore,
    peers: &dyn PeerActionStore,
    args: &EraseArgs<'_>,
    banks: &[String],
    steps: &ErasureSteps,
    may_close: bool,
) -> Result<EraseOutcome, AmError> {
    if steps.names_another_subject() {
        // The committed purge names another subject: settling would report
        // another subject's effect for this retry, and running the refresh or
        // the effect would touch work the committed evidence never named.
        // Stay pending; a resume naming the purged subject still settles.
        return Ok(pending_outcome(args));
    }
    let ran = if steps.only_refresh_remains() {
        // The irreversible work and the store work are done: refresh the
        // derived structures and never repeat a destructive step.
        refresh_banks(args, &steps.slots, banks).and_then(|outcome| {
            // The flag comes too late for a request that is done.
            let kept = args.allow_unknown_subject && keeps_values(args)?;
            Ok(EraseOutcome {
                bank_values_kept: kept.then(|| VALUES_KEPT.to_owned()),
                ..outcome
            })
        })
    } else {
        erase_banks(args, banks)
    };
    let outcome = match ran {
        // A refusal is a decision about this call, and asks for a new request.
        Err(err) if steps.key_lost() && err.code != ErrorCode::Forbidden => {
            return Ok(completed_outcome(args, 0).stopped_by(&err));
        }
        Err(err) => {
            if may_close && err.code == ErrorCode::NotFound {
                close_not_found(durable, events, args.request_id)?;
            }
            return Err(err);
        }
        Ok(outcome) => outcome,
    };
    if outcome.status != STATUS_COMPLETED {
        return Ok(outcome);
    }
    let action_id = erasure_action_id(args.request_id);
    match settle_erasure(durable, events, peers, args.request_id, &action_id) {
        Ok(true) => {}
        Ok(false) => {
            return Ok(outcome.stopped_by(&AmError::new(
                ErrorCode::Forbidden,
                "the subject is erased here, but the request cannot complete: a peer or an action \
                 of it is still open, or its erasure was denied",
            )));
        }
        Err(err) => return Ok(outcome.stopped_by(&err)),
    }
    Ok(outcome)
}

/// The outcome of a retry that may not run for its subject: a committed purge or
/// the intent names another subject, or the intent names none and no purge names
/// this one.
///
/// The action stays pending with no outcome written, so the counts stay zero.
/// The processing status and the reason separate it from a completion.
fn pending_outcome(args: &EraseArgs<'_>) -> EraseOutcome {
    EraseOutcome {
        status: STATUS_PROCESSING.into(),
        unfinished_reason: Some(
            "this request id belongs to another subject, or its first subject is not on record; \
             nothing was erased for this subject, use a new request id for it"
                .into(),
        ),
        unfinished_code: Some(ErrorCode::InvalidArgument),
        ..completed_outcome(args, 0)
    }
}

/// Settle the event when the durable record's current slots allow completion.
///
/// The record is re-read, so a peer slot or a required action recorded while
/// the effect ran keeps the event pending instead of reporting a completion
/// the durable state cannot claim. The peer evidence is read from the durable
/// per-peer rows, so only an acknowledged row or a recorded removal evidence
/// with its proof settles a peer: a delivered row, an approved retention, an
/// unknown disposition, a removal evidence without its proof, and a missing
/// row keep the event pending, and an evidenced disposition recorded on a row
/// that refused earlier settles it here. The action row's own state is read
/// before the write, so a completion is never written over a denied row: a
/// denial is terminal and returns false. An allowed row already holds the
/// completion, so it returns true without a second write. A pending row is
/// completed and returns true. Every step run settles through this, so a
/// completed effect settles the same way however it is reached.
pub(crate) fn settle_erasure(
    durable: &dyn DurableRequestStore,
    events: &dyn LocalEventStore,
    peers: &dyn PeerActionStore,
    request_id: &str,
    action_id: &str,
) -> Result<bool, AmError> {
    let Some(row) = durable.load(request_id)? else {
        return Ok(false);
    };
    let record = row_to_record(&row)?;
    let rows = peers.load_for_request(request_id)?;
    if !completion_allowed(&record, &rows) {
        return Ok(false);
    }
    match find_action(events, action_id)? {
        // A denied row is terminal: no completion may be written over it.
        Some(event) if event.state == LocalEventState::Denied => Ok(false),
        // The allowed outcome was recorded already: nothing to write, and the
        // caller's completion stands.
        Some(event) if event.state == LocalEventState::Allowed => Ok(true),
        // A pending row is the only row the allowed outcome is written to; a
        // missing row is not the intent gate's case and errors below.
        _ => {
            events.record_outcome(action_id, false, OUTCOME_COMPLETED)?;
            Ok(true)
        }
    }
}

/// Whether every coordinating slot of the erasure is settled.
///
/// The durable peer rows are read twice and both reads must clear: the
/// evidence gate settles every frozen peer, and the same rows fold into the
/// closure facts the request outcome is computed from, where a retention, an
/// unknown disposition, and a missing row each leave an open removal action.
/// Only those facts are read here; the product path a request names is the
/// request ledger's own completion decision.
fn completion_allowed(record: &SubjectRequestRecord, rows: &[PeerActionRow]) -> bool {
    peers_settled(record, rows)
        && peer_row_closure_facts(record, rows, "")
            .inputs
            .open_copy_actions
            == 0
}

#[cfg(test)]
#[path = "erasure_retry_run_tests.rs"]
mod erasure_retry_run_tests;
