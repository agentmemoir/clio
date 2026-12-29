// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving how a change of a tree is stored and a
//! bank is read back, on SQLite and Postgres.
//!
//! ## Owns
//! - The count a commit compares and raises, and that it stores all its nodes or
//!   none
//! - The sealed form of the gists a commit stores, opened again by a read
//! - A commit that waits for another one of its bank
//!
//! ## Does not own
//! - What an erasure does to the count and the rows (`memtree_erasures_tests`)
//!
//! ## Boundary
//!
//! A new rule for storing a change of a tree should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::erase_test_support::local_kms;
use crate::memtree_erasures::{MemTreeErasureStore, RAISE, count_key};
use crate::memtree_model::MemTreeNodeRecord;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::SlotStore;
use crate::test_unique::unique;
use clio_types::ErrorCode;

fn node(bank: &str, id: &str) -> MemTreeNodeRecord {
    MemTreeNodeRecord {
        id: format!("{bank}:{id}"),
        bank_id: bank.into(),
        parent_id: None,
        item_id: None,
        depth: 1,
        interval_start: "100".into(),
        interval_end: "100".into(),
        child_ids: vec![],
        summary_gist: Some("a text".into()),
        dirty: false,
        generation: 1,
        refreshing: false,
        task_id: None,
        last_error: None,
        created_at: "100".into(),
        updated_at: "100".into(),
    }
}

/// The count of `bank`, and the ids and texts of its nodes.
fn read(store: &impl MemTreeErasureStore, bank: &str) -> (i64, Vec<(String, Option<String>)>) {
    let (count, rows) = store.memtree_rows(bank).unwrap();
    let mut rows: Vec<_> = rows.into_iter().map(|n| (n.id, n.summary_gist)).collect();
    rows.sort();
    (count, rows)
}

fn check_commit(store: &(impl SlotStore + MemTreeErasureStore)) {
    let bank = unique("b-commit");
    let nodes = [node(&bank, "a"), node(&bank, "b")];
    let commit = |seen| store.commit_memtree_rows(&bank, &nodes, seen).unwrap();
    assert_eq!(read(store, &bank), (0, vec![]));

    assert!(!commit(1), "the bank records another count");
    assert_eq!(read(store, &bank), (0, vec![]));

    assert!(commit(0));
    let stored = |id: &str| (format!("{bank}:{id}"), Some("a text".to_owned()));
    let both = (1, vec![stored("a"), stored("b")]);
    assert_eq!(read(store, &bank), both);
    let raw = store.strings(
        "SELECT summary_gist FROM memtree_nodes WHERE bank_id = $1",
        &bank,
    );
    assert_eq!(raw.len(), 2);
    assert!(raw.iter().all(|gist| !gist.contains("a text")), "{raw:?}");

    let foreign = node(&unique("b-foreign"), "d");
    let error = store
        .commit_memtree_rows(&bank, &[node(&bank, "c"), foreign], 1)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(
        read(store, &bank),
        both,
        "the first node is not stored either"
    );
}

#[test]
fn sqlite_a_commit_stores_all_nodes_at_the_count_it_names() {
    check_commit(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_a_commit_stores_all_nodes_at_the_count_it_names() {
    let (_guard, store) = pg_store();
    check_commit(&store);
}

#[test]
fn postgres_a_commit_waits_for_another_one_of_its_bank() {
    let (_guard, store) = pg_store();
    let bank = unique("b-commit-wait");
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder = session_of(&mut tx);
    tx.execute(RAISE, &[&count_key(&bank)]).unwrap();
    std::thread::scope(|scope| {
        let commit = scope.spawn(|| store.commit_memtree_rows(&bank, &[node(&bank, "a")], 0));
        let waited = is_waited_for(holder, || commit.is_finished());
        tx.commit().unwrap();
        assert!(
            !commit.join().unwrap().unwrap(),
            "the other change came first"
        );
        assert!(waited, "the commit did not wait for the other change");
    });
    assert_eq!(read(&store, &bank), (1, vec![]));
}
