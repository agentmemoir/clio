// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which items may get a missing leaf, on
//! SQLite and Postgres.
//!
//! ## Owns
//! - A discarded item, an older revision built from one, and the current one
//! - A commit that refuses such a leaf, also while the discard is not committed
//!
//! ## Does not own
//! - When a tree looks for missing leaves (`clio-write`)
//!
//! ## Boundary
//!
//! A new reason for an item to get no leaf should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::audit_model::CorrectionSpec;
use crate::erase_test_support::{link_hub, local_kms, seed_hub};
use crate::memtree_erasures::MemTreeErasureStore;
use crate::memtree_model::MemTreeNodeRecord;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::LATER;
use crate::test_unique::unique;

/// Close `prior` with a new revision that has its content, and give its id.
fn revise(store: &dyn Store, bank: &str, prior: &str) -> String {
    let mut new_item = store.get_memory_item(bank, prior).unwrap().unwrap();
    new_item.id = unique("item-revision");
    let id = new_item.id.clone();
    let spec = CorrectionSpec {
        bank_id: bank.to_owned(),
        prior_item_id: prior.to_owned(),
        new_item,
        reason: "wording".to_owned(),
        actor: "tester".to_owned(),
        timestamp: LATER.to_owned(),
    };
    store.correct_item(&spec).unwrap();
    id
}

fn discard(store: &dyn Store, bank: &str, id: &str) {
    store
        .discard_item(bank, id, "wrong", LATER, "agent")
        .unwrap();
}

fn leaf(bank: &str, item: &str) -> MemTreeNodeRecord {
    MemTreeNodeRecord {
        id: format!("leaf-{item}"),
        bank_id: bank.to_owned(),
        parent_id: None,
        item_id: Some(item.to_owned()),
        depth: 0,
        interval_start: LATER.to_owned(),
        interval_end: LATER.to_owned(),
        child_ids: Vec::new(),
        summary_gist: None,
        dirty: false,
        generation: 1,
        refreshing: false,
        task_id: None,
        last_error: None,
        created_at: LATER.to_owned(),
        updated_at: LATER.to_owned(),
    }
}

fn check_eligibility(store: &impl Store) {
    let bank = unique("b-eligible");
    let seed = || seed_hub(store, &bank, &unique("s-item"));
    let (source, older, kept, gone) = (seed(), seed(), seed(), seed());
    link_hub(store, &bank, &older, &source);
    let current = revise(store, &bank, &older);
    let found = || {
        let mut found = store.memtree_unplaced(&bank, "", 100).unwrap();
        found.sort();
        found
    };
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    let all = [&source, &older, &kept, &gone, &current].map(Clone::clone);
    assert_eq!(found(), sorted(all.to_vec()));

    discard(store, &bank, &source);
    discard(store, &bank, &gone);

    let left = [&kept, &current].map(Clone::clone);
    assert_eq!(
        found(),
        sorted(left.to_vec()),
        "the older revision quotes it"
    );
    let asked = [&kept, &gone, &older, &current].map(Clone::clone);
    let refused = store.memtree_ineligible(&bank, &asked).unwrap();
    assert_eq!(refused, [gone.clone(), older.clone()]);

    for refused in [&gone, &older] {
        let nodes = [leaf(&bank, refused)];
        let backfilled = std::slice::from_ref(refused);
        let stored = store.commit_memtree_rows(&bank, &nodes, 0, backfilled);
        assert!(!stored.unwrap(), "{refused}");
    }
    assert_eq!(store.memtree_rows(&bank).unwrap().1.len(), 0);
    let nodes = [leaf(&bank, &kept)];
    let backfilled = std::slice::from_ref(&kept);
    assert!(
        store
            .commit_memtree_rows(&bank, &nodes, 0, backfilled)
            .unwrap()
    );
}

#[test]
fn a_discarded_item_and_an_older_revision_of_it_get_no_leaf_on_sqlite() {
    check_eligibility(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn a_discarded_item_and_an_older_revision_of_it_get_no_leaf_on_postgres() {
    let (_guard, store) = pg_store();
    check_eligibility(&store);
}

/// A discard that has changed its row and not committed yet makes the commit of
/// that item's leaf wait, and then refuse it.
#[test]
fn a_commit_waits_for_a_discard_of_its_item_on_postgres() {
    let (_guard, store) = pg_store();
    let bank = unique("b-discarding");
    let item = seed_hub(&store, &bank, &unique("s-item"));
    let mut discarding = connect();
    let mut held = discarding.transaction().unwrap();
    let session = session_of(&mut held);
    held.execute(
        "UPDATE items SET discarded_at = $1 WHERE id = $2",
        &[&LATER, &item],
    )
    .unwrap();

    std::thread::scope(|scope| {
        let commit = scope.spawn(|| {
            let nodes = [leaf(&bank, &item)];
            store.commit_memtree_rows(&bank, &nodes, 0, std::slice::from_ref(&item))
        });
        assert!(is_waited_for(session, || commit.is_finished()));
        held.commit().unwrap();
        assert!(!commit.join().unwrap().unwrap());
    });
}
