// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which MemTree rows the store takes after an
//! erasure, on SQLite and Postgres.
//!
//! ## Owns
//! - The count a node write compares, and the items an erasure cleared
//! - The leaves and summaries an erasure clears
//! - A node write that waits for an erasure of its bank
//! - The first open, which clears the nodes an earlier release stored, once
//!
//! ## Does not own
//! - Dropping erased items from a tree in memory (the MemTree engine)
//! - Row round-trips (`sqlite_memtree_tests`)
//!
//! ## Boundary
//!
//! A new rule for storing or clearing a node should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::distilled_source_guard::lock_unit_writes;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::{link_hub, local_kms, seed_hub, spec};
use crate::memtree_erasures::MemTreeErasureStore;
use crate::memtree_model::{MemTreeNodeRecord, MemTreeQuery};
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::{
    SlotStore, give_own_key, on_sqlite, shred_own_key, shred_shared_key,
};
use crate::test_unique::unique;
use crate::{ComplianceStore, Store};
use std::collections::BTreeSet;
use std::sync::Arc;

/// A leaf of `item`, or a summary when there is none.
pub(super) fn node(bank: &str, id: &str, item: Option<&str>) -> MemTreeNodeRecord {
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

/// The stored node ids of `bank` that hold a text, and those that hold none.
fn stored(store: &impl Store, bank: &str) -> (Vec<String>, Vec<String>) {
    let query = MemTreeQuery {
        bank_id: bank.into(),
        ..MemTreeQuery::default()
    };
    let mut rows = store.query_memtree_nodes(&query).unwrap();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    let (with, without): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(|row| row.summary_gist.is_some());
    let ids = |rows: Vec<MemTreeNodeRecord>| rows.into_iter().map(|row| row.id).collect();
    (ids(with), ids(without))
}

fn count(store: &impl MemTreeErasureStore, bank: &str) -> i64 {
    store.memtree_erasures(bank, &[]).unwrap().count
}

/// An erasure clears the leaves of the erased and derived items and every summary
/// of its bank, and the store then takes a node only from a caller that knows it.
fn check_erasure(store: &(impl Store + ComplianceStore)) {
    let (bank, other) = (unique("b-tree"), unique("b-other"));
    let subject = unique("s-erased");
    let erased = seed_hub(store, &bank, &subject);
    let derived = seed_hub(store, &bank, &unique("s-derived"));
    let kept = seed_hub(store, &bank, &unique("s-kept"));
    link_hub(store, &bank, &derived, &erased);
    let id = |name: &str| format!("{bank}:{name}");
    let rows = [
        node(&bank, &id("1-erased"), Some(&erased)),
        node(&bank, &id("2-erased-again"), Some(&erased)),
        node(&bank, &id("3-derived"), Some(&derived)),
        node(&bank, &id("4-kept"), Some(&kept)),
        node(&bank, &id("5-summary"), None),
        node(&bank, &id("6-summary"), None),
        node(&other, &format!("{other}:summary"), None),
    ];
    for row in &rows {
        assert!(store.upsert_memtree_node(row, 0).unwrap(), "{}", row.id);
    }

    let outcome = store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();

    assert_eq!(
        outcome.memtree_nodes_purged, 5,
        "three leaves, two summaries"
    );
    let after = (vec![id("4-kept")], vec![id("5-summary"), id("6-summary")]);
    assert_eq!(stored(store, &bank), after);
    assert_eq!(stored(store, &other).0, [format!("{other}:summary")]);

    let asked = [erased.clone(), derived.clone(), kept, "absent".into()];
    let mut seen = store.memtree_erasures(&bank, &asked).unwrap();
    seen.erased_items.sort_unstable();
    let mut expected = [erased, derived];
    expected.sort_unstable();
    assert_eq!(
        (seen.count, seen.erased_items.as_slice()),
        (1, &expected[..])
    );
    assert_eq!(count(store, &other), 0, "another bank keeps its count");

    for row in [&rows[0], &rows[4]] {
        assert!(!store.upsert_memtree_node(row, 0).unwrap(), "{}", row.id);
    }
    let older = [rows[0].clone(), rows[4].clone()];
    assert!(!store.commit_memtree_rows(&bank, &older, 0).unwrap());
    assert_eq!(stored(store, &bank), after, "a refused node stores nothing");
    assert!(store.upsert_memtree_node(&rows[4], 1).unwrap());
    assert_eq!(stored(store, &bank).0, [id("4-kept"), id("5-summary")]);

    let again = spec(&bank, &subject, "again");
    store.erase_subject(&again).unwrap();
    assert!(count(store, &bank) >= 1, "the count never falls");
}

/// The key row of the bank and subject decides before the shared one.
fn check_key_rows(store: &impl SlotStore) {
    let bank = unique("b-keys");
    let [own, shared, revived] = ["own", "shared", "revived"].map(unique);
    let items = [&own, &shared, &revived].map(|subject| seed_hub(store, &bank, subject));
    for subject in [&own, &shared, &revived] {
        store.sql(&format!(
            "DELETE FROM subject_bank_keys WHERE subject_id = '{subject}'"
        ));
    }
    assert_eq!(erased_of(store, &bank, &items), [""; 0]);

    give_own_key(store, &bank, &own);
    shred_own_key(store, &bank, &own);
    shred_shared_key(store, &shared);
    shred_shared_key(store, &revived);
    give_own_key(store, &bank, &revived);

    let mut expected = items[..2].to_vec();
    expected.sort_unstable();
    assert_eq!(erased_of(store, &bank, &items), expected);
}

fn erased_of(store: &impl MemTreeErasureStore, bank: &str, items: &[String]) -> Vec<String> {
    let mut erased = store.memtree_erasures(bank, items).unwrap().erased_items;
    erased.sort_unstable();
    erased
}

#[test]
fn sqlite_an_erasure_clears_the_tree_and_refuses_an_older_one() {
    check_erasure(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_an_erasure_clears_the_tree_and_refuses_an_older_one() {
    let (_guard, store) = pg_store();
    check_erasure(&store);
}

#[test]
fn sqlite_an_item_is_erased_by_the_key_row_that_decides() {
    check_key_rows(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_an_item_is_erased_by_the_key_row_that_decides() {
    let (_guard, store) = pg_store();
    check_key_rows(&store);
}

/// The nodes of `bank`: their id, text, dirty mark and generation.
fn states(store: &impl Store, bank: &str) -> Vec<(String, Option<String>, bool, i64)> {
    let query = MemTreeQuery {
        bank_id: bank.into(),
        ..MemTreeQuery::default()
    };
    let rows = store.query_memtree_nodes(&query).unwrap().into_iter();
    let mut states: Vec<_> = rows
        .map(|row| (row.id, row.summary_gist, row.dirty, row.generation))
        .collect();
    states.sort();
    states
}

/// The statement that takes the setting of the pass back, as an earlier release
/// left the database.
pub(super) const EARLIER: &str =
    "DELETE FROM schema_settings WHERE key = 'earlier_memtree_summaries_cleared_2'";

/// The first open of a database an earlier release wrote clears its summaries and
/// deletes the leaves of erased and absent items, also in a bank without a summary.
/// A later open, and the first ones of a new database, leave the nodes alone.
fn check_first_open<S: SlotStore + MemTreeErasureStore>(open: &dyn Fn() -> S) {
    let text = || Some("a text".to_owned());
    let id = |bank: &str, name: &str| format!("{bank}-{name}");
    let names = ["1-kept", "2-shredded", "3-purged", "4-absent"];
    let store = open();
    for bank in ["a", "b"] {
        let items = names.map(|name| match name {
            "4-absent" => "absent".to_owned(),
            _ => seed_hub(&store, bank, &id(bank, name)),
        });
        shred_own_key(&store, bank, &id(bank, names[1]));
        store.sql(&format!(
            "UPDATE items SET content_ciphertext = '' WHERE id = '{}'",
            items[2]
        ));
        for (name, item) in names.iter().zip(&items) {
            let leaf = node(bank, &id(bank, name), Some(item));
            assert!(store.upsert_memtree_node(&leaf, 0).unwrap());
        }
    }
    let summary = node("a", "a-summary", None);
    assert!(store.upsert_memtree_node(&summary, 0).unwrap());
    let new = ["a", "b"].map(|bank| states(&store, bank));
    assert_eq!(new.each_ref().map(Vec::len), [5, 4]);
    drop(store);

    let store = open();
    assert_eq!(["a", "b"].map(|bank| states(&store, bank)), new);
    assert_eq!(["a", "b"].map(|bank| count(&store, bank)), [0, 0]);
    store.sql(EARLIER);
    // The mark of a release that kept the text of discarded items in summaries.
    store.sql(
        "INSERT INTO schema_settings (key, value, created_at)
         VALUES ('earlier_memtree_summaries_cleared', 'done', '2026-06-01T00:00:00Z')
         ON CONFLICT (key) DO NOTHING",
    );
    drop(store);

    let store = open();
    let kept = |bank| (id(bank, names[0]), text(), false, 1);
    let cleared = ("a-summary".to_owned(), None, true, 2);
    assert_eq!(states(&store, "a"), [kept("a"), cleared]);
    assert_eq!(states(&store, "b"), [kept("b")], "a bank without a summary");
    assert_eq!(["a", "b"].map(|bank| count(&store, bank)), [1, 1]);
    assert!(!store.upsert_memtree_node(&summary, 0).unwrap());
    assert!(store.upsert_memtree_node(&summary, 1).unwrap());
    let rebuilt = states(&store, "a");
    drop(store);

    let store = open();
    assert_eq!(states(&store, "a"), rebuilt);
    assert_eq!(count(&store, "a"), 1, "the pass runs once");
}

#[test]
fn sqlite_the_first_open_after_an_upgrade_clears_the_stored_memtree_once() {
    on_sqlite(|open| check_first_open(open));
}

#[test]
fn postgres_the_first_open_after_an_upgrade_clears_the_stored_memtree_once() {
    let _guard = crate::pg_lock::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let kms = local_kms();
    check_first_open(&|| PostgresStore::open(schema.url(), Arc::clone(&kms)).unwrap());
}

/// The setting is pending while the banks are cleared. A restore that replaces the
/// settings during the pass leaves none, so the next open clears the nodes again.
#[test]
fn postgres_settings_replaced_during_the_pass_make_the_next_open_clear_again() {
    let _guard = crate::pg_lock::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let kms = local_kms();
    let open = || PostgresStore::open(schema.url(), Arc::clone(&kms)).unwrap();
    let setting = |store: &PostgresStore| {
        let query = "SELECT value FROM schema_settings WHERE key = $1";
        store.strings(query, "earlier_memtree_summaries_cleared_2")
    };
    let summary = node("a", "a-summary", None);
    let store = open();
    assert_eq!(setting(&store), ["done"]);
    assert!(store.upsert_memtree_node(&summary, 0).unwrap());
    store.sql(EARLIER);
    store.sql(&format!(
        "CREATE FUNCTION replace_settings() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN {EARLIER} AND value = 'pending'; RETURN NULL; END $$;
         CREATE TRIGGER replace_settings AFTER UPDATE ON memtree_nodes
         FOR EACH STATEMENT EXECUTE FUNCTION replace_settings()"
    ));
    drop(store);

    let store = open();
    assert_eq!(count(&store, "a"), 1);
    assert_eq!(setting(&store), [""; 0]);
    store.sql("DROP TRIGGER replace_settings ON memtree_nodes");
    assert!(store.upsert_memtree_node(&summary, 1).unwrap());
    drop(store);

    let store = open();
    assert_eq!(states(&store, "a"), [("a-summary".into(), None, true, 2)]);
    assert_eq!(setting(&store), ["done"]);
}

/// The write reads the count only after the erasure ended, so it does not store
/// between the clearing and the commit.
#[test]
fn postgres_a_node_write_waits_for_an_erasure_of_its_bank() {
    let (_guard, store) = pg_store();
    let bank = unique("b-wait");
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder = session_of(&mut tx);
    lock_unit_writes(&mut tx, &BTreeSet::from([bank.as_str()])).unwrap();
    super::purge_postgres(&mut tx, &bank, &[]).unwrap();
    std::thread::scope(|scope| {
        let write = scope.spawn(|| store.upsert_memtree_node(&node(&bank, &bank, None), 0));
        let waited = is_waited_for(holder, || write.is_finished());
        tx.commit().unwrap();
        assert!(!write.join().unwrap().unwrap(), "the erasure came first");
        assert!(waited, "the write did not wait for the erasure");
    });
    assert_eq!(stored(&store, &bank), (vec![], vec![]));
}
