// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that every request verb that names a
//! stored request runs the shared scope gate: a caller in another bank can
//! neither read nor change the request, and `peer_retry` reconciles only the
//! pending actions of the request it names.
//!
//! ## Owns
//! - The cross-bank refusal of the read and write verbs, and the proof that a
//!   refused write changed nothing
//! - The one-request reach and the privileged-actor gate of `peer_retry`
//! - The replay of an open that stopped in `Received`
//! - The order of the gates: a foreign stored id refuses `open` with an audit
//!   row, and an unprivileged actor is refused before the bank gate runs
//!
//! ## Does not own
//! - The gate itself (`subject_request_scope_gate_tests.rs`)
//! - The shared fixtures (`subject_request_service_fixtures.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a request verb stops refusing a foreign bank, or when
//! `peer_retry` touches another request's pending actions.
//!
//! Test-only. Never compiled into production builds.

use crate::erase::{EraseSink, EraseVecSink};
use crate::erasure_reconcile::ErasureRetryEnv;
use crate::erasure_retry::erasure_action_id;
use crate::subject_request::{PeerEnablement, RequestKind, RequestScope, RequestState};
use crate::subject_request_events::ProtectedAction;
use crate::subject_request_reads::report;
use crate::subject_request_service::{
    open, peer_disposition, peer_report, peer_retry, record_copy, record_exception, retry_erasure,
    review_events,
};
use crate::subject_request_service_fixtures::{
    NOW, copy_row, ctx, env, item, persist, record, retry_args, scope, store,
};
use crate::subject_request_store_wiring::row_to_record;
use crate::test_unique::unique;
use clio_store::{
    CopyInventoryStore, DurableRequestStore, LocalEventIntent, LocalEventStore,
    PeerActionDisposition, SqliteStore, Store,
};
use clio_types::{Actor, AmError, Bank, ErrorCode, OpContext};
use std::path::Path;

/// The one refusal every scoped verb shares.
const REFUSAL: &str = "request belongs to another bank";

/// A journal path no refused call may reach: its parent does not exist.
const NO_JOURNAL: &str = "/nonexistent-clio-scope-verbs/erasure-journal.json";

/// Assert that `verb` refused with the shared cross-bank refusal.
fn assert_foreign<T: std::fmt::Debug>(verb: &str, result: Result<T, AmError>) {
    let err = result.expect_err(verb);
    assert_eq!(err.code, ErrorCode::Forbidden, "{verb}: {err:?}");
    assert_eq!(err.message, REFUSAL, "{verb}");
}

/// A stored bank-a request in `state`, by its fresh id.
fn stored(store: &SqliteStore, state: RequestState) -> String {
    let request_id = unique("req-scope-verbs");
    persist(store, &record(&request_id, state));
    request_id
}

/// The reconcile facts `peer_retry` runs with; no step here reaches the journal.
fn retry_env<'a>(
    store: &'a SqliteStore,
    sink: &'a dyn EraseSink,
    salt: &'a [u8],
) -> ErasureRetryEnv<'a> {
    ErasureRetryEnv {
        store,
        peers: store,
        journal_path: Path::new(NO_JOURNAL),
        maint: None,
        actor: Actor::Harness,
        legal_basis: "GDPR_ART_17",
        salt,
        timestamp: NOW,
        sink,
    }
}

/// The read verbs answer the owning bank and refuse every other bank.
#[test]
fn every_read_verb_refuses_a_foreign_bank() {
    let store = store();
    let env = env(&store);
    let id = stored(&store, RequestState::InProgress);
    let (own, foreign) = (ctx("bank-a"), ctx("bank-b"));
    report(&env, &store, &own, &id).expect("the owning bank reads its report");
    peer_report(&env, &own, &id).expect("the owning bank reads its peers");
    review_events(&env, &own, &id, 10, None).expect("the owning bank reads its events");
    assert_foreign("report", report(&env, &store, &foreign, &id));
    assert_foreign("peer_report", peer_report(&env, &foreign, &id));
    assert_foreign(
        "review_events",
        review_events(&env, &foreign, &id, 10, None),
    );
}

/// The write verbs refuse another bank before any write.
#[test]
fn every_write_verb_refuses_a_foreign_bank_and_writes_nothing() {
    let store = store();
    let env = env(&store);
    let id = stored(&store, RequestState::InProgress);
    let foreign = ctx("bank-b");
    let sink = EraseVecSink::default();
    let row = copy_row("copy-scope-verbs", &id, "done", None);
    assert_foreign("record_copy", record_copy(&env, &foreign, &row));
    assert!(
        CopyInventoryStore::load_all(&store)
            .expect("copies")
            .is_empty(),
        "no copy row"
    );
    assert_foreign(
        "record_exception",
        record_exception(&env, &foreign, &id, "hold"),
    );
    let row = DurableRequestStore::load(&store, &id)
        .expect("load")
        .expect("the request is stored");
    assert_eq!(row_to_record(&row).expect("decode").exception, None);
    assert_foreign(
        "peer_disposition",
        peer_disposition(
            &env,
            &foreign,
            &id,
            "peer-1",
            PeerActionDisposition::Unknown,
            None,
        ),
    );
    let salt: [u8; 16] = rand::random();
    let args = retry_args(
        &store,
        &foreign,
        &sink,
        Path::new(NO_JOURNAL),
        &id,
        "subject-1",
        &salt,
    );
    assert_foreign(
        "retry_erasure",
        retry_erasure(&env, &foreign, &id, &args, &[]),
    );
    assert_foreign(
        "peer_retry",
        peer_retry(&env, &foreign, &id, &retry_env(&store, &sink, &salt)),
    );
    let new_id = unique("req-scope-open");
    assert_foreign(
        "open",
        open(
            &env,
            &foreign,
            &new_id,
            RequestKind::Erasure,
            &scope(),
            PeerEnablement::NotApplicable,
            &[],
            &[],
            None,
            None,
        ),
    );
    assert!(
        DurableRequestStore::load(&store, &new_id)
            .expect("load")
            .is_none(),
        "no foreign open is stored"
    );
}

/// `peer_retry` on one request leaves another request's pending action alone,
/// even one whose record is missing and that a global pass would settle denied.
#[test]
fn peer_retry_reconciles_only_its_own_request() {
    let store = store();
    let sink = EraseVecSink::default();
    let salt: [u8; 16] = rand::random();
    let id = stored(&store, RequestState::InProgress);
    let other = erasure_action_id(&unique("req-other-bank"));
    let producer = ProtectedAction::Erasure.producer_id();
    store
        .record_intent(&LocalEventIntent {
            action_id: &other,
            actor: "harness",
            scope: producer,
            kind: producer,
            event_time: NOW,
        })
        .expect("the other request's intent records");
    peer_retry(
        &env(&store),
        &ctx("bank-a"),
        &id,
        &retry_env(&store, &sink, &salt),
    )
    .expect("the owning bank retries its own request");
    let pending = store.pending_actions().expect("pending");
    assert!(
        pending.contains(&other),
        "another request stays pending: {pending:?}"
    );
}

/// `peer_retry` settles events, so an unprivileged actor is refused.
#[test]
fn peer_retry_requires_a_privileged_actor() {
    let store = store();
    let sink = EraseVecSink::default();
    let salt: [u8; 16] = rand::random();
    let id = stored(&store, RequestState::InProgress);
    let agent = OpContext::new(Bank::new("bank-a".to_owned()), Actor::Agent);
    let err = peer_retry(&env(&store), &agent, &id, &retry_env(&store, &sink, &salt))
        .expect_err("an agent cannot reconcile");
    assert_eq!(err.code, ErrorCode::Forbidden, "{err:?}");
}

/// A replayed open whose first run stopped in `Received` applies `Begin`.
#[test]
fn a_replayed_open_left_in_received_begins_the_request() {
    let store = store();
    let id = stored(&store, RequestState::Received);
    open(
        &env(&store),
        &ctx("bank-a"),
        &id,
        RequestKind::Erasure,
        &scope(),
        PeerEnablement::NotApplicable,
        &[],
        &[],
        None,
        None,
    )
    .expect("the replay succeeds");
    let row = DurableRequestStore::load(&store, &id)
        .expect("load")
        .expect("stored");
    assert_eq!(
        row_to_record(&row).expect("decode").state,
        RequestState::InProgress
    );
}

/// Seed an item in `bank` whose id is `request_id`, so the audit trail read
/// can return the gate rows that bank's refusals write under the request id.
fn anchor_gate_rows(store: &SqliteStore, bank: &str, request_id: &str) {
    let mut anchor = item(bank, "subject-anchor");
    anchor.id = request_id.to_owned();
    store
        .create_memory_item(&anchor, "tester")
        .expect("seed the audit anchor");
}

/// The subject-request gate rows `bank` holds for `request_id`.
fn gate_rows(store: &SqliteStore, bank: &str, request_id: &str) -> Vec<String> {
    store
        .audit_trail(bank, request_id)
        .expect("audit trail")
        .events
        .into_iter()
        .map(|event| event.operation)
        .filter(|operation| operation.starts_with("subject_request_"))
        .collect()
}

/// A foreign bank opening a stored id with its own scope gets the shared
/// refusal and an audit row, never the replay's term-mismatch answer.
#[test]
fn a_foreign_open_of_a_stored_id_refuses_with_an_audit_row() {
    let store = store();
    let id = stored(&store, RequestState::InProgress);
    anchor_gate_rows(&store, "bank-b", &id);
    let own_scope = RequestScope::Subject {
        bank_id: "bank-b".to_owned(),
        subject_id: "subject-1".to_owned(),
    };
    let result = open(
        &env(&store),
        &ctx("bank-b"),
        &id,
        RequestKind::Erasure,
        &own_scope,
        PeerEnablement::NotApplicable,
        &[],
        &[],
        None,
        None,
    );
    assert_foreign("open", result);
    assert_eq!(gate_rows(&store, "bank-b", &id), ["subject_request_start"]);
}

/// An unprivileged actor is refused before the bank gate: it never sees the
/// cross-bank refusal, and no gate row is written.
#[test]
fn an_unprivileged_actor_is_refused_before_the_bank_gate() {
    let store = store();
    let env = env(&store);
    let id = stored(&store, RequestState::InProgress);
    anchor_gate_rows(&store, "bank-b", &id);
    let agent = OpContext::new(Bank::new("bank-b".to_owned()), Actor::Agent);
    let row = copy_row("copy-agent", &id, "done", None);
    let refusals = [
        ("record_copy", record_copy(&env, &agent, &row).map(|_| ())),
        (
            "record_exception",
            record_exception(&env, &agent, &id, "hold").map(|_| ()),
        ),
        (
            "review_events",
            review_events(&env, &agent, &id, 10, None).map(|_| ()),
        ),
    ];
    for (verb, result) in refusals {
        let err = result.expect_err(verb);
        assert_eq!(err.code, ErrorCode::Forbidden, "{verb}: {err:?}");
        assert_ne!(err.message, REFUSAL, "{verb} ran the bank gate first");
    }
    assert!(gate_rows(&store, "bank-b", &id).is_empty(), "no gate row");
}
