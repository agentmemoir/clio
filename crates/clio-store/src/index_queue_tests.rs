// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the dual-backend contract tests for the
//! version of an index queue row.
//!
//! ## Owns
//! - Re-enqueue, stale finish and stale fail on SQLite and Postgres
//!
//! ## Does not own
//! - The wider index contract suite (`index_store_tests`)
//! - Backend-specific SQL (`sqlite_index_queue` / `postgres_index`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on queue row versions.

use super::IndexStore;
use crate::dek::LocalDevKms;
use crate::migrate::IntoAmError;
use crate::model::IndexJob;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::test_unique::unique;
use std::sync::Arc;

fn job(store: &dyn IndexStore, bank: &str, id: &str) -> IndexJob {
    let job = store.pending_index_job(bank, id, None, u32::MAX).unwrap();
    job.expect("queued job")
}

/// `sql` runs one statement on the store, to set a row's times.
fn run_queue_version_suite(store: &dyn IndexStore, sql: &dyn Fn(&str)) {
    let bank = unique("queue-bank");
    let (first, second) = (unique("first"), unique("second"));
    assert!(store.enqueue_index_job(&bank, &first).unwrap());
    assert!(store.enqueue_index_job(&bank, &second).unwrap());
    // The first row was last written at a time no clock here reaches, so the
    // enqueue below cannot get a larger version from the clock.
    sql(&format!(
        "UPDATE index_pending SET queued_at = '1', updated_at = '9999999999998'
         WHERE item_id = '{first}'"
    ));
    let old = job(store, &bank, &first);

    // A failure is charged to the content it read, and it moves the version.
    assert!(store.fail_index_job(&old, "provider down").unwrap());
    let failed = job(store, &bank, &first);
    assert_eq!((failed.attempts, &*failed.version), (1, "9999999999999"));

    // Newer content: same row, same place, larger version, no failed attempts.
    assert!(!store.enqueue_index_job(&bank, &first).unwrap());
    let newer = job(store, &bank, &first);
    assert_eq!(newer.version, "10000000000000");
    assert_eq!((newer.attempts, &newer.last_error), (0, &None));
    let order: Vec<String> = store
        .pending_index_jobs(1_000_000, Some("0"), u32::MAX)
        .unwrap()
        .into_iter()
        .filter(|j| j.bank_id == bank)
        .map(|j| j.item_id)
        .collect();
    assert_eq!(order, [first.clone(), second.clone()]);

    // A pass that read the old content changes nothing.
    store.finish_index_job(&failed).unwrap();
    assert!(!store.fail_index_job(&failed, "provider down").unwrap());
    assert_eq!(job(store, &bank, &first), newer);

    // A pass that read the newer content empties the queue.
    store.finish_index_job(&newer).unwrap();
    store.finish_index_job(&job(store, &bank, &second)).unwrap();
    for id in [&first, &second] {
        let left = store.pending_index_job(&bank, id, None, u32::MAX).unwrap();
        assert_eq!(left, None);
    }
    assert!(!store.fail_index_job(&newer, "provider down").unwrap());
}

#[test]
fn sqlite_queue_version_contract() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    run_queue_version_suite(&store, &|sql| {
        store
            .with_conn(|conn| conn.execute_batch(sql).am("set times"))
            .unwrap();
    });
}

#[test]
fn postgres_queue_version_contract() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), Arc::new(LocalDevKms::new())).unwrap();
    run_queue_version_suite(&store, &|sql| {
        store
            .with_client(|client| client.batch_execute(sql).am("set times"))
            .unwrap();
    });
}
