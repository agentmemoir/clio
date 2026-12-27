// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that a stored NULL in a required column is reported.
//!
//! ## Owns
//! - Coverage for the rows of a converged placeholder table, whose columns are
//!   all nullable
//!
//! ## Does not own
//! - The convergence itself (the `*_converge` test modules)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::copy_inventory::CopyInventoryStore;
use crate::durable_requests::DurableRequestStore;
use crate::local_events::LocalEventStore;
use crate::pg_scoped_schema::ScopedSchema;
use clio_types::ErrorCode;

/// A placeholder table converges to nullable columns, so a row written from
/// outside can lack any of them. Every read reports it, and the store keeps
/// working.
#[test]
fn postgres_a_converged_row_with_a_null_is_reported_and_the_store_keeps_working() {
    let _guard = crate::lock_pg_test();
    let scoped = ScopedSchema::new(&crate::db_url::postgres_url_from_env());
    let store = scoped.open();
    for table in ["copy_inventory", "durable_requests", "local_events"] {
        scoped
            .execute(&format!(
                "DROP TABLE {table}; CREATE TABLE {table} (id text PRIMARY KEY)"
            ))
            .expect("the placeholder shape");
    }
    // The first read of each converges its table.
    assert!(
        CopyInventoryStore::load(&store, "c")
            .expect("converge copies")
            .is_none()
    );
    assert!(
        DurableRequestStore::load(&store, "r")
            .expect("converge requests")
            .is_none()
    );
    crate::local_events_converge::converge_pg(
        &mut crate::pg_tls::connect(scoped.url()).expect("connect"),
    )
    .expect("converge events");
    scoped
        .execute(
            "INSERT INTO copy_inventory (copy_id) VALUES ('c');
             INSERT INTO durable_requests (request_id) VALUES ('r');
             INSERT INTO local_events (seq) VALUES (1)",
        )
        .expect("rows that lack values");
    let results = [
        ("copy", CopyInventoryStore::load(&store, "c").map(drop)),
        ("copies", CopyInventoryStore::load_all(&store).map(drop)),
        ("open gaps", store.open_gap_rows().map(drop)),
        ("request", DurableRequestStore::load(&store, "r").map(drop)),
        ("requests", DurableRequestStore::load_all(&store).map(drop)),
        ("events", store.list_events().map(drop)),
        ("pending", {
            scoped
                .execute("UPDATE local_events SET outcome_state = 'pending'")
                .expect("pending");
            store.pending_actions().map(drop)
        }),
    ];
    for (call, result) in results {
        let err = result.expect_err(call);
        assert_eq!(
            err.code,
            ErrorCode::ConfigCorrupt,
            "{call}: {}",
            err.message
        );
    }
    scoped.execute("DELETE FROM local_events").expect("repair");
    let events = store.list_events().expect("the next call");
    assert_eq!(events.len(), 0);
}
