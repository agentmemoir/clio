// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module folds one stored request record into the separated status
//! report: its technical-completion field, its operator outcome, its pending
//! operator actions from the record, its copy rows, and its durable pending
//! local-event actions, its derived peer slots, and the retry report that wraps
//! the fold, also when the store cannot be read after a key is destroyed.
//!
//! ## Owns
//! - `TechnicalCompletion`, `RequestOutcome`, `PendingOperatorAction`,
//!   `RequestStatusReport`, and `RetryReport`
//! - `report_of`, its pending-event fold, and its state-to-field helpers
//! - `report_written`, the report after a verb wrote its change
//! - `read_retry` and `report_retry`, the reads around one erasure retry
//!
//! ## Does not own
//! - The request-verb sequencing over the stores (`subject_request_service.rs`)
//! - The record vocabulary and the record/row mapping
//!   (`subject_request_frozen.rs`, `subject_request_store_wiring.rs`)
//!
//! ## Boundary
//!
//! Changes to how a status report is folded from a record should normally
//! require changes here; changes to how the request verbs are sequenced should
//! not.
//!
//! Keep this module focused on folding one record into its report.

use crate::copy_disposition::CopyRequiredAction;
use crate::erase::{EraseArgs, EraseOutcome};
use crate::erasure_retry::{STATUS_COMPLETED, erasure_action_id, request_id_of};
use crate::erasure_step_probe::{committed_effects, erased_banks};
use crate::subject_peer::derived_peer_states;
use crate::subject_request::{
    FinalOutcome, PeerEnablement, PeerState, RequestActionKind, RequestActionState, RequestKind,
    RequestScope, RequestState, StateCategory, SubjectRequestRecord, VerificationResult,
};
use crate::subject_request_events::ProtectedAction;
use crate::subject_request_service::{SubjectRequestEnv, load_record};
use crate::subject_request_store_wiring::copy_row_disposition;
use clio_types::{AmError, ErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Whether the technical work of a request is done, separate from its outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TechnicalCompletion {
    /// The technical work is still running or has not started.
    Pending,
    /// The technical work is done.
    Complete,
    /// An exception left the technical state unknown.
    Unknown,
}

/// The operator-facing outcome of a request, separate from its technical work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestOutcome {
    /// The request is not final.
    Open,
    /// Every covered path is done.
    Completed,
    /// Some covered paths are done and some could not be.
    PartiallyCompleted,
    /// The request was denied.
    Refused,
    /// An exception stopped the request.
    Blocked,
}

/// One operator action the request still owes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingOperatorAction {
    /// The stable id of the owed action.
    pub action_id: String,
    /// The kind of action the request still owes, when a known kind names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<RequestActionKind>,
}

/// The separated status of one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RequestStatusReport {
    /// The durable request id.
    pub request_id: String,
    /// The kind of work the request covers.
    pub kind: RequestKind,
    /// The immutable scope the id is bound to.
    pub scope: RequestScope,
    /// The current request state.
    pub state: RequestState,
    /// Whether the technical work is done, separate from the outcome.
    pub technical_completion: TechnicalCompletion,
    /// The operator actions the request still owes.
    pub pending_operator_actions: Vec<PendingOperatorAction>,
    /// The operator-facing outcome, separate from the technical work.
    pub request_outcome: RequestOutcome,
    /// The peer state slots derived from the durable peer rows.
    pub peers: BTreeMap<String, PeerState>,
    /// Whether the request requires the frozen peer set.
    pub peer_enablement: PeerEnablement,
    /// The operator's identity-verification decision, once recorded.
    pub verification: Option<VerificationResult>,
    /// The operator-supplied deadline, once recorded.
    pub deadline: Option<String>,
    /// The approved retention exception, once recorded.
    pub exception: Option<String>,
    /// The error of the status read after a change that was made. The other
    /// fields are then what is known without that read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_unread_reason: Option<String>,
}

/// What one erasure retry did, with the effect counts it moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryReport {
    /// The status report folded after the retry.
    pub report: RequestStatusReport,
    /// The erasure action id, named only while that action was pending.
    pub action_id: Option<String>,
    /// The request's committed erasure tombstones before the retry.
    pub effects_before: usize,
    /// The request's committed erasure tombstones after the retry.
    pub effects_after: usize,
    /// The banks of the request whose key for the subject is destroyed.
    #[serde(default)]
    pub erased_banks: Vec<String>,
    /// Why the persona and attribute rows of the bank stay, when they do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_values_kept: Option<String>,
    /// The error that stopped the retry after a key was destroyed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unfinished_reason: Option<String>,
    /// The code of `unfinished_reason`. It is not serialized.
    #[serde(skip)]
    pub unfinished_code: Option<ErrorCode>,
}

/// Fold one stored record, its copy rows, and its peer rows into a report.
pub(crate) fn report_of(
    env: &SubjectRequestEnv<'_>,
    record: &SubjectRequestRecord,
) -> Result<RequestStatusReport, AmError> {
    let mut report = record_report(record);
    let pending = &mut report.pending_operator_actions;
    let copies = env.copies.load_all()?;
    for row in copies
        .iter()
        .filter(|row| row.request_id == record.request_id)
    {
        let disposition = copy_row_disposition(row)?;
        if disposition.is_open() {
            let kind = disposition
                .actions
                .iter()
                .find(|action| action.state == RequestActionState::Open)
                .map_or(RequestActionKind::Copy, |action| {
                    request_action_kind(action.kind)
                });
            pending.push(PendingOperatorAction {
                action_id: row.copy_id.clone(),
                kind: Some(kind),
            });
        }
    }
    pending.extend(pending_event_actions(env, &record.request_id)?);
    report.peers = derived_peer_states(record, &env.peers.load_for_request(&record.request_id)?);
    Ok(report)
}

/// The part of the report that `record` holds itself: no copy row, no pending
/// event, and the peers as the record froze them.
pub(crate) fn record_report(record: &SubjectRequestRecord) -> RequestStatusReport {
    RequestStatusReport {
        request_id: record.request_id.clone(),
        kind: record.kind,
        scope: record.scope.clone(),
        state: record.state.clone(),
        technical_completion: technical_completion(&record.state),
        pending_operator_actions: record
            .actions
            .iter()
            .filter(|(_, action)| action.state == RequestActionState::Open)
            .map(|(id, action)| PendingOperatorAction {
                action_id: id.clone(),
                kind: Some(action.kind),
            })
            .collect(),
        request_outcome: request_outcome(&record.state),
        peers: record.peers.clone(),
        peer_enablement: record.peer_enablement,
        verification: record.verification,
        deadline: record.deadline.clone(),
        exception: record.exception.clone(),
        report_unread_reason: None,
    }
}

/// The report of the request after a verb made its change, which left the request
/// as `written`.
///
/// The change is saved, so a read that fails here is no error of the verb: the
/// report is then only what the record holds, and it names the failure.
pub(crate) fn report_written(
    env: &SubjectRequestEnv<'_>,
    written: SubjectRequestRecord,
) -> RequestStatusReport {
    let (record, report) = match load_record(env, &written.request_id) {
        Ok(stored) => {
            let report = report_of(env, &stored);
            (stored, report)
        }
        Err(err) => (written, Err(err)),
    };
    report.unwrap_or_else(|err| RequestStatusReport {
        report_unread_reason: Some(err.to_string()),
        ..record_report(&record)
    })
}

/// Read what a retry over `banks` reports beside `report`, with both effect counts
/// as they are now.
///
/// # Errors
/// Storage or key-store failures.
pub(crate) fn read_retry(
    env: &SubjectRequestEnv<'_>,
    report: RequestStatusReport,
    args: &EraseArgs<'_>,
    banks: &[String],
) -> Result<RetryReport, AmError> {
    let action = erasure_action_id(&report.request_id);
    let pending = env.events.pending_actions()?;
    let effects = committed_effects(args.store, banks, &report.request_id)?;
    Ok(RetryReport {
        report,
        action_id: pending.into_iter().find(|id| *id == action),
        effects_before: effects,
        effects_after: effects,
        erased_banks: erased_banks(args.store, banks, args.subject_id)?,
        bank_values_kept: None,
        unfinished_reason: None,
        unfinished_code: None,
    })
}

/// The report of a retry that ended with `outcome`, from the reads around it.
///
/// When the read `after` failed, the answer is `before` with what `outcome`
/// changed, and the failure is its `report_unread_reason`: an error would deny
/// what the run did.
///
/// # Errors
/// The failure of the read `after` when the run did not finish and gives no
/// reason, so an unfinished run never answers as a finished one.
pub(crate) fn report_retry(
    before: RetryReport,
    outcome: EraseOutcome,
    after: Result<RetryReport, AmError>,
) -> Result<RetryReport, AmError> {
    let err = match after {
        Ok(after) => {
            return Ok(RetryReport {
                action_id: before.action_id,
                effects_before: before.effects_before,
                bank_values_kept: outcome.bank_values_kept,
                unfinished_reason: outcome.unfinished_reason,
                unfinished_code: outcome.unfinished_code,
                ..after
            });
        }
        Err(err) => err,
    };
    let erased: BTreeSet<String> = before
        .erased_banks
        .into_iter()
        .chain(outcome.erased_banks)
        .collect();
    let finished = outcome.status == STATUS_COMPLETED;
    if !finished && outcome.unfinished_reason.is_none() {
        return Err(err);
    }
    let mut report = before.report;
    report.report_unread_reason = Some(err.to_string());
    let action_id = erasure_action_id(&report.request_id);
    let pending = &mut report.pending_operator_actions;
    pending.retain(|action| action.action_id != action_id);
    if !finished {
        pending.push(PendingOperatorAction {
            action_id,
            kind: None,
        });
    }
    Ok(RetryReport {
        report,
        action_id: before.action_id,
        effects_before: before.effects_before,
        effects_after: before.effects_before + outcome.tombstones_written,
        erased_banks: erased.into_iter().collect(),
        bank_values_kept: outcome.bank_values_kept,
        unfinished_reason: outcome.unfinished_reason,
        unfinished_code: outcome.unfinished_code,
    })
}

/// The durable pending local-event actions bound to one request.
///
/// An erasure action id carries its request id, and a peer-denial event's scope
/// is its request id, so each pending action joins to its request the same way
/// the restart reconciliation joins it. An action of any other producer, or one
/// bound to another request, is left out. No `RequestActionKind` names an
/// erasure, so the erasure action's kind is left unknown (`None`), and a peer
/// denial reuses `Delivery`, the kind that names a result delivered to the
/// covered peers.
fn pending_event_actions(
    env: &SubjectRequestEnv<'_>,
    request_id: &str,
) -> Result<Vec<PendingOperatorAction>, AmError> {
    let pending = env.events.pending_actions()?;
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let events = env.events.list_events()?;
    let mut actions = Vec::new();
    for action_id in pending {
        let Some(event) = events.iter().find(|event| event.action_id == action_id) else {
            continue;
        };
        if event.kind == ProtectedAction::Erasure.producer_id()
            && request_id_of(&action_id) == Some(request_id)
        {
            actions.push(PendingOperatorAction {
                action_id,
                kind: None,
            });
        } else if event.kind == ProtectedAction::PeerDenial.producer_id()
            && event.scope == request_id
        {
            actions.push(PendingOperatorAction {
                action_id,
                kind: Some(RequestActionKind::Delivery),
            });
        }
    }
    Ok(actions)
}

fn technical_completion(state: &RequestState) -> TechnicalCompletion {
    match state.category() {
        StateCategory::Working => TechnicalCompletion::Pending,
        StateCategory::TechnicalCompletion | StateCategory::OperatorAction => {
            TechnicalCompletion::Complete
        }
        StateCategory::Exception => TechnicalCompletion::Unknown,
        StateCategory::FinalOutcome => TechnicalCompletion::Complete,
    }
}

fn request_outcome(state: &RequestState) -> RequestOutcome {
    match state {
        RequestState::Final(FinalOutcome::Completed) => RequestOutcome::Completed,
        RequestState::Final(FinalOutcome::PartiallyCompleted) => RequestOutcome::PartiallyCompleted,
        RequestState::Refused { .. } => RequestOutcome::Refused,
        RequestState::Blocked { .. } => RequestOutcome::Blocked,
        _ => RequestOutcome::Open,
    }
}

fn request_action_kind(kind: CopyRequiredAction) -> RequestActionKind {
    match kind {
        CopyRequiredAction::Erase | CopyRequiredAction::Remove => RequestActionKind::Copy,
        CopyRequiredAction::Delivery => RequestActionKind::Delivery,
        CopyRequiredAction::Notice => RequestActionKind::Notice,
    }
}

#[cfg(test)]
#[path = "subject_request_service_report_tests.rs"]
mod subject_request_service_report_tests;

#[cfg(test)]
#[path = "subject_request_service_unread_tests.rs"]
mod subject_request_service_unread_tests;
