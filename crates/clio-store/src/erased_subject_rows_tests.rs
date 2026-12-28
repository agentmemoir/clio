// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that every row of an erased subject
//! reads as erased, on either backend.
//!
//! ## Owns
//! - Rows sealed under the key of the bank and under another key
//!
//! ## Does not own
//! - The clearing of content under another key (`sealed_copies_tests`)
//! - Purged derived rows on their own (`content_read_errors_purged_tests`)
//!
//! ## Boundary
//!
//! A new way for a row to belong to an erased subject should normally add a case
//! here.
//!
//! Test-only. Never compiled into production builds.

use crate::content_read_errors::{is_erased_content, is_purged_content};
use crate::erase_test_support::{
    local_kms, memory_item, on_shared_slot, purged_derivative, seed_hub, spec, unique,
};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::EraseStore;
use clio_types::ErrorCode;

fn check(store: &impl EraseStore) {
    let bank = unique("b-erased-rows");
    let subject = unique("s-erased");
    // One item under the shared key, then one under the key of the bank.
    store.sql(&on_shared_slot(&[&bank], &subject));
    let mut under_other_key = memory_item(&bank, &unique("shared-key"), &subject);
    under_other_key.tx_from = "2026-06-02T00:00:00Z".into();
    store
        .create_memory_item(&under_other_key, "tester")
        .unwrap();
    let slot = crate::subject_bank_slot(store.keys(), &bank, &subject).unwrap();
    store.sql(&format!(
        "UPDATE subject_bank_keys SET slot = '{slot}'
         WHERE bank_id = '{bank}' AND subject_id = '{subject}'"
    ));
    let under_own_key = seed_hub(store, &bank, &subject);
    seed_hub(store, &bank, &unique("s-live"));
    let derived = purged_derivative(store, &bank).id;
    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();

    let cleared = |id: &str| {
        store
            .inspect_content_ciphertext(&bank, id)
            .unwrap()
            .is_none()
    };
    assert!(cleared(&under_other_key.id), "sealed under another key");
    assert!(!cleared(&under_own_key), "sealed under the key of the bank");
    let verdict = |id: &str| {
        let error = store.get_memory_item(&bank, id).expect_err("no content");
        (
            error.code,
            is_purged_content(store, &bank, id, &error).unwrap(),
            is_erased_content(store, &bank, id, &error).unwrap(),
        )
    };
    let erased = (ErrorCode::ErasedSubject, false, true);
    assert_eq!(verdict(&under_other_key.id), erased);
    assert_eq!(verdict(&under_own_key), erased);
    assert_eq!(
        verdict(&derived),
        (ErrorCode::UnreadableContent, true, true)
    );

    // The newest row of the subject is the one without content.
    for as_of in [None, Some("2026-06-03T00:00:00Z")] {
        let error = store
            .get_item_by_subject(&bank, &subject, as_of)
            .expect_err("no content");
        assert_eq!(error.code, ErrorCode::ErasedSubject, "{as_of:?}");
    }
}

#[test]
fn sqlite_reads_every_row_of_an_erased_subject_as_erased() {
    check(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_reads_every_row_of_an_erased_subject_as_erased() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    check(&PostgresStore::open(url.as_str(), local_kms()).unwrap());
}
