// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for compliance-erasure store contract test
//! scenarios (SQLite and Postgres) using the shared fixtures.
//!
//! ## Owns
//! - Erasure test scenarios: shred/purge, validation, hub referrers,
//!   cross-bank fan-out
//!
//! ## Does not own
//! - Test fixtures and shared assertions (`erase_test_support`)
//! - The erasure transaction under test (`sqlite_erase` / `postgres_erase`)
//!
//! ## Boundary
//!
//! Changes to erasure scenario coverage should normally require changes here.
//! Changes to fixture shape should normally require `erase_test_support`.
//!
//! Keep this module focused on erasure test scenarios.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::erase_test_support::{
    assert_erased, link_hub, local_kms, memory_item, on_shared_slot, seed, seed_ghost, seed_hub,
    spec, unique, validation_arms,
};
use crate::index_store::IndexStore;
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use clio_types::ErrorCode;

#[test]
fn postgres_erase_shreds_and_purges() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    let bank = unique("pg-erase");
    let subject = unique("subject");
    let (item_a, parent) = seed(&store, &bank, &subject);
    let request = unique("req");

    let listed = store.list_subject_items(&bank, &subject).unwrap();
    assert_eq!(listed.len(), 2);
    assert!(!store.subject_dek_destroyed(&bank, &subject).unwrap());

    let outcome = store
        .erase_subject(&spec(&bank, &subject, &request))
        .unwrap();
    assert_eq!(outcome.item_ids.len(), 2);
    assert!(outcome.vectors_purged >= 1);
    assert!(outcome.assoc_edges_purged >= 1);
    assert!(outcome.memtree_nodes_purged >= 2);

    assert_erased(&store, &store, &bank, &subject, &request, &parent, &item_a);
    assert_eq!(
        store.get_memory_item(&bank, &item_a).unwrap_err().code,
        ErrorCode::ErasedSubject
    );
}

/// PostgreSQL half: after the erase, no item row carries a
/// non-null `content_tsv` for the erased item. The row itself may be gone; a
/// surviving row must at least have lost its derived column.
#[test]
fn postgres_erase_clears_the_lexical_derived_column() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    let bank = unique("pg-erase-lex");
    let subject = unique("subject");
    let item = unique("item-lex");
    store
        .create_memory_item(&memory_item(&bank, &item, &subject), "tester")
        .unwrap();
    IndexStore::put_lexical_doc(&store, &bank, &item, "kryptonite zephyr").unwrap();

    let tsv_present = |store: &PostgresStore, item: &str, bank: &str| -> i64 {
        store
            .with_client(|client| {
                client
                    .query_one(
                        "SELECT COUNT(*) AS n FROM items
                         WHERE id = $1 AND bank_id = $2 AND content_tsv IS NOT NULL",
                        &[&item, &bank],
                    )
                    .am("count rows with content_tsv")
                    .map(|row| row.get::<_, i64>(0))
            })
            .unwrap()
    };
    assert_eq!(
        tsv_present(&store, &item, &bank),
        1,
        "derived column present before the erase"
    );

    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();

    assert_eq!(
        tsv_present(&store, &item, &bank),
        0,
        "the erase cleared the lexical derived copy"
    );
}

#[test]
fn postgres_erase_validation_ghost_and_probe_arms() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    let bank = unique("pg-erase-edges");
    let subject = unique("subject");
    let request = unique("req");
    validation_arms(&store, &bank, &subject, &request);

    // Unknown subject: no invalid tombstone.
    let missing = unique("missing");
    let miss_req = unique("req");
    let err = store
        .erase_subject(&spec(&bank, &missing, &miss_req))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let missing_tombs = store.read_tombstones(&bank, &miss_req).unwrap();
    assert!(missing_tombs.is_empty(), "{missing_tombs:?}");

    let ghost_subject = unique("ghost-subject");
    seed_ghost(&store, &bank, &ghost_subject);
    let ghost_request = unique("req");
    let outcome = store
        .erase_subject(&spec(&bank, &ghost_subject, &ghost_request))
        .unwrap();
    assert_eq!(outcome.memtree_nodes_purged, 1);

    // A subject with a key but no items still shreds and writes one
    // subject-level tombstone with no item hash.
    let key_only = unique("key-only");
    store.kms().ensure_dek(&key_only).unwrap();
    store
        .upsert_subject_key_ref(&bank, &key_only, "local:key-only:v1", "active")
        .unwrap();
    let ko_request = unique("req");
    let outcome = store
        .erase_subject(&spec(&bank, &key_only, &ko_request))
        .unwrap();
    assert!(outcome.item_ids.is_empty(), "{:?}", outcome.item_ids);
    assert_eq!(outcome.tombstones_written, 1);
    let toms = store.read_tombstones(&bank, &ko_request).unwrap();
    assert_eq!(toms.len(), 1);
    assert!(toms[0].item_id_hash.is_none());
    assert!(store.subject_dek_destroyed(&bank, &key_only).unwrap());
}

#[test]
fn postgres_erase_purges_referencing_derived_hubs() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    let bank = unique("pg-hub");
    let subject = unique("subject");
    let item_a = unique("item");
    store
        .create_memory_item(&memory_item(&bank, &item_a, &subject), "tester")
        .unwrap();
    let hub_subject = unique("hub-subject");
    let hub = seed_hub(&store, &bank, &hub_subject);
    link_hub(&store, &bank, &hub, &item_a);
    assert!(store.get_snapshot(&bank, &hub).unwrap().is_some());

    let outcome = store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();
    assert_eq!(outcome.derived_items_purged, 1);
    assert!(store.get_snapshot(&bank, &hub).is_err());
    assert!(!store.subject_dek_destroyed(&bank, &hub_subject).unwrap());
}

#[test]
fn postgres_erase_fans_out_to_other_banks_before_dek_shred() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    let home = unique("pg-home-bank");
    let request_bank = unique("pg-request-bank");
    let subject = unique("subject");
    store
        .test_execute(&on_shared_slot(&[&home], &subject))
        .unwrap();
    let (item_a, parent) = seed(&store, &home, &subject);

    let outcome = store
        .erase_subject(&spec(&request_bank, &subject, &unique("req")))
        .unwrap();
    assert_eq!(outcome.item_ids.len(), 2);
    assert!(outcome.vectors_purged >= 1);
    assert!(outcome.memtree_nodes_purged >= 2);
    assert!(
        store
            .subject_dek_destroyed(&request_bank, &subject)
            .unwrap()
    );
    assert_eq!(
        store.get_memory_item(&home, &item_a).unwrap_err().code,
        ErrorCode::ErasedSubject
    );
    let node = store.get_memtree_node(&home, &parent).unwrap().expect("p");
    assert!(node.dirty);
    assert!(node.summary_gist.is_none());
}

#[path = "compliance_store_erase_tests_persona_tests.rs"]
mod persona_context;
