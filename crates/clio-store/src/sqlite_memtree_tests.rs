// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the MemTree node persistence tests on SQLite.
//!
//! ## Owns
//! - The SQLite round trip of memtree node upsert / get / query
//! - Missing-bank and filter-miss error-arm coverage for MemTree CRUD
//! - The creation time a re-persisted node keeps from its first write
//! - The read of every node of a bank, past the limit of a query
//!
//! ## Does not own
//! - MemTree engine or attach logic (lives in `clio-write`)
//! - Store schema reshape logic
//! - PostgreSQL node persistence (`postgres_memtree_tests`)
//!
//! ## Boundary
//!
//! Changes to MemTree persistence scenarios should normally require changes here.
//! Changes to MemTree engine behavior should not require changes here.
//!
//! Keep this module focused on SQLite MemTree persistence coverage.

use crate::dek::LocalDevKms;
use crate::memtree_erasures::MemTreeErasureStore;
use crate::memtree_model::{MemTreeNodeRecord, MemTreeQuery};
use crate::sqlite::SqliteStore;
use crate::store::Store;
use std::sync::Arc;

fn sample_node(bank: &str, id: &str) -> MemTreeNodeRecord {
    MemTreeNodeRecord {
        id: id.into(),
        bank_id: bank.into(),
        parent_id: None,
        item_id: Some("item-1".into()),
        depth: 0,
        interval_start: "100".into(),
        interval_end: "100".into(),
        child_ids: vec![],
        summary_gist: Some("g".into()),
        dirty: true,
        generation: 1,
        refreshing: false,
        task_id: None,
        last_error: None,
        created_at: "100".into(),
        updated_at: "100".into(),
    }
}

#[test]
fn sqlite_memtree_upsert_get_query() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    let node = sample_node("bank-a", "n1");
    store.upsert_memtree_node(&node, 0).unwrap();
    let got = store.get_memtree_node("bank-a", "n1").unwrap().unwrap();
    assert_eq!(got.summary_gist.as_deref(), Some("g"));
    assert!(store.get_memtree_node("bank-b", "n1").unwrap().is_none());
    let q = store
        .query_memtree_nodes(&MemTreeQuery {
            bank_id: "bank-a".into(),
            time_start: Some("050".into()),
            time_end: Some("150".into()),
            depth: Some(0),
            task_id: None,
            limit: Some(10),
        })
        .unwrap();
    assert_eq!(q.len(), 1);
    let err = store
        .upsert_memtree_node(&sample_node("", "x"), 0)
        .unwrap_err();
    assert_eq!(err.code, clio_types::ErrorCode::MissingBank);
    let err = store
        .query_memtree_nodes(&MemTreeQuery {
            bank_id: String::new(),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err.code, clio_types::ErrorCode::MissingBank);
    // Filter miss paths
    let miss = store
        .query_memtree_nodes(&MemTreeQuery {
            bank_id: "bank-a".into(),
            time_start: Some("200".into()),
            time_end: Some("300".into()),
            depth: Some(9),
            task_id: Some("t".into()),
            limit: Some(1),
        })
        .unwrap();
    assert!(miss.is_empty(), "{miss:?}");
    let no_children = crate::sqlite_memtree::decode_children_for_test("[]").unwrap();
    assert!(no_children.is_empty(), "{no_children:?}");
    assert!(crate::sqlite_memtree::decode_children_for_test("not-json").is_err());
    store
        .test_execute("UPDATE memtree_nodes SET child_ids_json = 'not-json' WHERE id = 'n1'")
        .unwrap();
    assert!(store.get_memtree_node("bank-a", "n1").is_err());
}

#[test]
fn a_re_persisted_node_keeps_its_first_created_at() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    let mut node = sample_node("bank-a", "n1");
    node.created_at = "2026-06-01T00:00:00Z".into();
    node.updated_at = "2026-06-01T00:00:00Z".into();
    store.upsert_memtree_node(&node, 0).unwrap();

    // A later write carries its own stamps and a recomputed gist, which is what
    // a refresh wave sends for a row that already exists.
    node.summary_gist = Some("refreshed".into());
    node.created_at = "2026-06-02T00:00:00Z".into();
    node.updated_at = "2026-06-02T00:00:00Z".into();
    store.upsert_memtree_node(&node, 0).unwrap();

    let stored = store.get_memtree_node("bank-a", "n1").unwrap().unwrap();
    assert_eq!(
        stored.created_at, "2026-06-01T00:00:00Z",
        "the first creation time survives the later write"
    );
    assert_eq!(stored.updated_at, "2026-06-02T00:00:00Z");
    assert_eq!(
        stored.summary_gist.as_deref(),
        Some("refreshed"),
        "the later write still replaces the gist"
    );
}

#[test]
fn every_node_of_a_bank_is_read() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    // One more than a query hands out.
    let nodes: Vec<_> = (0..1001)
        .map(|n| sample_node("bank-a", &format!("n{n}")))
        .collect();
    assert!(store.commit_memtree_rows("bank-a", &nodes, 0, &[]).unwrap());
    store
        .upsert_memtree_node(&sample_node("bank-b", "other"), 0)
        .unwrap();

    let (count, rows) = store.memtree_rows("bank-a").unwrap();

    assert_eq!((count, rows.len()), (1, 1001));
    assert!(rows.iter().all(|row| row.bank_id == "bank-a"));
}
