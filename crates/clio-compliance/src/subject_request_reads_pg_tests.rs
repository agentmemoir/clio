// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module runs the operator read scenarios on the Postgres backend.
//!
//! ## Owns
//! - The Postgres run of each scenario of `subject_request_reads_tests`
//!
//! ## Does not own
//! - The scenarios themselves (`subject_request_reads_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the Postgres backend answers a read differently.
//!
//! Test-only. Never compiled into production builds.

use super::subject_request_reads_tests::{
    run_erasure_list, run_request_list, run_request_report, run_request_times, run_subject_lists,
};
use crate::inventory_pg_support_tests::pg_checked_url;
use clio_store::{LocalDevKms, PostgresStore, ScopedSchema, lock_pg_test, probe_postgres};
use clio_types::{AmError, ErrorCode};
use std::sync::Arc;

/// Run `scenario` on a store in a schema of its own. An unreachable Postgres
/// panics unless the operator set `CLIO_SKIP_PG_TESTS`.
fn on_postgres(scenario: fn(&PostgresStore)) {
    let _guard = lock_pg_test();
    let base = pg_checked_url();
    if let Err(detail) = probe_postgres(&base) {
        let err = AmError::new(ErrorCode::Internal, format!("postgres probe: {detail}"));
        clio_store::pg_skip::unreachable_pg_or_skip("operator read Postgres tests", &err);
        return;
    }
    let schema = ScopedSchema::new(&base);
    let kms = Arc::new(LocalDevKms::new());
    scenario(&PostgresStore::open(schema.url(), kms).expect("open the scoped store"));
}

#[test]
fn postgres_lists_the_requests_of_one_bank() {
    on_postgres(run_request_list);
}

#[test]
fn postgres_records_when_a_request_opens_and_finishes() {
    on_postgres(run_request_times);
}

#[test]
fn postgres_reports_copies_and_legal_bases() {
    on_postgres(run_request_report);
}

#[test]
fn postgres_lists_past_erasures_without_ids() {
    on_postgres(run_erasure_list);
}

#[test]
fn postgres_lists_subjects_and_their_granted_banks() {
    on_postgres(run_subject_lists);
}
