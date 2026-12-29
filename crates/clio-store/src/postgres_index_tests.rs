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
//! - The Postgres match and order rule of lexical search
//! - The rule that a derived write keeps an item's sync time, on both backends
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
use crate::index_store::IndexStore;
use crate::index_store::index_store_tests::{item, run_index_suite};
use crate::migrate::IntoAmError;
use crate::model::{EMBEDDING_DIMS, VectorSlot};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::sync_store::SyncStore;
use crate::test_unique::unique;
use clio_types::ItemKind;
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

#[test]
fn postgres_lexical_search_matches_any_word_and_puts_every_word_first() {
    let _guard = crate::lock_pg_test();
    let schema = crate::ScopedSchema::new(&crate::db_url::postgres_url_from_env());
    let store = schema.open();
    let bank = unique("any-word-bank");
    let texts = ["zebra crossing", "yesterday near the zebra", "lion"];
    let ids = texts.map(|text| {
        let id = unique("any-word");
        let entry = item(&id, &bank, ItemKind::Semantic, text);
        store.create_memory_item(&entry, "actor").unwrap();
        store.put_lexical_doc(&bank, &id, text).unwrap();
        id
    });

    let hits = store
        .lexical_search(&bank, "zebra yesterday", &[], 5)
        .unwrap();
    let found: Vec<&str> = hits.iter().map(|hit| hit.item_id.as_str()).collect();
    assert_eq!(found, [ids[1].as_str(), ids[0].as_str()]);
    // The partial hit scores higher, so the score alone would order them wrong.
    assert!(hits[0].score < hits[1].score, "{hits:?}");
}

/// Sync reads an item's feed stamp as the time of its last change, so a write
/// that only serves search or recall must leave it as it is.
fn assert_derived_writes_keep_sync_time<S: Store + IndexStore + SyncStore>(store: &S) {
    let bank = unique("sync-time-bank");
    let [first, second] = ["heron", "otter"].map(|text| {
        let id = unique("sync-time");
        let entry = item(&id, &bank, ItemKind::Semantic, text);
        store.create_memory_item(&entry, "actor").unwrap();
        id
    });
    let stamps = || -> Vec<(String, String)> {
        let rows = store.feed_items(&bank, "1970-01-01T00:00:00Z", 10);
        let rows = rows.unwrap().into_iter();
        rows.map(|row| (row.entity_id, row.transaction_time))
            .collect()
    };
    let written = stamps();
    assert_eq!(written.len(), 2, "{written:?}");

    store.put_lexical_doc(&bank, &first, "heron").unwrap();
    assert_eq!(stamps(), written, "keyword write");
    let vector = VectorSlot {
        item_id: first.clone(),
        bank_id: bank.clone(),
        model_id: crate::DEFAULT_EMBEDDING_MODEL.into(),
        embedding: vec![0.5; EMBEDDING_DIMS],
    };
    store.upsert_vector(&vector).unwrap();
    assert_eq!(stamps(), written, "vector write");
    store
        .reinforce_assoc_edge(&bank, &first, &second, 1_000, 0.5)
        .unwrap();
    assert_eq!(stamps(), written, "link write");
    assert!(store.delete_lexical_doc(&bank, &first).unwrap());
    assert_eq!(stamps(), written, "keyword delete");
    assert!(store.delete_vector(&bank, &first).unwrap());
    assert_eq!(stamps(), written, "vector delete");
    store.cleanup_orphans(Some(&bank)).unwrap();
    assert_eq!(stamps(), written, "orphan sweep");
}

#[test]
fn derived_writes_keep_the_sync_time_on_postgres() {
    let _guard = crate::lock_pg_test();
    let schema = crate::ScopedSchema::new(&crate::db_url::postgres_url_from_env());
    assert_derived_writes_keep_sync_time(&schema.open());
}

#[test]
fn derived_writes_keep_the_sync_time_on_sqlite() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    assert_derived_writes_keep_sync_time(&store);
}
