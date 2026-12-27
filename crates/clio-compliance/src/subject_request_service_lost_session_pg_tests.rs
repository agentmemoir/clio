// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what `retry_erasure` reports on PostgreSQL
//! when the store's session ends at the key destruction, so that no read after
//! the erasure can reach the database.
//!
//! ## Owns
//! - The unfinished report after a destroyed key, and the retry that ends it
//! - The plain error after a refused destroy
//!
//! ## Does not own
//! - The lost-session key store and its fixture
//!   (`erase_lost_session_pg_tests.rs`, reused)
//! - The facade under test (`subject_request_service.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a retry denies a key loss or reports one that did not
//! happen. Test-only: never compiled into production builds.
//!
//! Keep this module focused on the lost session.

use crate::erase::EraseVecSink;
use crate::erase::erase_lost_session_pg_tests::Fixture;
use crate::erasure_retry::erasure_action_id;
use crate::subject_request::{RequestScope, RequestState};
use crate::subject_request_report::RetryReport;
use crate::subject_request_service::{SubjectRequestEnv, retry_erasure};
use crate::subject_request_service_fixtures::{ctx, persist, retry_args};
use crate::subject_request_store_wiring::subject_request_store_wiring_tests::started_record;
use clio_store::PostgresStore;
use clio_types::AmError;

const REQUEST: &str = "req-lost-session";

/// Open the request for both banks of `fixture`.
fn start(fixture: &Fixture, store: &PostgresStore) {
    let mut record = started_record(
        REQUEST,
        &RequestScope::Subject {
            bank_id: fixture.bank.clone(),
            subject_id: fixture.subject.clone(),
        },
    );
    record.peer_banks = [fixture.other_bank.clone()].into();
    persist(store, &record);
}

fn retry(fixture: &Fixture, store: &PostgresStore) -> Result<RetryReport, AmError> {
    let env = SubjectRequestEnv {
        durable: store,
        events: store,
        peers: store,
        copies: store,
        audit: store,
    };
    let ctx = ctx(&fixture.bank);
    let sink = EraseVecSink::default();
    let journal = fixture.dir.path().join("erasure-journal.json");
    static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);
    let args = retry_args(
        store,
        &ctx,
        &sink,
        &journal,
        REQUEST,
        &fixture.subject,
        &SALT[..],
    );
    let banks = [fixture.bank.clone(), fixture.other_bank.clone()];
    retry_erasure(&env, &ctx, REQUEST, &args, &banks)
}

/// The key is gone and the session with it: the retry reports the request as
/// unfinished, with the reason, the banks it erased and the pending action, and
/// the same retry completes over a new session.
#[test]
fn postgres_a_retry_that_loses_its_session_after_the_destroy_is_unfinished() {
    let Some((_guard, url)) = Fixture::database() else {
        return;
    };
    for own_slot in [false, true] {
        let fixture = Fixture::new(&url, own_slot, false);
        start(&fixture, &fixture.open("start"));

        let lost = retry(&fixture, &fixture.open_lost())
            .expect("a destroyed key is never a plain failure");

        assert!(fixture.key_lost());
        assert!(lost.unfinished_reason.is_some(), "own slot: {own_slot}");
        assert_eq!(lost.report.state, RequestState::InProgress);
        // With a slot of its own for one bank, the run stops after the first slot.
        let erased = if own_slot { 1 } else { 2 };
        assert_eq!(lost.erased_banks.len(), erased, "{lost:?}");
        let pending = &lost.report.pending_operator_actions;
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(pending[0].action_id, erasure_action_id(REQUEST));

        let retried = retry(&fixture, &fixture.open("retry")).expect("the retry completes");
        assert_eq!(retried.unfinished_reason, None, "own slot: {own_slot}");
        assert_eq!(retried.erased_banks.len(), 2, "{retried:?}");
        assert_eq!(retried.report.pending_operator_actions, []);
    }
}

/// A destroy that kept the key is a plain failure, also when the session is lost
/// with it.
#[test]
fn postgres_a_retry_that_loses_its_session_at_a_refused_destroy_fails() {
    let Some((_guard, url)) = Fixture::database() else {
        return;
    };
    let fixture = Fixture::new(&url, false, true);
    start(&fixture, &fixture.open("start"));

    let err = retry(&fixture, &fixture.open_lost()).expect_err("a live key is not unfinished work");

    assert_eq!(err.message, "refused destroy");
    assert!(!fixture.key_lost());
}
