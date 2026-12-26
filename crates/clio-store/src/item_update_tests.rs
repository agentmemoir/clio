// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that `update_memory_item` refuses a crypto-shredded
//! subject and an item whose content an erasure purged, and changes no stored
//! content when it does.
//!
//! ## Owns
//! - SQLite + Postgres regression coverage for the update path after erasure
//!
//! ## Does not own
//! - The update transaction body and its erasure guard (`item_update`)
//! - The erasure fixtures (`erase_test_support`)
//!
//! ## Boundary
//!
//! Changes to the update-path erasure contract should normally update tests
//! here. Changes to fixture shape should require `erase_test_support`.
//!
//! Test-only. Never compiled into production builds.

use crate::batch_model::{BatchStore, BatchWrite};
use crate::compliance_store::ComplianceStore;
use crate::db_url::postgres_url_from_env;
use crate::erase_test_support::{local_kms, memory_item, purged_derivative, spec, unique};
use crate::pg_lock::lock_pg_test;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use clio_types::{ErrorCode, MemoryItem};
use std::sync::Arc;

/// A same-subject revision of `seeded` with new gist and stamp: the update
/// would rewrite content if it were allowed through.
fn revised(seeded: &MemoryItem) -> MemoryItem {
    let mut revised = seeded.clone();
    revised.gist = Some("revised after erasure".into());
    revised.updated_at = "2026-07-01T00:00:00Z".into();
    revised
}

#[test]
fn sqlite_update_for_erased_subject_is_refused_and_content_unchanged() {
    let kms = local_kms();
    let store = SqliteStore::open_in_memory(Arc::clone(&kms)).unwrap();
    let bank = unique("upd-erase-bank");
    let subject = unique("upd-erase-subject");
    let item_id = unique("upd-erase-item");
    let seeded = memory_item(&bank, &item_id, &subject);
    store.create_memory_item(&seeded, "tester").unwrap();
    store
        .erase_subject(&spec(&bank, &subject, &unique("upd-erase-request")))
        .unwrap();
    let before = store
        .inspect_content_ciphertext(&bank, &item_id)
        .unwrap()
        .expect("seeded content ciphertext");

    let err = store
        .update_memory_item(&revised(&seeded), "tester")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ErasedSubject, "{err}");
    let after = store
        .inspect_content_ciphertext(&bank, &item_id)
        .unwrap()
        .expect("content ciphertext survives the refused update");
    assert_eq!(before, after, "a refused update must not rewrite content");
}

#[test]
fn postgres_update_for_erased_subject_is_refused_and_content_unchanged() {
    let _guard = lock_pg_test();
    let url = postgres_url_from_env();
    let kms = local_kms();
    let store = match PostgresStore::open(url.as_str(), Arc::clone(&kms)) {
        Ok(store) => store,
        Err(err) => {
            crate::pg_skip::unreachable_pg_or_skip("item update erasure guard", &err);
            return;
        }
    };
    let bank = unique("pg-upd-erase-bank");
    let subject = unique("pg-upd-erase-subject");
    let item_id = unique("pg-upd-erase-item");
    let seeded = memory_item(&bank, &item_id, &subject);
    store.create_memory_item(&seeded, "tester").unwrap();
    store
        .erase_subject(&spec(&bank, &subject, &unique("pg-upd-erase-request")))
        .unwrap();
    let before = store
        .inspect_content_ciphertext(&bank, &item_id)
        .unwrap()
        .expect("seeded content ciphertext");

    let err = store
        .update_memory_item(&revised(&seeded), "tester")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ErasedSubject, "{err}");
    let after = store
        .inspect_content_ciphertext(&bank, &item_id)
        .unwrap()
        .expect("content ciphertext survives the refused update");
    assert_eq!(before, after, "a refused update must not rewrite content");
    store
        .test_execute(&format!(
            "DELETE FROM index_pending WHERE bank_id = '{bank}'; \
             DELETE FROM items WHERE bank_id = '{bank}'; \
             DELETE FROM subject_keys WHERE subject_id = '{subject}'; \
             DELETE FROM compliance_tombstones WHERE bank_id = '{bank}';"
        ))
        .unwrap();
}

#[test]
fn sqlite_update_cannot_close_a_row_before_it_began() {
    let store = SqliteStore::open_in_memory(local_kms()).unwrap();
    let (bank, id) = (unique("upd-close-bank"), unique("upd-close-item"));
    let mut seeded = memory_item(&bank, &id, &unique("upd-close-subject"));
    seeded.valid_from = "2026-06-01T00:00:00Z".into();
    store.create_memory_item(&seeded, "tester").unwrap();
    let mut closed = revised(&seeded);
    closed.valid_until = Some("2020-01-01T00:00:00Z".into());

    let err = store.update_memory_item(&closed, "tester").unwrap_err();

    assert_eq!(err.code, ErrorCode::InvalidArgument, "{err:?}");
    let row = store.get_memory_item(&bank, &id).unwrap().unwrap();
    assert_eq!(row.valid_until, None);
}

/// The whole update path on one backend: a plain update is kept, a close
/// before the row began is refused, and a missing or moved row is refused.
fn check_update_path(store: &dyn Store, bank: &str) {
    let id = unique("upd-path-item");
    let mut seeded = memory_item(bank, &id, &unique("upd-path-subject"));
    seeded.valid_from = "2026-06-01T00:00:00Z".into();
    store.create_memory_item(&seeded, "tester").unwrap();
    let mut closed = revised(&seeded);
    closed.valid_until = Some("2026-07-01T00:00:00Z".into());
    store.update_memory_item(&closed, "tester").unwrap();
    // An unchanged stored close does not block a later update.
    store.update_memory_item(&closed, "tester").unwrap();

    closed.valid_until = Some("2020-01-01T00:00:00Z".into());
    let err = store.update_memory_item(&closed, "tester").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{err:?}");
    let row = store.get_memory_item(bank, &id).unwrap().unwrap();
    assert_eq!(row.valid_until.as_deref(), Some("2026-07-01T00:00:00Z"));

    let mut moved = revised(&seeded);
    moved.subject_id = unique("upd-path-other");
    let err = store.update_memory_item(&moved, "tester").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{err:?}");
    let mut missing = revised(&seeded);
    missing.id = unique("upd-path-missing");
    let err = store.update_memory_item(&missing, "tester").unwrap_err();
    assert_eq!(err.code, ErrorCode::ItemNotFound, "{err:?}");
}

#[test]
fn sqlite_update_path_keeps_and_refuses() {
    let store = SqliteStore::open_in_memory(local_kms()).unwrap();
    check_update_path(&store, &unique("upd-path-bank"));
}

#[test]
fn postgres_update_path_keeps_and_refuses() {
    let _guard = lock_pg_test();
    let url = postgres_url_from_env();
    let store = match PostgresStore::open(url.as_str(), local_kms()) {
        Ok(store) => store,
        Err(err) => {
            crate::pg_skip::unreachable_pg_or_skip("item update path", &err);
            return;
        }
    };
    let bank = unique("pg-upd-path-bank");
    check_update_path(&store, &bank);
    store
        .test_execute(&format!(
            "DELETE FROM index_pending WHERE bank_id = '{bank}'; \
             DELETE FROM items WHERE bank_id = '{bank}';"
        ))
        .unwrap();
}

/// A writer that read an item before an erasure purged it writes nothing back,
/// through the single update and through the batch.
fn check_stale_update_is_refused(store: &(impl Store + ComplianceStore + BatchStore), bank: &str) {
    let stale = purged_derivative(store, bank);
    let err = store
        .update_memory_item(&revised(&stale), "tester")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::UnreadableContent, "{err}");
    store
        .apply_batch(&[BatchWrite::UpsertMemoryItem {
            item: revised(&stale),
            actor: "tester".into(),
        }])
        .unwrap_err();
    let content = store.inspect_content_ciphertext(bank, &stale.id).unwrap();
    assert_eq!(content, None, "the purged content stays purged");
}

#[test]
fn sqlite_update_of_purged_content_is_refused() {
    let store = SqliteStore::open_in_memory(local_kms()).unwrap();
    check_stale_update_is_refused(&store, &unique("upd-purged-bank"));
}

#[test]
fn postgres_update_of_purged_content_is_refused() {
    let _guard = lock_pg_test();
    let store = PostgresStore::open(postgres_url_from_env().as_str(), local_kms()).unwrap();
    check_stale_update_is_refused(&store, &unique("pg-upd-purged-bank"));
}
