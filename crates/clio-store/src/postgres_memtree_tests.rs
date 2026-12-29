// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of Postgres MemTree node CRUD.
//!
//! ## Owns
//! - The Postgres round trip of a node, its bank scope, and its filters
//! - The refusal of a node or a query without a bank
//!
//! ## Does not own
//! - SQLite node persistence (`sqlite_memtree_tests`)
//!
//! ## Boundary
//!
//! Changes to Postgres MemTree SQL should normally require changes here.
//! Changes to SQLite MemTree SQL should not require changes here.
//!
//! Test-only. Never compiled into production builds.

use super::decode_children;
use crate::memtree_erasures::MemTreeErasureStore;
use crate::memtree_model::{MemTreeNodeRecord, MemTreeQuery};
use crate::store::Store;
use crate::test_unique::unique;

/// Runs in a schema of its own, so the tables it reads are the ones its open made.
#[test]
fn postgres_memtree_parity() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let scoped = crate::pg_scoped_schema::ScopedSchema::new(&url);
    let store = scoped.open();
    let id = unique("mt");
    let node = MemTreeNodeRecord {
        id: id.clone(),
        bank_id: "bank-pg".into(),
        parent_id: None,
        item_id: Some(format!("item-{id}")),
        depth: 0,
        interval_start: "100".into(),
        interval_end: "100".into(),
        child_ids: vec!["c1".into()],
        summary_gist: Some("g".into()),
        dirty: true,
        generation: 1,
        refreshing: false,
        task_id: Some("task-1".into()),
        last_error: None,
        created_at: "100".into(),
        updated_at: "100".into(),
    };
    store.upsert_memtree_node(&node, 0).unwrap();
    let got = store.get_memtree_node("bank-pg", &id).unwrap().unwrap();
    assert_eq!(got.id, id);
    assert_eq!(got.child_ids, vec!["c1".to_string()]);
    assert!(store.get_memtree_node("other", &id).unwrap().is_none());
    let q = store
        .query_memtree_nodes(&MemTreeQuery {
            bank_id: "bank-pg".into(),
            time_start: Some("050".into()),
            time_end: Some("150".into()),
            depth: Some(0),
            task_id: Some("task-1".into()),
            limit: Some(5),
        })
        .unwrap();
    assert!(q.iter().any(|n| n.id == id));
    let (_, rows) = store.memtree_rows("bank-pg").unwrap();
    assert_eq!(rows.iter().map(|n| &n.id).collect::<Vec<_>>(), [&id]);
    let no_bank = MemTreeNodeRecord {
        bank_id: String::new(),
        ..node
    };
    let err = store.upsert_memtree_node(&no_bank, 0).unwrap_err();
    assert_eq!(err.code, clio_types::ErrorCode::MissingBank);
    let err = store
        .query_memtree_nodes(&MemTreeQuery {
            bank_id: String::new(),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err.code, clio_types::ErrorCode::MissingBank);
    assert!(
        decode_children("[\"a\"]")
            .unwrap()
            .contains(&"a".to_string())
    );
    assert!(decode_children("{").is_err());
}
