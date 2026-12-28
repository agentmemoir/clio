// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a whole-bank request stays with
//! the subject its first attempt named, also when that attempt left no
//! tombstones.
//!
//! ## Owns
//! - The scenarios, written once for both backends, and their SQLite runs
//! - The subject an erasure intent records
//!
//! ## Does not own
//! - The Postgres runs of the scenarios (`erasure_not_found_pg_tests.rs`)
//! - The unfinished first attempt they start from (`erasure_not_found_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a retry or a reconciliation of a request id erases, or
//! settles the action, for a second subject.
//!
//! Test-only. Never compiled into production builds.

use crate::erase::EraseVecSink;
use crate::erasure_journal::{JournalState, load_journal};
use crate::erasure_not_found::erasure_not_found_tests::{
    Backend, allow_purge_record, assert_open, erase, fail_purge_record, leave_a_purge_unrecorded,
    start_whole_bank, write_later,
};
use crate::erasure_reconcile::erasure_retry_reconcile_tests::resume_facts;
use crate::erasure_reconcile::{ErasureReconcileReport, reconcile_erasure_actions};
use crate::erasure_retry::{STATUS_COMPLETED, STATUS_PROCESSING, erasure_action_id, find_action};
use crate::subject_request::SubjectRequestRecord;
use crate::subject_request_events::ProtectedAction;
use crate::subject_request_store_wiring::erasure_retry_tests::{Attempt, persisted};
use crate::subject_request_store_wiring::subject_request_store_wiring_tests::{
    open_sqlite, persist, started_record,
};
use crate::test_unique::unique;
use clio_store::{LocalEventIntent, sha256_hex};
use clio_types::ErrorCode;

/// Reconcile with resume facts for the subject of `attempt` and `live_banks`.
fn reconcile(
    attempt: &Attempt,
    store: &impl Backend,
    live_banks: &[String],
) -> ErasureReconcileReport {
    let sink = EraseVecSink::default();
    let env = attempt.env(store, store, &sink);
    let resume = |_: &SubjectRequestRecord| Some(resume_facts(attempt, live_banks.to_vec()));
    reconcile_erasure_actions(store, store, &env, &resume).expect("reconcile")
}

/// The subject of `attempt` has its item and its key, and no denial.
fn assert_untouched(attempt: &Attempt, store: &impl Backend) {
    let (bank, subject) = (&attempt.bank, &attempt.subject);
    assert_eq!(store.list_subject_items(bank, subject).unwrap().len(), 1);
    assert!(!store.subject_dek_destroyed(bank, subject).unwrap());
    if let JournalState::Current(journal) = load_journal(&attempt.journal) {
        let hash = sha256_hex(&attempt.salt, subject);
        assert_eq!(journal.denied(&hash), None);
    }
}

/// A retry of the id for the subject of `attempt` erases nothing.
fn assert_retry_erases_nothing(attempt: &Attempt, store: &impl Backend) {
    let retried = erase(attempt, store).expect("an unfinished outcome");
    assert_eq!(retried.status, STATUS_PROCESSING);
    assert_eq!(retried.unfinished_code, Some(ErrorCode::InvalidArgument));
    assert_untouched(attempt, store);
    assert_open(attempt, store);
}

/// A reconciliation for the subject of `attempt` erases and settles nothing,
/// with the confirmed bank set and with a changed one.
fn assert_reconcile_settles_nothing(attempt: &Attempt, store: &impl Backend) {
    let confirmed = vec![attempt.bank.clone()];
    let changed = vec![attempt.bank.clone(), unique("joined-bank")];
    for live_banks in [changed, confirmed] {
        let report = reconcile(attempt, store, &live_banks);
        assert_eq!(report.pending, [erasure_action_id(&attempt.request_id)]);
        assert_eq!(report.settled, [""; 0]);
        assert_untouched(attempt, store);
        assert_open(attempt, store);
    }
}

/// The first attempt left no tombstones. A retry of its id for another subject
/// erases nothing, and a retry for the first subject completes.
pub(crate) fn a_retry_erases_no_other_subject(
    attempt: &mut Attempt,
    store: &impl Backend,
    fault: impl FnOnce(),
    clear: impl FnOnce(),
) {
    leave_a_purge_unrecorded(attempt, store, fault, clear);
    let first = std::mem::replace(&mut attempt.subject, unique("second"));
    write_later(attempt, store);
    assert_retry_erases_nothing(attempt, store);

    attempt.subject = first;
    assert_eq!(erase(attempt, store).unwrap().status, STATUS_COMPLETED);
}

/// The first attempt left no tombstones. A reconciliation with the facts of
/// another subject settles nothing, and one for the first subject settles.
pub(crate) fn a_reconciliation_settles_nothing_for_another_subject(
    attempt: &mut Attempt,
    store: &impl Backend,
    fault: impl FnOnce(),
    clear: impl FnOnce(),
) {
    leave_a_purge_unrecorded(attempt, store, fault, clear);
    let first = std::mem::replace(&mut attempt.subject, unique("second"));
    write_later(attempt, store);
    assert_reconcile_settles_nothing(attempt, store);

    attempt.subject = first;
    let report = reconcile(attempt, store, std::slice::from_ref(&attempt.bank));
    assert_eq!(report.settled, [erasure_action_id(&attempt.request_id)]);
}

/// The intent of an earlier version names no subject. Without tombstones nothing
/// tells which subject it was for, so its id erases nothing. A new request does.
pub(crate) fn an_intent_without_a_subject_erases_nothing(
    attempt: &mut Attempt,
    store: &impl Backend,
) {
    start_whole_bank(attempt, store);
    write_later(attempt, store);
    let producer = ProtectedAction::Erasure.producer_id();
    store
        .record_intent(&LocalEventIntent {
            action_id: &erasure_action_id(&attempt.request_id),
            actor: "harness",
            scope: producer,
            kind: producer,
            event_time: "2026-01-01T00:00:00Z",
        })
        .expect("the intent of an earlier version");
    assert_retry_erases_nothing(attempt, store);
    assert_reconcile_settles_nothing(attempt, store);

    attempt.request_id = unique("req-new");
    persist(store, &started_record(&attempt.request_id, &attempt.scope));
    assert_eq!(erase(attempt, store).unwrap().status, STATUS_COMPLETED);
}

#[test]
fn sqlite_a_retry_erases_no_other_subject() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    a_retry_erases_no_other_subject(
        &mut attempt,
        &store,
        || fail_purge_record(&store),
        || allow_purge_record(&store),
    );
}

#[test]
fn sqlite_a_reconciliation_settles_nothing_for_another_subject() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    a_reconciliation_settles_nothing_for_another_subject(
        &mut attempt,
        &store,
        || fail_purge_record(&store),
        || allow_purge_record(&store),
    );
}

#[test]
fn sqlite_an_intent_without_a_subject_erases_nothing() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    an_intent_without_a_subject_erases_nothing(&mut attempt, &store);
}

/// The tombstones of a finished erasure name its subject, so an intent of an
/// earlier version still answers a repeat for that subject.
#[test]
fn tombstones_name_the_subject_of_an_intent_without_one() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    start_whole_bank(&mut attempt, &store);
    write_later(&attempt, &store);
    assert_eq!(erase(&attempt, &store).unwrap().status, STATUS_COMPLETED);
    store
        .test_execute("UPDATE local_events SET scope = 'erasure'")
        .expect("the row of an earlier version");
    assert_eq!(erase(&attempt, &store).unwrap().status, STATUS_COMPLETED);
}

/// The intent of a whole-bank request records the one-way hash of its subject,
/// never the id. The record of a request for one subject names it already.
#[test]
fn an_intent_records_the_subject_of_a_whole_bank_request_as_a_hash() {
    let (single, single_store) = persisted();
    write_later(&single, &single_store);
    erase(&single, &single_store).unwrap();
    let mut whole = Attempt::new();
    let whole_store = open_sqlite(&whole.store_path());
    start_whole_bank(&mut whole, &whole_store);
    write_later(&whole, &whole_store);
    erase(&whole, &whole_store).unwrap();

    let scope = |attempt: &Attempt, store| {
        let action = erasure_action_id(&attempt.request_id);
        find_action(store, &action).unwrap().unwrap().scope
    };
    assert_eq!(scope(&single, &single_store), "erasure");
    let hash = sha256_hex(&whole.salt, &whole.subject);
    assert_eq!(scope(&whole, &whole_store), format!("erasure:{hash}"));
}
