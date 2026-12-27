// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module runs the not-found erasure scenarios on live Postgres.
//!
//! ## Owns
//! - The Postgres run of each shared scenario
//!
//! ## Does not own
//! - The scenarios (`erasure_not_found_tests.rs`)
//! - The Postgres fixture (`subject_request_store_wiring_pg_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when Postgres closes a not-found request differently from
//! SQLite.
//!
//! Test-only. Never compiled into production builds.

use super::pg_fixture_or_skip;
use crate::erasure_not_found::erasure_not_found_tests::{
    a_half_closed_request_is_closed_by_a_retry, not_found_closes_the_request,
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
