// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the upgrade of a released database to the
//! task origin columns, on SQLite and PostgreSQL.
//!
//! ## Owns
//! - Every task and failure record of a released database reads after its first
//!   open, and a version written then keeps both origin fields
//!
//! ## Does not own
//! - The released schema statements (`shared_slot_test_support`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use std::sync::Arc;

use clio_types::{EpisodicType, TaskRecord};
use serde_json::{Value, json};

use crate::dek::{DekProvider, LocalDevKms};
use crate::shared_slot_test_support::{RELEASED_SCHEMA, on_shared_slot};
use crate::sqlite::sqlite_history_tests::{failure_draft, item, task_draft};
use crate::{HistoryStore, PostgresStore, ScopedSchema, SqliteStore, lock_pg_test};

const BANK: &str = "released-bank";

/// One task version and one failure record, sealed under the shared key slot, as
/// a release wrote them.
fn seed(store: &dyn HistoryStore) {
    let carrier = item("task-carrier", BANK, EpisodicType::Task, false);
    store
        .commit_task_upsert(&carrier, &task_draft(BANK, "task-carrier"), "agent")
        .expect("task");
    let carrier = item("failure-carrier", BANK, EpisodicType::Failure, true);
    store
        .commit_failure_record(
            &carrier,
            &failure_draft(BANK, "failure-carrier", 1),
            "agent",
        )
        .expect("failure");
}

/// The upgraded store keeps both records, and takes a version with both fields.
fn check(store: &dyn HistoryStore) {
    let tasks = store.list_tasks(BANK, 10).expect("tasks");
    let tasks = serde_json::to_value(tasks).expect("tasks");
    assert_eq!(tasks.as_array().map(Vec::len), Some(1), "{tasks}");
    assert_eq!(tasks[0]["definition"], "fix the flaky login test");
    assert_eq!(tasks[0]["steps"], json!(["run tests"]));
    assert_eq!(tasks[0].get("assistant"), Some(&Value::Null), "{tasks}");
    assert_eq!(tasks[0].get("source_memory_id"), Some(&Value::Null));
    let failures = store.list_failures(BANK, 10).expect("failures");
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].lesson, "read the fixture");

    let mut next = serde_json::to_value(task_draft(BANK, "next-carrier")).expect("draft");
    next["id"] = "next-version".into();
    next["assistant"] = "writer".into();
    next["source_memory_id"] = "task-carrier".into();
    let next: TaskRecord = serde_json::from_value(next).expect("draft");
    let carrier = item("next-carrier", BANK, EpisodicType::Task, false);
    store
        .commit_task_upsert(&carrier, &next, "agent")
        .expect("next version");
    let latest = store.get_task(BANK, "task-a").expect("read");
    let latest = serde_json::to_value(latest).expect("task");
    assert_eq!(latest["version"], 2, "{latest}");
    assert_eq!(latest["assistant"], "writer");
    assert_eq!(latest["source_memory_id"], "task-carrier");
}

#[test]
fn sqlite_a_released_database_gains_the_task_origin_columns() {
    let dir = crate::test_unique::scratch_dir("clio-task-origin-upgrade");
    let path = dir.join("store.db");
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = SqliteStore::open(&path, Arc::clone(&kms)).expect("open");
    store
        .test_execute(&on_shared_slot(&[BANK], "subject-1"))
        .expect("shared slot");
    seed(&store);
    store.test_execute(RELEASED_SCHEMA).expect("released");
    drop(store);
    check(&SqliteStore::open(&path, kms).expect("upgrade on open"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn postgres_a_released_database_gains_the_task_origin_columns() {
    let Some(url) = crate::pg_skip::pg_url_or_skip("the task origin upgrade test") else {
        return;
    };
    let _guard = lock_pg_test();
    // Release 0.4.1 marked its schema setup 5; the last setup before these
    // columns was marked 7.
    for marked in ["5", "7"] {
        let schema = ScopedSchema::new(&url);
        let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
        let open = || PostgresStore::open(schema.url(), Arc::clone(&kms)).expect("open");
        let store = open();
        schema
            .execute(&on_shared_slot(&[BANK], "subject-1"))
            .expect("shared slot");
        seed(&store);
        drop(store);
        schema.execute(RELEASED_SCHEMA).expect("released");
        schema
            .execute(&format!(
                "INSERT INTO schema_settings (key, value, created_at, updated_at)
                 VALUES ('postgres_bootstrap_version', '{marked}', 't0', 't0')"
            ))
            .expect("released marker");
        check(&open());
    }
}
