// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the coverage of a not-found erasure: it closes
//! its request, and no later use of the request id erases anything.
//!
//! ## Owns
//! - The scenarios, written once for both backends, and their SQLite runs
//! - The faults between the two writes of the close
//!
//! ## Does not own
//! - The Postgres runs of the scenarios (`erasure_not_found_pg_tests.rs`)
//! - The scenario fixture (`erasure_retry_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a request that found nothing stays open, or when its id
//! can still erase content that is written later.
//!
//! Test-only. Never compiled into production builds.

use crate::erase::{EraseOutcome, EraseVecSink};
use crate::erasure_not_found::{OUTCOME_NOT_FOUND, close_not_found};
use crate::erasure_reconcile::erasure_retry_reconcile_tests::{
    record_erasure_intent, resume_facts,
};
use crate::erasure_reconcile::reconcile_erasure_actions;
use crate::erasure_retry::{
    OUTCOME_COMPLETED, erase_confirmed_request, erasure_action_id, find_action,
};
use crate::export_subject_scenarios_tests::FaultEvents;
use crate::subject_request::{PeerEnablement, RequestKind, RequestState, SubjectRequestRecord};
use crate::subject_request_service::{SubjectRequestEnv, open, peer_retry, retry_erasure};
use crate::subject_request_store_wiring::erasure_retry_tests::{Attempt, persisted};
use crate::subject_request_store_wiring::row_to_record;
use crate::subject_request_store_wiring::subject_request_store_wiring_tests::{
    persist, started_record, wiring_item,
};
use crate::test_unique::unique;
use clio_store::{
    ComplianceStore, CopyInventoryStore, DurableRequestStore, LocalEventState, LocalEventStore,
    PeerActionStore, Store,
};
use clio_types::{AmError, ErrorCode};

/// Every store trait the request flow uses, on one backend.
pub(crate) trait Backend:
    ComplianceStore
    + Store
    + DurableRequestStore
    + LocalEventStore
    + PeerActionStore
    + CopyInventoryStore
{
}

impl<S> Backend for S where
    S: ComplianceStore
        + Store
        + DurableRequestStore
        + LocalEventStore
        + PeerActionStore
        + CopyInventoryStore
{
}

fn erase_over(
    attempt: &Attempt,
    store: &impl Backend,
    events: &dyn LocalEventStore,
) -> Result<EraseOutcome, AmError> {
    let (ctx, sink) = (attempt.ctx(), EraseVecSink::default());
    let args = attempt.args(store, &ctx, &sink);
    let banks = [attempt.bank.clone()];
    erase_confirmed_request(store, events, store, &attempt.request_id, &args, &banks)
}

fn erase(attempt: &Attempt, store: &impl Backend) -> Result<EraseOutcome, AmError> {
    erase_over(attempt, store, store)
}

fn state(attempt: &Attempt, store: &impl Backend) -> RequestState {
    let row = DurableRequestStore::load(store, &attempt.request_id)
        .expect("load")
        .expect("row exists");
    row_to_record(&row).expect("the row decodes").state
}

/// The request is refused, its action ended as not found, and the erasure
/// journal holds no denial.
fn assert_closed(attempt: &Attempt, store: &impl Backend) {
    let refused = RequestState::Refused {
        rationale: OUTCOME_NOT_FOUND.to_owned(),
    };
    assert_eq!(state(attempt, store), refused);
    let action = find_action(store, &erasure_action_id(&attempt.request_id))
        .expect("events")
        .expect("the action exists");
    assert_eq!(action.state, LocalEventState::Denied);
    assert_eq!(action.result.as_deref(), Some(OUTCOME_NOT_FOUND));
    assert_eq!(store.pending_actions().expect("pending"), [""; 0]);
    assert!(!attempt.journal.exists(), "nothing is denied");
}

fn write_later(attempt: &Attempt, store: &impl Backend) {
    store
        .create_memory_item(&wiring_item(&attempt.bank, &attempt.subject), "tester")
        .expect("the subject can still be written");
}

fn assert_content_kept(attempt: &Attempt, store: &impl Backend) {
    let (bank, subject) = (&attempt.bank, &attempt.subject);
    assert_eq!(store.list_subject_items(bank, subject).unwrap().len(), 1);
    assert!(!store.subject_dek_destroyed(bank, subject).unwrap());
    assert!(!attempt.journal.exists(), "nothing is denied");
}

/// An erasure that finds nothing closes its request. Content written after it
/// survives a retry, a replayed open and a peer retry of that id, and a new
/// request erases it.
pub(crate) fn not_found_closes_the_request(attempt: &mut Attempt, store: &impl Backend) {
    let missing = erase(attempt, store).expect_err("nothing to erase");
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_closed(attempt, store);

    write_later(attempt, store);
    let env = SubjectRequestEnv {
        durable: store,
        events: store,
        peers: store,
        copies: store,
        audit: store,
    };
    let (ctx, sink) = (attempt.ctx(), EraseVecSink::default());
    let id = attempt.request_id.clone();
    let replayed = open(
        &env,
        &ctx,
        &id,
        RequestKind::Erasure,
        &attempt.scope,
        PeerEnablement::NotApplicable,
        &[],
        &[],
        None,
        None,
    )
    .expect("the replay reports the stored request");
    assert!(matches!(replayed.state, RequestState::Refused { .. }));
    let args = attempt.args(store, &ctx, &sink);
    let banks = [attempt.bank.clone()];
    let refused = retry_erasure(&env, &ctx, &id, &args, &banks).expect_err("the id is closed");
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(
        refused.message,
        "the confirmed request is not in progress, so it authorizes no erasure"
    );
    peer_retry(&env, &ctx, &id, &attempt.env(store, store, &sink)).expect("nothing is pending");
    assert_closed(attempt, store);
    assert_content_kept(attempt, store);

    attempt.request_id = unique("req-new");
    persist(store, &started_record(&attempt.request_id, &attempt.scope));
    let erased = erase(attempt, store).expect("a new request erases");
    assert_eq!(erased.status, "COMPLETED");
}

/// A close that stopped after its first write is finished by the next retry,
/// which erases nothing.
pub(crate) fn a_half_closed_request_is_closed_by_a_retry(attempt: &Attempt, store: &impl Backend) {
    let failing = FaultEvents::outcome_fails_over(store);
    let err = erase_over(attempt, store, &failing).expect_err("the close fails");
    assert_eq!(err.code, ErrorCode::Internal, "not reported as not found");
    assert_eq!(state(attempt, store), RequestState::InProgress);

    let action = erasure_action_id(&attempt.request_id);
    store
        .record_outcome(&action, true, OUTCOME_NOT_FOUND)
        .expect("the first write of the close");
    write_later(attempt, store);
    let refused = erase(attempt, store).expect_err("the action is closed");
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_closed(attempt, store);
    assert_content_kept(attempt, store);
}

#[test]
fn sqlite_not_found_closes_the_request() {
    let (mut attempt, store) = persisted();
    not_found_closes_the_request(&mut attempt, &store);
}

#[test]
fn sqlite_a_half_closed_request_is_closed_by_a_retry() {
    let (attempt, store) = persisted();
    a_half_closed_request_is_closed_by_a_retry(&attempt, &store);
}

/// A restart that resumes the action closes the request too, and counts the
/// action as settled.
#[test]
fn a_reconciled_erasure_that_finds_nothing_closes_the_request() {
    let (attempt, store) = persisted();
    record_erasure_intent(&store, &attempt.request_id);
    let sink = EraseVecSink::default();
    let env = attempt.env(&store, &store, &sink);
    let resume =
        |_: &SubjectRequestRecord| Some(resume_facts(&attempt, vec![attempt.bank.clone()]));
    let report = reconcile_erasure_actions(&store, &store, &env, &resume).expect("reconcile");
    assert_eq!(report.settled, [erasure_action_id(&attempt.request_id)]);
    assert_closed(&attempt, &store);
}

/// An action that a concurrent run completed keeps its outcome, and its request
/// is not refused.
#[test]
fn a_completed_action_is_not_closed_as_not_found() {
    let (attempt, store) = persisted();
    record_erasure_intent(&store, &attempt.request_id);
    let action = erasure_action_id(&attempt.request_id);
    store
        .record_outcome(&action, false, OUTCOME_COMPLETED)
        .unwrap();
    close_not_found(&store, &store, &attempt.request_id).expect("nothing to close");
    let kept = find_action(&store, &action).unwrap().unwrap();
    assert_eq!(kept.state, LocalEventState::Allowed);
    assert_eq!(state(&attempt, &store), RequestState::InProgress);
}
