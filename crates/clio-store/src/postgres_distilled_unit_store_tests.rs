// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the PostgreSQL distilled-unit reads
//! that have their own query.
//!
//! ## Owns
//! - The read of the items a unit quotes
//!
//! ## Does not own
//! - The checks themselves (`sqlite_distilled_unit_store_tests`)
//!
//! ## Boundary
//!
//! Changes to the PostgreSQL query should normally require changes here.
//!
//! Test-only. Never compiled into production builds.

use crate::erase_test_support::local_kms;
use crate::postgres::PostgresStore;
use crate::sqlite_distilled_unit_store::sqlite_distilled_unit_store_tests::check_quoted_items_read;

#[test]
fn postgres_reads_whether_a_unit_or_a_discarded_item_is_quoted() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    check_quoted_items_read(&PostgresStore::open(url.as_str(), local_kms()).unwrap());
}
