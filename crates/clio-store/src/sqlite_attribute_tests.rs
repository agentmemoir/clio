// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for tests of continuous attributes on SQLite.
//!
//! ## Owns
//! - declare, read, observe, and series round trip
//! - a declaration that commits while another one is being written
//!
//! ## Does not own
//! - Postgres behavior (see `postgres_attribute_tests`)
//! - formula math (unit-covered in `clio-types`)
//!
//! ## Boundary
//!
//! Changes to SQLite continuous expectations should normally update tests here.

use crate::continuous::ContinuousStore;
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::on_sqlite;
use clio_types::{AttributeSchema, ErrorCode, UpdateRule};

fn schema(rule: UpdateRule, alpha: f64) -> AttributeSchema {
    AttributeSchema {
        bank_id: "b".into(),
        attr_key: "affinity".into(),
        update_rule: rule,
        alpha: Some(alpha),
        trend_window: Some(3),
        bounds_lo: None,
        bounds_hi: None,
        clamp_values: false,
        created_at: "2024-01-01".into(),
        updated_at: None,
    }
}

fn run(store: &SqliteStore, sql: &str) {
    store
        .with_conn(|conn| conn.execute_batch(sql).am("test sql"))
        .unwrap();
}

#[test]
fn a_declared_attribute_is_observed_and_read_back() {
    on_sqlite(|open| {
        let store = open();
        let declared = schema(UpdateRule::Continuous, 0.5);
        store.put_attribute_schema(&declared, "agent").unwrap();
        let got = store.get_attribute_schema("b", "affinity").unwrap();
        assert_eq!(got.unwrap().alpha, Some(0.5));
        for (value, day) in [(1.0, "2024-01-01"), (0.0, "2024-01-02")] {
            store
                .observe_continuous("b", "affinity", value, day, "agent")
                .unwrap();
        }
        let series = store.continuous_series("b", "affinity", None, 10).unwrap();
        assert_eq!(series.len(), 2);
        assert!((series[1].state - 0.5).abs() < 1e-9, "{series:?}");
        let err = store
            .observe_continuous("b", "other", 1.0, "2024-01-01", "agent")
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::WrongUpdateRule);
    });
}

/// The other declaration stays uncommitted on a second connection until the
/// store waits for the write lock, so it commits after anything the store read
/// before its write.
#[test]
fn a_declaration_that_commits_first_keeps_its_update_rule() {
    for (late_rule, refused) in [
        (UpdateRule::Continuous, true),
        (UpdateRule::Discrete, false),
    ] {
        on_sqlite(|open| {
            let (store, other) = (open(), open());
            run(
                &other,
                "BEGIN IMMEDIATE;
                 INSERT INTO attribute_schemas (bank_id, attr_key, attr_class, alpha, created_at)
                 VALUES ('b', 'affinity', 'discrete', 0.25, 't0')",
            );
            store
                .with_conn(|conn| {
                    conn.busy_handler(Some(move |_| {
                        run(&other, "COMMIT");
                        true
                    }))
                    .am("test busy handler")
                })
                .unwrap();
            let late = schema(late_rule, 0.5);
            let written = store.put_attribute_schema(&late, "agent");
            let stored = store.get_attribute_schema("b", "affinity").unwrap();
            let stored = stored.unwrap();
            assert_eq!(stored.update_rule, UpdateRule::Discrete);
            if refused {
                let raced = written.unwrap_err();
                assert_eq!(raced.code, ErrorCode::Forbidden);
                let later = store.put_attribute_schema(&late, "agent").unwrap_err();
                assert_eq!(raced.message, later.message);
                assert_eq!(stored.alpha, Some(0.25));
            } else {
                written.unwrap();
                assert_eq!(stored.alpha, Some(0.5));
            }
        });
    }
}
