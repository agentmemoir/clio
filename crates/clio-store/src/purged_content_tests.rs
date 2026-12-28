// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing how the store tells a
//! derived item an erasure purged from a damaged one, on either backend.
//!
//! ## Owns
//! - The verdict of `is_purged_content` for purged, erased, and damaged rows
//! - The coverage count over a purged row and a damaged one
//!
//! ## Does not own
//! - The purge itself (`sqlite_erase_purge`, `postgres_erase`)
//! - What each reader does with the verdict
//!
//! ## Boundary
//!
//! A new way for a row to lose its content should normally add a case here.
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::content_read_errors::is_purged_content;
use crate::erase_test_support::{local_kms, purged_derivative, seed_hub, spec};
use crate::index_store::IndexStore;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::{AmError, ErrorCode};

fn check(
    store: &(impl Store + IndexStore + ComplianceStore),
    execute: impl Fn(&str) -> Result<(), AmError>,
) {
    let bank = unique("b-purged-content");
    let subject = unique("s-erased");
    let erased = seed_hub(store, &bank, &subject);
    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();
    let live = seed_hub(store, &bank, &unique("s-live"));
    let before = store.index_coverage(Some(&bank)).unwrap().indexable_items;

    let purged = purged_derivative(store, &bank).id;
    let verdict = |id: &str| {
        let error = store.get_memory_item(&bank, id).expect_err("no content");
        (
            error.code,
            is_purged_content(store, &bank, id, &error).unwrap(),
        )
    };
    assert_eq!(verdict(&purged), (ErrorCode::UnreadableContent, true));
    assert_eq!(verdict(&erased), (ErrorCode::ErasedSubject, false));

    let backend = AmError::new(ErrorCode::Internal, "backend failure");
    assert!(!is_purged_content(store, &bank, &purged, &backend).unwrap());

    // The purge adds the erased source to the count, and not the derived item.
    let coverage = || store.index_coverage(Some(&bank)).unwrap().indexable_items;
    assert_eq!(coverage(), before + 1);
    for damage in ["not an envelope", ""] {
        execute(&format!(
            "UPDATE items SET content_ciphertext = '{damage}' WHERE id = '{live}'"
        ))
        .unwrap();
        assert_eq!(verdict(&live), (ErrorCode::UnreadableContent, false));
        assert_eq!(coverage(), before + 1, "damage stays counted");
    }
    // The sweep still visits the purged row, so a rebuild reports it as erased.
    let swept = store.indexable_items(&bank, 10, 0).unwrap();
    assert!(swept.contains(&purged), "{swept:?}");
}

#[test]
fn sqlite_tells_purged_content_from_damaged_content() {
    let store = SqliteStore::open_in_memory(local_kms()).unwrap();
    check(&store, |sql| store.test_execute(sql));
}

#[test]
fn postgres_tells_purged_content_from_damaged_content() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    check(&store, |sql| store.test_execute(sql));
}
