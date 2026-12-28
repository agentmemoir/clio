// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a whole-bank request stays with
//! the subject its first attempt named.
//!
//! ## Owns
//! - The scenarios, written once for both backends, and their SQLite runs
//! - The writer that loses the race for the intent
//! - The subject an erasure intent records
//!
//! ## Does not own
//! - The Postgres runs of the scenarios (`erasure_not_found_pg_tests.rs`)
//! - The steps they share with the not-found scenarios
//!   (`erasure_not_found_tests.rs`)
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
    Backend, allow_purge_record, assert_open, erase, erase_over, fail_purge_record,
    leave_a_purge_unrecorded, start_whole_bank, write_later,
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
use clio_store::{LocalEventIntent, LocalEventStore, LocalEventView, sha256_hex};
use clio_types::{AmError, ErrorCode};

/// The loser of an intent race: another caller's intent, with the scope text
/// `winner`, lands just before its own write.
struct LostIntentRace<'a> {
    inner: &'a dyn LocalEventStore,
    winner: String,
}

impl LocalEventStore for LostIntentRace<'_> {
    fn record_intent(&self, intent: &LocalEventIntent<'_>) -> Result<(), AmError> {
        self.inner.record_intent(&LocalEventIntent {
            scope: &self.winner,
            ..intent.clone()
        })?;
        self.inner.record_intent(intent)
    }

    fn record_outcome(&self, action_id: &str, denied: bool, result: &str) -> Result<(), AmError> {
        self.inner.record_outcome(action_id, denied, result)
    }

    fn pending_actions(&self) -> Result<Vec<String>, AmError> {
        self.inner.pending_actions()
    }

    fn list_events(&self) -> Result<Vec<LocalEventView>, AmError> {
        self.inner.list_events()
    }

    fn prune_completed_before(&self, cutoff: &str) -> Result<usize, AmError> {
        self.inner.prune_completed_before(cutoff)
    }
}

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
    assert_erases_nothing(attempt, store, store);
}

/// A call for the subject of `attempt` that writes to `events` erases nothing.
fn assert_erases_nothing(attempt: &Attempt, store: &impl Backend, events: &dyn LocalEventStore) {
    let outcome = erase_over(attempt, store, events).expect("an unfinished outcome");
    assert_eq!(outcome.status, STATUS_PROCESSING);
    assert_eq!(outcome.unfinished_code, Some(ErrorCode::InvalidArgument));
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

/// A retry of the id for a second subject erases nothing, and a retry for the
/// first subject completes.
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

/// A reconciliation with the facts of a second subject settles nothing, and one
/// for the first subject settles.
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

/// Two first attempts name different subjects. The one that loses the intent
/// write erases nothing for its own subject, and the winner completes.
pub(crate) fn the_loser_of_an_intent_race_erases_nothing(
    attempt: &mut Attempt,
    store: &impl Backend,
) {
    start_whole_bank(attempt, store);
    write_later(attempt, store);
    let producer = ProtectedAction::Erasure.producer_id();
    let winner_hash = sha256_hex(&attempt.salt, &attempt.subject);
    let race = LostIntentRace {
        inner: store,
        winner: format!("{producer}:{winner_hash}"),
    };
    let winner = std::mem::replace(&mut attempt.subject, unique("loser"));
    write_later(attempt, store);
    assert_erases_nothing(attempt, store, &race);

    attempt.subject = winner;
    assert_eq!(erase(attempt, store).unwrap().status, STATUS_COMPLETED);
}

/// An intent without a subject hash, in a request without tombstones, names no
/// subject, so its id erases nothing. A new request does.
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
        .expect("the intent without a subject hash");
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
fn sqlite_the_loser_of_an_intent_race_erases_nothing() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    the_loser_of_an_intent_race_erases_nothing(&mut attempt, &store);
}

#[test]
fn sqlite_an_intent_without_a_subject_erases_nothing() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    an_intent_without_a_subject_erases_nothing(&mut attempt, &store);
}

/// The tombstones of a finished erasure name its subject, so a repeat for that
/// subject completes over an intent without a subject hash.
#[test]
fn tombstones_name_the_subject_of_an_intent_without_one() {
    let mut attempt = Attempt::new();
    let store = open_sqlite(&attempt.store_path());
    start_whole_bank(&mut attempt, &store);
    write_later(&attempt, &store);
    assert_eq!(erase(&attempt, &store).unwrap().status, STATUS_COMPLETED);
    store
        .test_execute("UPDATE local_events SET scope = 'erasure'")
        .expect("remove the subject hash");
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
