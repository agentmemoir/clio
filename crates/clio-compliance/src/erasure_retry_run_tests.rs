// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the coverage of one run of a confirmed
//! erasure: what refuses it, what resumes it, and how its end is settled.
//!
//! ## Owns
//! - The refusals before the intent and the guard of a resumed intent
//! - The outcome of a run after a key loss, for another subject, and with an
//!   open peer
//!
//! ## Does not own
//! - The run itself (`erasure_retry.rs`) and its fixture
//!   (`erasure_retry_tests.rs`)
//! - The close of a not-found erasure (`erasure_not_found_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a run starts without its guards or settles an erasure
//! that is not finished.
//!
//! Test-only. Never compiled into production builds.

use crate::erase::{EraseArgs, EraseOutcome, EraseVecSink};
use crate::erasure_reconcile::erasure_retry_reconcile_tests::record_erasure_intent;
use crate::erasure_retry::{
    ErasureSteps, OUTCOME_COMPLETED, STATUS_COMPLETED, STATUS_PROCESSING, erase_confirmed_request,
    erasure_action_id, find_action, request_id_of, resume_intent_row, run_erasure_steps,
    settle_erasure,
};
use crate::export_subject_scenarios_tests::FaultEvents;
use crate::subject_request::{PeerState, RequestScope, RequestState};
use crate::subject_request_store_wiring::erasure_retry_tests::{Attempt, load_row, persisted};
use crate::subject_request_store_wiring::row_to_record;
use crate::subject_request_store_wiring::subject_request_store_wiring_tests::{
    open_sqlite, persist, started_record, wiring_item,
};
use crate::test_unique::unique;
use clio_store::{LocalEventIntent, LocalEventState, LocalEventStore, SqliteStore, Store};
use clio_types::{Actor, AmError, ErrorCode};

fn erase(attempt: &Attempt, store: &SqliteStore) -> Result<EraseOutcome, AmError> {
    let (ctx, sink) = (attempt.ctx(), EraseVecSink::default());
    let args = attempt.args(store, &ctx, &sink);
    run(attempt, store, store, &args)
}

fn run(
    attempt: &Attempt,
    store: &SqliteStore,
    events: &dyn LocalEventStore,
    args: &EraseArgs<'_>,
) -> Result<EraseOutcome, AmError> {
    let banks = [attempt.bank.clone()];
    erase_confirmed_request(store, events, store, args.request_id, args, &banks)
}

fn seed(attempt: &Attempt, store: &SqliteStore, subject: &str) {
    store
        .create_memory_item(&wiring_item(&attempt.bank, subject), "tester")
        .expect("seed an item");
}

#[test]
fn an_action_id_gives_its_request_back() {
    let action_id = erasure_action_id("a:b");
    assert_eq!(request_id_of(&action_id), Some("a:b"));
    assert_eq!(request_id_of("a:b"), None);
}

#[test]
fn only_an_open_row_of_the_same_kind_is_resumed() {
    let (_attempt, store) = persisted();
    store
        .record_intent(&LocalEventIntent {
            action_id: "action",
            actor: "harness",
            scope: "erasure",
            kind: "erasure",
            event_time: "2026-06-01T00:00:00Z",
        })
        .unwrap();
    let row = || find_action(&store, "action").unwrap().unwrap();
    resume_intent_row("action", "erasure", &row()).unwrap();
    let foreign = resume_intent_row("action", "export", &row()).unwrap_err();
    assert_eq!(foreign.code, ErrorCode::Internal);

    store.record_outcome("action", true, "denied").unwrap();
    let denied = resume_intent_row("action", "erasure", &row()).unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
}

/// A call without the privilege, the confirmation, the request or a durable
/// intent leaves no action.
#[test]
fn a_refused_call_leaves_no_action() {
    let (attempt, store) = persisted();
    seed(&attempt, &store, &attempt.subject);
    let sink = EraseVecSink::default();
    let ctx = attempt.ctx();
    let mut user = attempt.ctx();
    user.actor = Actor::User;
    let args = || attempt.args(&store, &ctx, &sink);
    let unprivileged = EraseArgs {
        ctx: &user,
        ..args()
    };
    let unconfirmed = EraseArgs {
        confirm: false,
        ..args()
    };
    let unknown = EraseArgs {
        request_id: "unknown",
        ..args()
    };
    let no_intent = FaultEvents::intent_fails();
    let cases: [(&EraseArgs<'_>, &dyn LocalEventStore, ErrorCode); 4] = [
        (&unprivileged, &store, ErrorCode::Forbidden),
        (&unconfirmed, &store, ErrorCode::Forbidden),
        (&unknown, &store, ErrorCode::NotFound),
        (&args(), &no_intent, ErrorCode::Internal),
    ];
    for (args, events, code) in cases {
        let err = run(&attempt, &store, events, args).unwrap_err();
        assert_eq!(err.code, code, "{}", err.message);
    }
    assert_eq!(store.list_events().unwrap(), []);
    assert!(!attempt.journal.exists());
}

/// A finished run settles its action once, and a repeat only refreshes.
#[test]
fn a_finished_run_settles_its_action_and_a_repeat_keeps_it() {
    let (attempt, store) = persisted();
    seed(&attempt, &store, &attempt.subject);
    for _ in 0..2 {
        assert_eq!(erase(&attempt, &store).unwrap().status, STATUS_COMPLETED);
        let action = find_action(&store, &erasure_action_id(&attempt.request_id))
            .unwrap()
            .unwrap();
        assert_eq!(action.state, LocalEventState::Allowed);
        assert_eq!(action.result.as_deref(), Some(OUTCOME_COMPLETED));
    }
}

/// After a key loss, an erasure that finds nothing more is unfinished work. It
/// does not close the request.
#[test]
fn an_error_after_a_key_loss_is_unfinished_and_keeps_the_request_open() {
    let (attempt, store) = persisted();
    record_erasure_intent(&store, &attempt.request_id);
    let (ctx, sink) = (attempt.ctx(), EraseVecSink::default());
    let args = attempt.args(&store, &ctx, &sink);
    let steps = ErasureSteps {
        slots: Vec::new(),
        states: Vec::new(),
        close_shared: true,
        shared_destroyed: true,
    };
    let banks = [attempt.bank.clone()];
    let outcome = run_erasure_steps(&store, &store, &store, &args, &banks, &steps, true).unwrap();
    assert_eq!(outcome.status, STATUS_PROCESSING);
    assert_eq!(outcome.unfinished_code, Some(ErrorCode::NotFound));
    let record = row_to_record(&load_row(&store, &attempt.request_id)).unwrap();
    assert_eq!(record.state, RequestState::InProgress);
    assert_eq!(store.pending_actions().unwrap().len(), 1);
}

/// A request for a whole bank that erased one subject erases no second one.
#[test]
fn a_request_that_erased_one_subject_erases_no_other() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    let scope = RequestScope::Bank {
        bank_id: attempt.bank.clone(),
    };
    persist(&store, &started_record(&attempt.request_id, &scope));
    seed(&attempt, &store, &attempt.subject);
    assert_eq!(erase(&attempt, &store).unwrap().status, STATUS_COMPLETED);

    attempt.subject = unique("second-subject");
    seed(&attempt, &store, &attempt.subject);
    let second = erase(&attempt, &store).unwrap();
    assert_eq!(second.status, STATUS_PROCESSING);
    assert_eq!(second.unfinished_code, Some(ErrorCode::InvalidArgument));
}

/// A failed outcome write and a denied action both leave the erasure
/// unfinished, never complete.
#[test]
fn an_erasure_whose_outcome_is_not_saved_is_unfinished() {
    let (attempt, store) = persisted();
    seed(&attempt, &store, &attempt.subject);
    let (ctx, sink) = (attempt.ctx(), EraseVecSink::default());
    let args = attempt.args(&store, &ctx, &sink);
    let failing = FaultEvents::outcome_fails_over(&store);
    let unsaved = run(&attempt, &store, &failing, &args).unwrap();
    assert_eq!(unsaved.status, STATUS_PROCESSING);
    assert_eq!(unsaved.unfinished_code, Some(ErrorCode::Internal));

    let action = erasure_action_id(&attempt.request_id);
    store.record_outcome(&action, true, "denied").unwrap();
    assert!(!settle_erasure(&store, &store, &store, &attempt.request_id, &action).unwrap());
    assert!(!settle_erasure(&store, &store, &store, "unknown", &action).unwrap());
}

/// A peer without evidence keeps the erasure unfinished and its action pending.
#[test]
fn an_open_peer_keeps_the_erasure_unfinished() {
    let attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    let mut record = started_record(&attempt.request_id, &attempt.scope);
    record.peers.insert(unique("peer"), PeerState::Pending);
    persist(&store, &record);
    seed(&attempt, &store, &attempt.subject);
    let outcome = erase(&attempt, &store).unwrap();
    assert_eq!(outcome.status, STATUS_PROCESSING);
    assert_eq!(outcome.unfinished_code, Some(ErrorCode::Forbidden));
    assert_eq!(store.pending_actions().unwrap().len(), 1);
}
