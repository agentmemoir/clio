// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that a write of an item's content or
//! index rows does not refill an item an erasure emptied, on either backend.
//!
//! ## Owns
//! - The lexical, vector, and opaque writes of a purged item and of an item of an
//!   erased subject
//!
//! ## Does not own
//! - The check itself (`erased_row_guard`)
//! - Erasure fixtures (`erase_test_support`)
//!
//! ## Boundary
//!
//! A new writer of rows of a stored item should normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::batch_model::BatchStore;
use crate::compliance_store::ComplianceStore;
use crate::erase_test_support::{local_kms, opaque_write, purged_derivative, seed_hub, spec};
use crate::index_store::IndexStore;
use crate::model::{EMBEDDING_DIMS, VectorSlot};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::{AmError, ErrorCode};

fn vector(bank: &str, item: &str) -> VectorSlot {
    VectorSlot {
        item_id: item.into(),
        bank_id: bank.into(),
        model_id: crate::DEFAULT_EMBEDDING_MODEL.into(),
        embedding: vec![0.0; EMBEDDING_DIMS],
    }
}

/// Both index writes of `item` are refused with `code` and leave no row.
fn assert_not_indexed(store: &(impl Store + IndexStore), bank: &str, item: &str, code: ErrorCode) {
    let refused = |wrote: Result<(), AmError>| {
        let refusal = wrote.expect_err("refused");
        let named = refusal.message.contains(item) || code == ErrorCode::ErasedSubject;
        assert!(named, "the refusal names the item: {refusal}");
        refusal.code
    };
    let lexical = store.put_lexical_doc(bank, item, "text read before the erasure");
    assert_eq!(refused(lexical), code);
    assert_eq!(refused(store.upsert_vector(&vector(bank, item))), code);
    assert!(
        !store.delete_lexical_doc(bank, item).unwrap(),
        "no document"
    );
    assert!(!store.delete_vector(bank, item).unwrap(), "no vector");
}

fn check_index_writes(store: &(impl Store + IndexStore + ComplianceStore)) {
    let bank = unique("b-index-guard");
    let purged = purged_derivative(store, &bank).id;
    assert_not_indexed(store, &bank, &purged, ErrorCode::UnreadableContent);

    let subject = unique("s-index-guard");
    let erased = seed_hub(store, &bank, &subject);
    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();
    assert_not_indexed(store, &bank, &erased, ErrorCode::ErasedSubject);

    let live = seed_hub(store, &bank, &unique("s-live"));
    store.put_lexical_doc(&bank, &live, "text").unwrap();
    store.upsert_vector(&vector(&bank, &live)).unwrap();
    assert!(store.delete_lexical_doc(&bank, &live).unwrap());
    assert!(store.delete_vector(&bank, &live).unwrap());

    let absent = store.put_lexical_doc(&bank, &unique("no-such-item"), "text");
    assert_eq!(absent.unwrap_err().code, ErrorCode::ItemNotFound);
}

fn check_opaque_write(store: &(impl Store + BatchStore + ComplianceStore)) {
    let bank = unique("b-opaque-guard");
    let live = seed_hub(store, &bank, &unique("s-live"));
    let body = store
        .inspect_content_ciphertext(&bank, &live)
        .unwrap()
        .unwrap();
    let purged = purged_derivative(store, &bank);
    let before = store.inspect_content_ciphertext(&bank, &purged.id).unwrap();

    let write = opaque_write(&bank, &purged.id, &purged.subject_id, &body);
    let refused = store.apply_batch(&[write]).expect_err("refused");
    assert_eq!(refused.code, ErrorCode::UnreadableContent, "{refused}");
    assert!(refused.message.contains(&purged.id), "{refused}");
    let after = store.inspect_content_ciphertext(&bank, &purged.id).unwrap();
    assert_eq!(after, before, "the item stays empty");
}

fn pg_store() -> (crate::PgTestGuard, PostgresStore) {
    let guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    (guard, store)
}

#[test]
fn sqlite_index_writes_of_an_erased_item_are_refused() {
    check_index_writes(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_index_writes_of_an_erased_item_are_refused() {
    let (_guard, store) = pg_store();
    check_index_writes(&store);
}

#[test]
fn sqlite_an_opaque_write_does_not_refill_a_purged_item() {
    check_opaque_write(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_an_opaque_write_does_not_refill_a_purged_item() {
    let (_guard, store) = pg_store();
    check_opaque_write(&store);
}
