// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for running the shared index suites against the
//! Postgres backend.
//!
//! ## Owns
//! - The Postgres run of the index contract and of the queue version contract
//!
//! ## Does not own
//! - The suites themselves (`index_store_tests`, `index_queue_tests`)
//! - The SQLite runs (`index_store_tests`, `sqlite_index_tests`)
//!
//! ## Boundary
//!
//! Changes to how a suite reaches Postgres should normally require changes here.
//! Changes to what a suite checks should not.
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the Postgres index SQL.

use crate::dek::LocalDevKms;
use crate::index_queue_tests::run_queue_version_suite;
use crate::index_store::index_store_tests::run_index_suite;
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use std::sync::Arc;

fn open() -> PostgresStore {
    let url = crate::db_url::postgres_url_from_env();
    PostgresStore::open(url.as_str(), Arc::new(LocalDevKms::new())).unwrap()
}

#[test]
fn postgres_index_contract() {
    let _guard = crate::lock_pg_test();
    run_index_suite(&open());
}

#[test]
fn postgres_queue_version_contract() {
    let _guard = crate::lock_pg_test();
    let store = open();
    run_queue_version_suite(&store, &|sql| {
        store
            .with_client(|client| client.batch_execute(sql).am("set times"))
            .unwrap();
    });
}
