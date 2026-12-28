// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing which rows the Postgres index coverage
//! count treats as indexable.
//!
//! ## Owns
//! - The count over live, erased, purged, and damaged rows, per bank and store-wide
//!
//! ## Does not own
//! - The purge itself (`postgres_erase`)
//! - Dense, lexical, and queue counts (the index contract tests)
//!
//! ## Boundary
//!
//! Changes to the Postgres coverage count should normally require changes here.
//! Test-only. Never compiled into production builds.

use crate::erase_test_support::{local_kms, purged_derivative, seed_hub};
use crate::index_store::IndexStore;
use crate::postgres::PostgresStore;
use crate::test_unique::unique;

#[test]
fn postgres_coverage_counts_only_rows_with_stored_content() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    let bank = unique("b-coverage");
    let live = seed_hub(&store, &bank, &unique("s-live"));
    purged_derivative(&store, &bank);
    let indexable = |scope: Option<&str>| store.index_coverage(scope).unwrap().indexable_items;
    // The live item and the erased source are counted, the derived item is not.
    assert_eq!(indexable(Some(&bank)), 2);
    // The database is shared, so the store-wide count has a lower bound only.
    assert!(indexable(None) >= 2);
    for damage in ["not an envelope", ""] {
        store
            .test_execute(&format!(
                "UPDATE items SET content_ciphertext = '{damage}' WHERE id = '{live}'"
            ))
            .unwrap();
        assert_eq!(indexable(Some(&bank)), 2, "damaged content stays counted");
    }
}
