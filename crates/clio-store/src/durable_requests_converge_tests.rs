// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the upgrade of the `durable_requests` table a release
//! created, and that the release's write still works on the upgraded table.
//!
//! ## Owns
//! - The released table shape and conditional write, on both backends
//!
//! ## Does not own
//! - The placeholder-table repair (`durable_requests_tests`,
//!   `durable_requests_pg_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::durable_requests::{DurableRequestRow, DurableRequestStore};
use crate::erase_test_support::local_kms;
use crate::migrate::IntoAmError;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;

/// The table release 0.4.1 creates, holding one open request.
const RELEASED_TABLE: &str = "
    CREATE TABLE durable_requests (
        request_id text PRIMARY KEY, kind text NOT NULL, state text NOT NULL,
        scope text NOT NULL, deadline text, record text NOT NULL
    );
    INSERT INTO durable_requests VALUES ('req-1', 'erasure', 'received', 'bank', NULL, '{}');";

/// The write of release 0.4.1: it names its own columns only.
const RELEASED_WRITE: &str = "
    UPDATE durable_requests SET state = 'final', deadline = NULL, record = '{\"done\":true}'
    WHERE request_id = 'req-1' AND record = '{}'";

fn released_row() -> DurableRequestRow {
    DurableRequestRow {
        request_id: "req-1".to_owned(),
        kind: "erasure".to_owned(),
        state: "received".to_owned(),
        scope: "bank".to_owned(),
        deadline: None,
        record: "{}".to_owned(),
        opened_at: None,
        finished_at: None,
    }
}

/// The upgraded table keeps the released row, takes the times, and keeps them
/// through a released write.
fn assert_upgrade(store: &dyn DurableRequestStore, released_write: impl FnOnce() -> u64) {
    let released = released_row();
    assert_eq!(store.load("req-1").expect("load"), Some(released.clone()));
    let mut timed = released.clone();
    timed.opened_at = Some("2026-01-01T00:00:00Z".to_owned());
    timed.finished_at = Some("2026-01-02T00:00:00Z".to_owned());
    assert!(
        store
            .compare_and_save(Some(&released), &timed)
            .expect("save the times")
    );
    assert_eq!(released_write(), 1, "the released write finds its row");
    let mut expected = timed;
    expected.state = "final".to_owned();
    expected.record = r#"{"done":true}"#.to_owned();
    assert_eq!(store.load("req-1").expect("load"), Some(expected));
}

#[test]
fn a_released_table_gains_the_times_and_takes_released_writes() {
    let store = SqliteStore::open_in_memory(local_kms()).expect("in-memory sqlite opens");
    store
        .with_conn(|conn| {
            conn.execute_batch(&format!("DROP TABLE durable_requests; {RELEASED_TABLE}"))
                .am("released table")
        })
        .expect("the released shape");
    assert_upgrade(&store, || {
        store
            .with_conn(|conn| conn.execute(RELEASED_WRITE, []).am("released write"))
            .expect("released write") as u64
    });
}

#[test]
fn postgres_a_released_table_gains_the_times_and_takes_released_writes() {
    let _shared = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    if let Err(err) = crate::pg_tls::connect(&url) {
        crate::pg_skip::unreachable_pg_or_skip("postgres durable request upgrade", &err);
        return;
    }
    let source = ScopedSchema::new(&url);
    source.execute(RELEASED_TABLE).expect("the released shape");
    let store = PostgresStore::open(source.url(), local_kms()).expect("open a released store");
    assert_upgrade(&store, || {
        store
            .with_client(|client| client.execute(RELEASED_WRITE, &[]).am("released write"))
            .expect("released write")
    });
}
