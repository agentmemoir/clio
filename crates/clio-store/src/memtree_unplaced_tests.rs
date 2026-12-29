// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which items may get a missing leaf, on
//! SQLite and Postgres.
//!
//! ## Owns
//! - A discarded item, both revisions of an item built from one, and a correction
//!   of one
//! - A discard raising the count a commit of leaves is checked against, also
//!   while a commit or the discard is in progress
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
use crate::memtree_erasures::count_key;
use crate::memtree_model::MemTreeNodeRecord;
use crate::postgres::PostgresStore;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::LATER;
use crate::test_unique::unique;
use std::sync::Arc;
use std::time::Duration;

/// Close `prior` with a new revision that has its content, and give its id.
pub(crate) fn revise(store: &dyn Store, bank: &str, prior: &str) -> String {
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

pub(crate) fn discard(store: &dyn Store, bank: &str, id: &str) {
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

/// The count a tree read now would store its changes against.
fn count(store: &dyn Store, bank: &str) -> i64 {
    store.memtree_erasures(bank, &[]).unwrap().count
}

/// Store a leaf of `item` checked against `seen`.
fn store_leaf(store: &dyn Store, bank: &str, item: &str, seen: i64) -> bool {
    let nodes = [leaf(bank, item)];
    store.commit_memtree_rows(bank, &nodes, seen).unwrap()
}

fn check_eligibility(store: &impl Store) {
    let bank = unique("b-eligible");
    let seed = || seed_hub(store, &bank, &unique("s-item"));
    let (source, older, kept, gone) = (seed(), seed(), seed(), seed());
    link_hub(store, &bank, &older, &source);
    let current = revise(store, &bank, &older);
    let fixed = revise(store, &bank, &gone);
    let found = || {
        let mut found = store.memtree_unplaced(&bank, "", 100).unwrap();
        found.sort();
        found
    };
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    let all = [&source, &older, &kept, &gone, &current, &fixed].map(Clone::clone);
    assert_eq!(found(), sorted(all.to_vec()));

    // A source of the older revision is discarded after the search named it.
    let old_count = count(store, &bank);
    discard(store, &bank, &source);
    assert!(
        !store_leaf(store, &bank, &older, old_count),
        "quotes the source"
    );
    let old_count = count(store, &bank);
    discard(store, &bank, &gone);
    assert!(
        !store_leaf(store, &bank, &gone, old_count),
        "discarded itself"
    );
    assert_eq!(store.memtree_rows(&bank).unwrap().1.len(), 0);

    let left = [&kept, &fixed].map(Clone::clone);
    assert_eq!(
        found(),
        sorted(left.to_vec()),
        "both revisions quote the source, and a correction replaces its text"
    );
    assert!(store_leaf(store, &bank, &kept, count(store, &bank)));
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

/// A commit and a discard of a source of what it stores, each on a connection of
/// its own, while another session holds the row of the bank's count.
struct Race {
    _guard: crate::PgTestGuard,
    committing: PostgresStore,
    discarding: PostgresStore,
    bank: String,
    source: String,
    older: String,
}

impl Race {
    fn new() -> Self {
        let guard = crate::lock_pg_test();
        let url = crate::db_url::postgres_url_from_env();
        let kms = local_kms();
        let committing = PostgresStore::open(url.as_str(), Arc::clone(&kms)).unwrap();
        let discarding = PostgresStore::open(url.as_str(), kms).unwrap();
        let bank = unique("b-discarding");
        let seed = || seed_hub(&committing, &bank, &unique("s-item"));
        let (source, older, kept) = (seed(), seed(), seed());
        link_hub(&committing, &bank, &older, &source);
        revise(&committing, &bank, &older);
        // The first stored change makes the row of the count.
        assert!(store_leaf(&committing, &bank, &kept, 0));
        Self {
            _guard: guard,
            committing,
            discarding,
            bank,
            source,
            older,
        }
    }

    /// Run `test` with the row of the bank's count held. It gets the holder's
    /// session, and releases the row by calling what it is given.
    fn held(&self, test: impl FnOnce(i32, Box<dyn FnOnce() + '_>)) {
        let mut other = connect();
        let mut held = other.transaction().unwrap();
        let session = session_of(&mut held);
        held.query_one(HOLD, &[&count_key(&self.bank)]).unwrap();
        test(session, Box::new(move || held.rollback().unwrap()));
    }
}

const HOLD: &str = "SELECT value FROM schema_settings WHERE key = $1 FOR UPDATE";

/// A commit that is deciding is not passed by: the discard returns after it.
#[test]
fn a_discard_of_a_source_returns_after_a_commit_in_progress_on_postgres() {
    let race = Race::new();
    let seen = count(&race.committing, &race.bank);
    race.held(|session, release| {
        std::thread::scope(|scope| {
            let commit =
                scope.spawn(|| store_leaf(&race.committing, &race.bank, &race.older, seen));
            assert!(is_waited_for(session, || commit.is_finished()));
            let source = scope.spawn(|| discard(&race.discarding, &race.bank, &race.source));
            // Long enough for a discard that nothing holds back.
            std::thread::sleep(Duration::from_millis(500));
            let passed = source.is_finished();
            release();
            source.join().unwrap();
            assert!(commit.join().unwrap(), "the commit came first");
            assert!(
                !passed,
                "the discard returned while the commit was deciding"
            );
        });
    });
}

/// A discard that has not committed yet makes a commit wait, and then refuse the
/// older revision built from the discarded item.
#[test]
fn a_commit_waits_for_a_discard_of_a_source_in_progress_on_postgres() {
    let race = Race::new();
    let seen = count(&race.committing, &race.bank);
    race.held(|session, release| {
        std::thread::scope(|scope| {
            let source = scope.spawn(|| discard(&race.discarding, &race.bank, &race.source));
            assert!(
                is_waited_for(session, || source.is_finished()),
                "the discard does not raise the count"
            );
            let commit =
                scope.spawn(|| store_leaf(&race.committing, &race.bank, &race.older, seen));
            release();
            source.join().unwrap();
            assert!(!commit.join().unwrap());
        });
    });
}
