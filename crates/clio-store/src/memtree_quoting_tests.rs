// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that no MemTree read of the store answers
//! the leaf of an item that holds text of a discarded one, on SQLite and Postgres.
//!
//! ## Owns
//! - The units built from a discarded item: current, closed and corrected
//! - The leaves that stay: a correction of the discarded item, and a revision that
//!   was built again without it
//! - The leaves an earlier release kept, before and after the first open
//!
//! ## Does not own
//! - The leaf of the discarded item alone (`memtree_discarded_tests`)
//! - Which leaves a search for missing ones names (`memtree_unplaced_tests`)
//! - The rule for what quotes what (`distilled_referrers`)
//!
//! ## Boundary
//!
//! A new read of stored nodes should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::Store;
use crate::distilled_evidence::evidence_from_items;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::{local_kms, seed_hub};
use crate::memtree_bank::memtree_unplaced::memtree_unplaced_tests::{discard, revise};
use crate::memtree_erasures::memtree_erasures_tests::{EARLIER, node};
use crate::memtree_model::MemTreeQuery;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::subject_slot::subject_slot_fixtures::{LATER, SlotStore, on_sqlite};
use crate::test_unique::unique;
use std::sync::Arc;

/// Write the next revision of the unit of `hub`, built from `sources`.
fn distill(store: &dyn Store, bank: &str, hub: &str, sources: &[&str]) -> String {
    let unit = format!("hub-distill:{bank}:{hub}");
    let owned: Vec<String> = sources.iter().map(ToString::to_string).collect();
    let mut next = record(bank, &unit, hub, &owned);
    let prior = store.get_distilled_unit(bank, &unit).unwrap();
    if let Some(prior) = &prior {
        next.revision = prior.revision + 1;
        next.evidence.clone_from(&prior.evidence);
    }
    let read = |id: &&str| store.get_memory_item(bank, id).unwrap().unwrap();
    let cluster: Vec<_> = [hub].iter().chain(sources).map(read).collect();
    next.record_evidence(evidence_from_items(&cluster), LATER);
    let id = next.current_revision_item_id();
    let item = hub_item(bank, &id, "s-unit", hub, sources);
    if prior.is_none() {
        store.commit_distilled_unit(&item, &next, "agent").unwrap();
    } else {
        store.revise_distilled_unit(&next, &item, "agent").unwrap();
    }
    id
}

/// The ids of the first `limit` nodes a query answers.
fn answered(store: &dyn Store, bank: &str, limit: usize) -> Vec<String> {
    let query = MemTreeQuery {
        bank_id: bank.into(),
        limit: Some(limit),
        ..MemTreeQuery::default()
    };
    let rows = store.query_memtree_nodes(&query).unwrap();
    rows.into_iter().map(|row| row.id).collect()
}

/// The ids of the stored nodes, also of those no read answers.
fn stored(store: &dyn Store, bank: &str) -> Vec<String> {
    let (_, rows) = store.memtree_rows(bank).unwrap();
    let mut ids: Vec<String> = rows.into_iter().map(|row| row.id).collect();
    ids.sort();
    ids
}

fn check_units<S: SlotStore>(open: &dyn Fn() -> S) {
    let store = open();
    let bank = unique("b-units");
    let seed = || seed_hub(&store, &bank, &unique("s-item"));
    let (source, other, hub, plain) = (seed(), seed(), seed(), seed());
    let copied_hub = seed();
    let closed = distill(&store, &bank, &hub, &[&source, &other]);
    let current = distill(&store, &bank, &hub, &[&source, &other]);
    let copied = distill(&store, &bank, &copied_hub, &[&source]);
    let copy = revise(&store, &bank, &copied);
    let fixed = revise(&store, &bank, &source);
    // The hidden leaves sort first, so a limit counts them if a query reads them.
    let hidden = [
        ("1-source", &source),
        ("2-closed", &closed),
        ("3-current", &current),
        ("4-copied", &copied),
        ("5-copy", &copy),
    ];
    let shown = [("6-fixed", &fixed), ("7-plain", &plain)];
    let id = |name: &str| format!("{bank}:{name}");
    let store_leaves = |store: &S| {
        for (name, item) in hidden.iter().chain(&shown) {
            let count = store.memtree_erasures(&bank, &[]).unwrap().count;
            let leaf = node(&bank, &id(name), Some(item));
            assert!(store.upsert_memtree_node(&leaf, count).unwrap());
        }
    };
    store_leaves(&store);
    assert_eq!(answered(&store, &bank, 9).len(), 7);

    discard(&store, &bank, &source);
    let left = shown.map(|(name, _)| id(name));
    assert_eq!(
        stored(&store, &bank),
        left,
        "the discard deletes the leaves"
    );

    // An earlier release kept them.
    store_leaves(&store);
    let asked: Vec<String> = hidden
        .iter()
        .chain(&shown)
        .map(|(_, item)| (*item).clone())
        .collect();
    let mut removed = store.memtree_erasures(&bank, &asked).unwrap().erased_items;
    removed.sort();
    let mut expected = hidden.map(|(_, item)| item.clone());
    expected.sort();
    assert_eq!(removed, expected);
    assert_eq!(answered(&store, &bank, 9), left);
    assert_eq!(answered(&store, &bank, 1), left[..1]);
    for (name, _) in hidden {
        assert_eq!(
            store.get_memtree_node(&bank, &id(name)).unwrap(),
            None,
            "{name}"
        );
    }
    for (name, _) in shown {
        assert!(
            store.get_memtree_node(&bank, &id(name)).unwrap().is_some(),
            "{name}"
        );
    }

    // A revision without the source is answered, and closes the one that has it.
    let rebuilt = distill(&store, &bank, &hub, &[&other]);
    let count = store.memtree_erasures(&bank, &[]).unwrap().count;
    let leaf = node(&bank, &id("8-rebuilt"), Some(&rebuilt));
    assert!(store.upsert_memtree_node(&leaf, count).unwrap());
    let left = ["6-fixed", "7-plain", "8-rebuilt"].map(id);
    assert_eq!(answered(&store, &bank, 9), left);
    assert_eq!(
        store.get_memtree_node(&bank, &id("3-current")).unwrap(),
        None
    );

    assert_eq!(stored(&store, &bank).len(), 8);
    store.sql(EARLIER);
    drop(store);
    assert_eq!(
        stored(&open(), &bank),
        left,
        "the first open deletes the rest"
    );
}

#[test]
fn sqlite_no_read_answers_a_leaf_that_quotes_a_discarded_item() {
    on_sqlite(|open| check_units(open));
}

#[test]
fn postgres_no_read_answers_a_leaf_that_quotes_a_discarded_item() {
    let _guard = crate::pg_lock::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let kms = local_kms();
    check_units(&|| PostgresStore::open(schema.url(), Arc::clone(&kms)).unwrap());
}
