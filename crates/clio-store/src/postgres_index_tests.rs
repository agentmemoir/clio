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
use crate::postgres::PostgresStore;
use crate::store::Store;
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
