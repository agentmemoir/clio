// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that no MemTree read answers the leaf of
//! a discarded item, on SQLite and Postgres.
//!
//! ## Owns
//! - A leaf an earlier release kept for a discarded item: not read, and reported
//!   to a tree that holds it
//! - A discard, which clears the leaf of its item and every summary of its bank
//!
//! ## Does not own
//! - What the MemTree tools answer from a tree in memory (`memtree_tools_forest_tests`)
//!
//! ## Boundary
//!
//! A new read of stored MemTree rows should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::Store;
use crate::erase_test_support::{local_kms, seed_hub};
use crate::memtree_erasures::MemTreeErasureStore;
use crate::memtree_model::{MemTreeNodeRecord, MemTreeQuery};
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::SlotStore;
use crate::test_unique::unique;

const STAMP: &str = "2026-06-02T00:00:00Z";

/// A leaf of `item`, or a summary when there is none.
fn node(bank: &str, id: &str, item: Option<&str>) -> MemTreeNodeRecord {
    MemTreeNodeRecord {
        id: id.into(),
        bank_id: bank.into(),
        parent_id: None,
        item_id: item.map(Into::into),
        depth: i32::from(item.is_none()),
        interval_start: "2026-06-01".into(),
        interval_end: "2026-06-01".into(),
        child_ids: vec![],
        summary_gist: Some("a text".into()),
        dirty: false,
        generation: 1,
        refreshing: false,
        task_id: None,
        last_error: None,
        created_at: "2026-06-01T00:00:00Z".into(),
        updated_at: "2026-06-01T00:00:00Z".into(),
    }
}

/// The stored ids of `bank` a query answers, each with whether it holds a text.
fn answered(store: &impl Store, bank: &str) -> Vec<(String, bool)> {
    let query = MemTreeQuery {
        bank_id: bank.into(),
        ..MemTreeQuery::default()
    };
    let rows = store.query_memtree_nodes(&query).unwrap().into_iter();
    let mut ids: Vec<_> = rows
        .map(|row| (row.id, row.summary_gist.is_some()))
        .collect();
    ids.sort();
    ids
}

/// An earlier release discarded an item and kept its leaf: no read answers it.
fn check_kept_leaf(store: &(impl SlotStore + MemTreeErasureStore)) {
    let bank = unique("b-kept-leaf");
    let gone = seed_hub(store, &bank, &unique("s-gone"));
    let id = format!("{bank}:leaf");
    let leaf = node(&bank, &id, Some(&gone));
    assert!(store.upsert_memtree_node(&leaf, 0).unwrap());
    assert_eq!(answered(store, &bank), [(id.clone(), true)]);

    store.sql(&format!(
        "UPDATE items SET discarded_at = '{STAMP}' WHERE id = '{gone}'"
    ));

    assert_eq!(store.get_memtree_node(&bank, &id).unwrap(), None);
    assert_eq!(answered(store, &bank), []);
    let asked = std::slice::from_ref(&gone);
    let seen = store.memtree_erasures(&bank, asked).unwrap();
    assert_eq!(seen.erased_items, asked);
}

/// A discard clears the leaf of its item and every summary of its bank, and the
/// store then takes a node only from a caller that knows it.
fn check_discard(store: &(impl SlotStore + MemTreeErasureStore)) {
    let bank = unique("b-discard");
    let gone = seed_hub(store, &bank, &unique("s-gone"));
    let kept = seed_hub(store, &bank, &unique("s-kept"));
    let id = |name: &str| format!("{bank}:{name}");
    let rows = [
        node(&bank, &id("1-gone"), Some(&gone)),
        node(&bank, &id("2-kept"), Some(&kept)),
        node(&bank, &id("3-summary"), None),
    ];
    for row in &rows {
        assert!(store.upsert_memtree_node(row, 0).unwrap(), "{}", row.id);
    }

    store
        .discard_item(&bank, &gone, "withdrawn", STAMP, "agent")
        .unwrap();

    let left = [(id("2-kept"), true), (id("3-summary"), false)];
    assert_eq!(answered(store, &bank), left);
    assert!(!store.upsert_memtree_node(&rows[0], 0).unwrap());
}

#[test]
fn sqlite_a_kept_leaf_of_a_discarded_item_is_not_read() {
    check_kept_leaf(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_a_kept_leaf_of_a_discarded_item_is_not_read() {
    let (_guard, store) = pg_store();
    check_kept_leaf(&store);
}

#[test]
fn sqlite_a_discard_clears_the_leaf_and_the_summaries() {
    check_discard(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_a_discard_clears_the_leaf_and_the_summaries() {
    let (_guard, store) = pg_store();
    check_discard(&store);
}
