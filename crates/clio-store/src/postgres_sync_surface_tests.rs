// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module runs the shared `SyncStore` surface check on the Postgres impl,
//! on the shared Compose `clio` database.
//!
//! ## Owns
//! - The Postgres run of the shared surface check
//!
//! ## Does not own
//! - The surface check itself (`sqlite_sync_tests`)
//! - Postgres sync parity (`postgres_sync_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::db_url::postgres_url_from_env;
use crate::pg_lock::lock_pg_test;
use crate::sqlite_sync::sqlite_sync_tests::sync_surface_reads_back;
use crate::test_unique::unique;
use crate::{DekProvider, LocalDevKms, PostgresStore};
use std::sync::Arc;

#[test]
fn postgres_sync_surface_reads_back() {
    let _guard = lock_pg_test();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let store = PostgresStore::open(&postgres_url_from_env(), kms).expect("postgres");
    sync_surface_reads_back(&store, &unique("bank-surface"));
}
