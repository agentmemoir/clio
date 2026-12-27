// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the request facade's status fold:
//! each request state's separated technical-completion and outcome fields, the
//! pending operator actions from the record and its copy rows, the derived peer
//! slots, and the `snake_case` field names.
//!
//! ## Owns
//! - The status-fold assertions over `report_of`
//! - The open-copy-row assertion the fold needs
//!
//! ## Does not own
//! - The facade under test (`subject_request_service.rs`,
//!   `subject_request_report.rs`)
//! - The shared store, record, and copy-row fixtures
//!   (`subject_request_service_fixtures.rs`)
//! - The retry assertions (`subject_request_service_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when the report's field mapping, its pending-action fold, or
//! its peer fold changes.
//!
//! Test-only. Never compiled into production builds.

use crate::erase::EraseOutcome;
use crate::erasure_retry::erasure_action_id;
use crate::subject_peer::{record_disposition, snapshot_peers};
use crate::subject_request::{
    FinalOutcome, PeerEnablement, PeerState, RequestAction, RequestActionKind, RequestActionState,
    RequestKind, RequestState, SubjectRequestLedger,
};
use crate::subject_request_events::ProtectedAction;
use crate::subject_request_report::{
    PendingOperatorAction, RequestOutcome, RetryReport, TechnicalCompletion, report_of,
    report_retry,
};
use crate::subject_request_service_fixtures::{NOW, copy_row, env, record, scope, store};
use crate::subject_request_store_wiring::record_to_row;
use clio_store::{CopyInventoryStore, LocalEventIntent, PeerActionDisposition};
use clio_types::{AmError, ErrorCode};

/// The status fold maps each request state onto both separated fields.
#[test]
fn report_of_maps_each_state_to_completion_and_outcome() {
    let store = store();
    let env = env(&store);
    let cases = [
        (
            RequestState::Received,
            TechnicalCompletion::Pending,
            RequestOutcome::Open,
        ),
        (
            RequestState::InProgress,
            TechnicalCompletion::Pending,
            RequestOutcome::Open,
        ),
        (
            RequestState::TechnicalComplete,
            TechnicalCompletion::Complete,
            RequestOutcome::Open,
        ),
        (
            RequestState::AwaitingOperator,
            TechnicalCompletion::Complete,
            RequestOutcome::Open,
        ),
        (
            RequestState::Blocked {
                reason: "blocked".to_owned(),
            },
            TechnicalCompletion::Unknown,
            RequestOutcome::Blocked,
        ),
        (
            RequestState::Final(FinalOutcome::Completed),
            TechnicalCompletion::Complete,
            RequestOutcome::Completed,
        ),
        (
            RequestState::Final(FinalOutcome::PartiallyCompleted),
            TechnicalCompletion::Complete,
            RequestOutcome::PartiallyCompleted,
        ),
        (
            RequestState::Refused {
                rationale: "denied".to_owned(),
            },
            TechnicalCompletion::Complete,
            RequestOutcome::Refused,
        ),
    ];
    for (state, completion, outcome) in cases {
        let label = format!("{state:?}");
        let report = report_of(&env, &record("req-map", state)).expect("report");
        assert_eq!(
            report.technical_completion, completion,
            "technical completion for {label}"
        );
        assert_eq!(report.request_outcome, outcome, "outcome for {label}");
    }
}

/// The status fold copies the request identity and the null fields through.
#[test]
fn report_of_carries_the_record_identity() {
    let store = store();
    let env = env(&store);
    let mut source = record("req-identity", RequestState::InProgress);
    source.verification = None;
    source.deadline = Some("2026-02-01T00:00:00Z".to_owned());
    source.exception = Some("retention approved".to_owned());
    let report = report_of(&env, &source).expect("report");
    assert_eq!(report.request_id, "req-identity");
    assert_eq!(report.kind, RequestKind::Erasure);
    assert_eq!(report.scope, scope());
    assert_eq!(report.state, RequestState::InProgress);
    assert_eq!(report.deadline.as_deref(), Some("2026-02-01T00:00:00Z"));
    assert_eq!(report.exception.as_deref(), Some("retention approved"));
    assert_eq!(report.peer_enablement, PeerEnablement::NotApplicable);
    assert!(report.peers.is_empty());
}

/// Only open actions of the record are pending, in action-id order.
#[test]
fn report_of_lists_open_record_actions_only() {
    let store = store();
    let env = env(&store);
    let mut source = record("req-actions", RequestState::InProgress);
    source.actions.insert(
        "act-open".to_owned(),
        RequestAction {
            kind: RequestActionKind::Copy,
            state: RequestActionState::Open,
        },
    );
    source.actions.insert(
        "act-closed".to_owned(),
        RequestAction {
            kind: RequestActionKind::Notice,
            state: RequestActionState::Closed,
        },
    );
    let report = report_of(&env, &source).expect("report");
    assert_eq!(
        report.pending_operator_actions,
        vec![PendingOperatorAction {
            action_id: "act-open".to_owned(),
            kind: Some(RequestActionKind::Copy),
        }]
    );
}

/// An open stored copy row is a pending action; a done row is not.
#[test]
fn report_of_lists_open_copy_rows_only() {
    let store = store();
    let env = env(&store);
    CopyInventoryStore::save(
        &store,
        &copy_row("copy-open", "req-copy", "pending", Some("gap")),
    )
    .expect("save the open copy");
    CopyInventoryStore::save(&store, &copy_row("copy-done", "req-copy", "done", None))
        .expect("save the done copy");
    let report = report_of(&env, &record("req-copy", RequestState::InProgress)).expect("report");
    assert_eq!(
        report.pending_operator_actions,
        vec![PendingOperatorAction {
            action_id: "copy-open".to_owned(),
            kind: Some(RequestActionKind::Copy),
        }]
    );
}

/// A durable pending local event bound to the request is a pending action; one
/// bound to another request is never listed.
#[test]
fn report_of_lists_pending_local_event_actions_of_this_request_only() {
    let store = store();
    let env = env(&store);
    let request_id = "req-events";
    let mine = erasure_action_id(request_id);
    let theirs = erasure_action_id("req-other");
    for action_id in [&mine, &theirs] {
        env.events
            .record_intent(&LocalEventIntent {
                action_id: action_id.as_str(),
                actor: "harness",
                scope: ProtectedAction::Erasure.producer_id(),
                kind: ProtectedAction::Erasure.producer_id(),
                event_time: NOW,
            })
            .expect("record the pending intent");
    }
    let report = report_of(&env, &record(request_id, RequestState::InProgress)).expect("report");
    assert_eq!(
        report.pending_operator_actions,
        vec![PendingOperatorAction {
            action_id: mine,
            kind: None,
        }]
    );
    assert!(
        !report
            .pending_operator_actions
            .iter()
            .any(|action| action.action_id == theirs),
        "another request's pending action is never listed"
    );
}

/// The peer slots are derived from the durable rows, not the frozen snapshot.
#[test]
fn report_of_derives_peer_slots_from_durable_rows() {
    let store = store();
    let env = env(&store);
    let mut ledger = SubjectRequestLedger::new();
    ledger
        .register_with_enablement(
            "req-peer",
            RequestKind::Erasure,
            &scope(),
            PeerEnablement::Required,
            &["peer-1"],
            &[],
        )
        .expect("register the peer request");
    let source = ledger.record("req-peer").cloned().expect("peer record");
    env.durable
        .save(&record_to_row(&source))
        .expect("persist the peer request");
    snapshot_peers(env.peers, &source).expect("snapshot the peer");
    record_disposition(
        env.peers,
        "req-peer",
        "peer-1",
        PeerActionDisposition::RemovalEvidence,
        Some("proof"),
    )
    .expect("record the peer disposition");
    let report = report_of(&env, &source).expect("report");
    assert_eq!(report.peers.get("peer-1"), Some(&PeerState::Disposed));
}

/// The serialized report carries the three required `snake_case` field names.
#[test]
fn report_serializes_the_separated_field_names() {
    let store = store();
    let env = env(&store);
    let report = report_of(&env, &record("req-json", RequestState::InProgress)).expect("report");
    let value = serde_json::to_value(&report).expect("serialize the report");
    for key in [
        "technical_completion",
        "pending_operator_actions",
        "request_outcome",
    ] {
        assert!(
            value.get(key).is_some(),
            "the report must carry the field {key}"
        );
    }
}

/// The report of a retry that ended with `status` and erased `banks`, when the
/// store cannot be read after it and `bank-0` lost its key before it if `earlier`.
fn report_unread(status: &str, banks: &[&str], earlier: bool) -> Result<RetryReport, AmError> {
    let store = store();
    let before = RetryReport {
        report: report_of(
            &env(&store),
            &record("req-unread", RequestState::InProgress),
        )?,
        action_id: None,
        effects_before: 1,
        effects_after: 1,
        erased_banks: earlier.then(|| "bank-0".to_owned()).into_iter().collect(),
        unfinished_reason: None,
        unfinished_code: None,
        report_unread_reason: None,
    };
    let outcome = EraseOutcome {
        status: status.to_owned(),
        request_id: "req-unread".to_owned(),
        subject_hash: "hash".to_owned(),
        shredded_at: NOW.to_owned(),
        item_count: 0,
        tombstones_written: 2,
        vectors_purged: 0,
        assoc_edges_purged: 0,
        memtree_nodes_refreshed: 0,
        triples_purged: 0,
        derived_items_purged: 0,
        persona_context_rows_purged: 0,
        unfinished_reason: None,
        unfinished_code: None,
        erased_banks: banks.iter().map(|bank| (*bank).to_owned()).collect(),
    };
    let unread = AmError::new(ErrorCode::Internal, "the read failed");
    report_retry(before, outcome, Err(unread))
}

/// A read that fails after the run says that the report is unread, not that the
/// erasure is unfinished, and the report keeps what the run did. The erasure
/// action is pending unless the run settled it.
#[test]
fn a_failed_read_after_the_run_is_an_unread_report() {
    let settled = report_unread("COMPLETED", &["bank-a"], true).expect("a report");
    assert_eq!(settled.unfinished_reason, None);
    let reason = settled.report_unread_reason.expect("a reason");
    assert!(reason.contains("the read failed"), "{reason}");
    assert_eq!(settled.erased_banks, ["bank-0", "bank-a"]);
    assert_eq!((settled.effects_before, settled.effects_after), (1, 3));
    assert_eq!(settled.report.pending_operator_actions, []);

    let stopped = report_unread("PROCESSING", &[], true).expect("a report");
    assert_eq!(stopped.erased_banks, ["bank-0"]);
    assert_eq!(
        stopped.report.pending_operator_actions,
        [PendingOperatorAction {
            action_id: erasure_action_id("req-unread"),
            kind: None,
        }]
    );
}

/// A run that finished is never an error, also when it found no key to destroy.
#[test]
fn a_failed_read_after_a_finished_run_without_a_key_is_a_report() {
    let settled = report_unread("COMPLETED", &[], false).expect("a report");
    assert_eq!(settled.unfinished_reason, None);
    assert!(settled.report_unread_reason.is_some());
}

/// The same failure with no key loss and no finished run stays an error.
#[test]
fn a_failed_read_without_a_key_loss_is_an_error() {
    let err = report_unread("PROCESSING", &[], false).expect_err("an error");
    assert_eq!(err.message, "the read failed");
}
