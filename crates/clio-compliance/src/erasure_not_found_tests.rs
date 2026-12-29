// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the coverage of a not-found erasure: it closes
//! its request, and no later use of the request id erases anything. A whole-bank
//! request that an earlier attempt used stays open.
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
use crate::subject_peer::begin_denial;
use crate::subject_request::{
    PeerEnablement, PeerState, RequestKind, RequestScope, RequestState, SubjectRequestRecord,
};
use crate::subject_request_events::ProtectedAction;
use crate::subject_request_reads::report;
use crate::subject_request_service::{
    SubjectRequestEnv, open, peer_disposition, peer_retry, retry_erasure,
};
use crate::subject_request_store_wiring::erasure_retry_tests::{Attempt, persisted};
use crate::subject_request_store_wiring::row_to_record;
use crate::subject_request_store_wiring::subject_request_store_wiring_tests::{
    open_sqlite, persist, started_record, wiring_item,
};
use crate::test_unique::unique;
use clio_store::{
    ComplianceStore, CopyInventoryStore, DurableRequestStore, LocalEventIntent, LocalEventState,
    LocalEventStore, PeerActionDisposition, PeerActionStore, SqliteStore, Store, sha256_hex,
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

pub(crate) fn erase_over(
    attempt: &Attempt,
    store: &impl Backend,
    events: &dyn LocalEventStore,
) -> Result<EraseOutcome, AmError> {
    let (ctx, sink) = (attempt.ctx(), EraseVecSink::default());
    let args = attempt.args(store, &ctx, &sink);
    let banks = [attempt.bank.clone()];
    erase_confirmed_request(store, events, store, &attempt.request_id, &args, &banks)
}

pub(crate) fn erase(attempt: &Attempt, store: &impl Backend) -> Result<EraseOutcome, AmError> {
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

fn service_env(store: &impl Backend) -> SubjectRequestEnv<'_> {
    SubjectRequestEnv {
        durable: store,
        events: store,
        peers: store,
        copies: store,
        audit: store,
    }
}

pub(crate) fn write_later(attempt: &Attempt, store: &impl Backend) {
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
    let env = service_env(store);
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

/// A started request for the whole bank of `attempt`.
pub(crate) fn start_whole_bank(attempt: &mut Attempt, store: &impl Backend) {
    attempt.scope = RequestScope::Bank {
        bank_id: attempt.bank.clone(),
    };
    persist(store, &started_record(&attempt.request_id, &attempt.scope));
}

/// A whole-bank request destroyed the key of its subject, and its purge record
/// did not commit. `fault` stops the purge record and `clear` removes the fault.
pub(crate) fn leave_a_purge_unrecorded(
    attempt: &mut Attempt,
    store: &impl Backend,
    fault: impl FnOnce(),
    clear: impl FnOnce(),
) {
    start_whole_bank(attempt, store);
    write_later(attempt, store);
    fault();
    let stopped = erase(attempt, store).expect("a lost key is unfinished work");
    assert_eq!(stopped.status, "PROCESSING");
    let (bank, subject) = (&attempt.bank, &attempt.subject);
    assert!(store.subject_dek_destroyed(bank, subject).unwrap());
    let recorded = store.read_tombstones(bank, &attempt.request_id).unwrap();
    assert_eq!(recorded.len(), 0);
    clear();
}

/// A retry of an unfinished whole-bank request for an absent subject leaves it
/// open, so the retry for the first subject completes.
pub(crate) fn an_unfinished_whole_bank_request_stays_open(
    attempt: &mut Attempt,
    store: &impl Backend,
    fault: impl FnOnce(),
    clear: impl FnOnce(),
) {
    leave_a_purge_unrecorded(attempt, store, fault, clear);
    let first = std::mem::replace(&mut attempt.subject, unique("absent"));
    let other = erase(attempt, store).expect("the id belongs to the first subject");
    assert_eq!(other.unfinished_code, Some(ErrorCode::InvalidArgument));
    assert_open(attempt, store);

    attempt.subject = first;
    let done = erase(attempt, store).expect("the first erasure can still finish");
    assert_eq!(done.status, "COMPLETED");
}

/// The request is in progress and its one action is pending.
pub(crate) fn assert_open(attempt: &Attempt, store: &impl Backend) {
    assert_eq!(state(attempt, store), RequestState::InProgress);
    let action = erasure_action_id(&attempt.request_id);
    assert_eq!(store.pending_actions().expect("pending"), [action]);
}

/// Reconciliation cannot tell what an earlier attempt of a whole-bank request
/// did, so a subject that is not found settles nothing.
pub(crate) fn a_reconciled_whole_bank_request_stays_open(
    attempt: &mut Attempt,
    store: &impl Backend,
) {
    start_whole_bank(attempt, store);
    let action = erasure_action_id(&attempt.request_id);
    let producer = ProtectedAction::Erasure.producer_id();
    let subject_hash = sha256_hex(&attempt.salt, &attempt.subject);
    store
        .record_intent(&LocalEventIntent {
            action_id: &action,
            actor: "harness",
            scope: &format!("{producer}:{subject_hash}"),
            kind: producer,
            event_time: "2026-01-01T00:00:00Z",
        })
        .expect("the intent of an earlier attempt");
    let sink = EraseVecSink::default();
    let env = attempt.env(store, store, &sink);
    let resume = |_: &SubjectRequestRecord| Some(resume_facts(attempt, vec![attempt.bank.clone()]));
    let report = reconcile_erasure_actions(store, store, &env, &resume).expect("reconcile");
    assert_eq!(report.pending, [action]);
    assert_eq!(report.settled, [""; 0]);
    assert_open(attempt, store);
}

/// Stop every purge record of `store`.
pub(crate) fn fail_purge_record(store: &SqliteStore) {
    let fault = "CREATE TRIGGER fail_erase_tombstone BEFORE INSERT ON compliance_tombstones
                 BEGIN SELECT RAISE(ABORT, 'forced tombstone failure'); END";
    store.test_execute(fault).expect("add the fault");
}

/// Remove the fault of [`fail_purge_record`].
pub(crate) fn allow_purge_record(store: &SqliteStore) {
    let clear = "DROP TRIGGER fail_erase_tombstone";
    store.test_execute(clear).expect("remove the fault");
}

#[test]
fn sqlite_an_unfinished_whole_bank_request_stays_open() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    an_unfinished_whole_bank_request_stays_open(
        &mut attempt,
        &store,
        || fail_purge_record(&store),
        || allow_purge_record(&store),
    );
}

#[test]
fn sqlite_a_reconciled_whole_bank_request_stays_open() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    a_reconciled_whole_bank_request_stays_open(&mut attempt, &store);
}

/// The first attempt of a whole-bank request had nothing before it, so it closes.
#[test]
fn the_first_attempt_of_a_whole_bank_request_closes_it() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    start_whole_bank(&mut attempt, &store);
    not_found_closes_the_request(&mut attempt, &store);
}

/// The close leaves an open peer as it was: the status still shows it, and its
/// disposition can still be recorded.
#[test]
fn a_closed_request_keeps_its_open_peer() {
    let attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    let mut record = started_record(&attempt.request_id, &attempt.scope);
    record.peers.insert("peer".into(), PeerState::Pending);
    persist(&store, &record);
    begin_denial(&store, &attempt.request_id, "peer").unwrap();
    erase(&attempt, &store).expect_err("nothing to erase");
    assert_closed(&attempt, &store);

    let (env, ctx, id) = (service_env(&store), attempt.ctx(), &attempt.request_id);
    let open = report(&env, &store, &ctx, id).unwrap().report;
    assert_eq!(open.peers["peer"], PeerState::Pending);
    let evidence = PeerActionDisposition::RemovalEvidence;
    let done = peer_disposition(&env, &ctx, id, "peer", evidence, Some("proof")).unwrap();
    assert_eq!(done.peers["peer"], PeerState::Disposed);
    assert_closed(&attempt, &store);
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
