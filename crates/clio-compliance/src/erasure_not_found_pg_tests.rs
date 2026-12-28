// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module runs the not-found and the second-subject erasure scenarios on
//! live Postgres.
//!
//! ## Owns
//! - The Postgres run of each shared scenario
//!
//! ## Does not own
//! - The scenarios (`erasure_not_found_tests.rs`,
//!   `erasure_step_probe_subject_tests.rs`)
//! - The Postgres fixture (`subject_request_store_wiring_pg_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when Postgres closes a not-found request, or keeps a request
//! to its first subject, differently from SQLite.
//!
//! Test-only. Never compiled into production builds.

use super::{PgFixture, pg_fixture_or_skip};
use crate::erasure_not_found::erasure_not_found_tests::{
    a_half_closed_request_is_closed_by_a_retry, a_reconciled_whole_bank_request_stays_open,
    an_unfinished_whole_bank_request_stays_open, not_found_closes_the_request,
};
use crate::erasure_step_probe::erasure_step_probe_subject_tests::{
    a_reconciliation_settles_nothing_for_another_subject, a_retry_erases_no_other_subject,
    an_intent_without_a_subject_erases_nothing, the_loser_of_an_intent_race_erases_nothing,
};
use crate::subject_request_store_wiring::erasure_retry_tests::Attempt;
use crate::subject_request_store_wiring::subject_request_store_wiring_tests::{
    persist, started_record,
};
use clio_store::PostgresStore;

fn started(store: &PostgresStore) -> Attempt {
    let attempt = Attempt::new();
    persist(store, &started_record(&attempt.request_id, &attempt.scope));
    attempt
}

/// Stop every purge record of the fixture's store.
fn fail_purge_record(fixture: &PgFixture) {
    let fault = "CREATE FUNCTION fail_erase_tombstone() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN RAISE EXCEPTION 'forced tombstone failure'; END $$;
                 CREATE TRIGGER fail_erase_tombstone BEFORE INSERT ON compliance_tombstones
                 FOR EACH ROW EXECUTE FUNCTION fail_erase_tombstone()";
    fixture.execute(fault).expect("add the fault");
}

/// Remove the fault of [`fail_purge_record`].
fn allow_purge_record(fixture: &PgFixture) {
    let clear = "DROP TRIGGER fail_erase_tombstone ON compliance_tombstones";
    fixture.execute(clear).expect("remove the fault");
}

#[test]
fn postgres_not_found_closes_the_request() {
    let Some(fixture) = pg_fixture_or_skip() else {
        return;
    };
    not_found_closes_the_request(&mut started(&fixture.store), &fixture.store);
}

#[test]
fn postgres_a_half_closed_request_is_closed_by_a_retry() {
    let Some(fixture) = pg_fixture_or_skip() else {
        return;
    };
    a_half_closed_request_is_closed_by_a_retry(&started(&fixture.store), &fixture.store);
}

#[test]
fn postgres_an_unfinished_whole_bank_request_stays_open() {
    let Some(fixture) = pg_fixture_or_skip() else {
        return;
    };
    an_unfinished_whole_bank_request_stays_open(
        &mut Attempt::new(),
        &fixture.store,
        || fail_purge_record(&fixture),
        || allow_purge_record(&fixture),
    );
}

#[test]
fn postgres_a_retry_erases_no_other_subject() {
    let Some(fixture) = pg_fixture_or_skip() else {
        return;
    };
    a_retry_erases_no_other_subject(
        &mut Attempt::new(),
        &fixture.store,
        || fail_purge_record(&fixture),
        || allow_purge_record(&fixture),
    );
}

#[test]
fn postgres_a_reconciliation_settles_nothing_for_another_subject() {
    let Some(fixture) = pg_fixture_or_skip() else {
        return;
    };
    a_reconciliation_settles_nothing_for_another_subject(
        &mut Attempt::new(),
        &fixture.store,
        || fail_purge_record(&fixture),
        || allow_purge_record(&fixture),
    );
}

#[test]
fn postgres_the_loser_of_an_intent_race_erases_nothing() {
    let Some(fixture) = pg_fixture_or_skip() else {
        return;
    };
    the_loser_of_an_intent_race_erases_nothing(&mut Attempt::new(), &fixture.store);
}

#[test]
fn postgres_an_intent_without_a_subject_erases_nothing() {
    let Some(fixture) = pg_fixture_or_skip() else {
        return;
    };
    an_intent_without_a_subject_erases_nothing(&mut Attempt::new(), &fixture.store);
}

#[test]
fn postgres_a_reconciled_whole_bank_request_stays_open() {
    let Some(fixture) = pg_fixture_or_skip() else {
        return;
    };
    a_reconciled_whole_bank_request_stays_open(&mut Attempt::new(), &fixture.store);
}
