// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing what a canonical slot reads after a
//! row of the slot is corrected or updated, on either backend.
//!
//! ## Owns
//! - A unit of the slot replaced by `correct` or `update`, and replaced again
//! - A correction of the canonical value itself
//!
//! ## Does not own
//! - Which row holds a slot otherwise (`canonical_tests`)
//!
//! ## Boundary
//!
//! A new way to write a row in place of another one should normally add a case
//! here.
//!
//! Test-only. Never compiled into production builds.

use crate::canonical::canonical_get;
use crate::canonical::canonical_tests::{distil, slot_item};
use crate::correct::correct_test_support::gate;
use crate::correct::{CorrectArgs, correct};
use clio_store::{
    ContinuousStore, LocalDevKms, PostgresStore, ScopedSchema, SqliteStore, Store, lock_pg_test,
};
use clio_types::{Actor, Bank, OpContext, UpdateRule};
use clio_write::{ContinuousVecSink, TripleVecSink, UpdateAdmission, UpdateArgs, update};
use std::sync::Arc;

/// Write `id` in place of `prior`, with `id` as the new value too.
type Replace<S> = fn(&S, &str, &str, &str);

fn by_correct<S: Store + ContinuousStore>(store: &S, prior: &str, id: &str, at: &str) {
    correct(&CorrectArgs {
        store,
        continuous: store,
        bank_id: "bank",
        actor: "agent",
        item_id: prior,
        new_value: id,
        reason: "wording",
        context: None,
        timestamp: at,
        new_item_id: id,
        admission: gate(),
    })
    .expect("correct");
}

fn by_update<S: Store + ContinuousStore>(store: &S, prior: &str, id: &str, at: &str) {
    update(&UpdateArgs {
        store,
        continuous: store,
        ctx: &OpContext::new(Bank::new("bank"), Actor::System),
        target: prior,
        new_value: id,
        update_rule: UpdateRule::Discrete,
        new_item_id: id,
        timestamp: at,
        continuous_sink: &ContinuousVecSink::default(),
        triple_sink: &TripleVecSink::default(),
        admission: UpdateAdmission {
            policy: gate().policy.clone(),
            signal_source: gate().signal_source,
            sink: gate().sink,
        },
    })
    .expect("update");
}

fn check<S: Store + ContinuousStore>(open: impl Fn() -> S) {
    let paths: [[Replace<S>; 2]; 2] = [[by_correct, by_update], [by_update, by_correct]];
    for [replace, again] in paths {
        let store = open();
        let value = slot_item("value", "bank", "slot", "value", "2026-01-01T00:00:00Z");
        store.create_memory_item(&value, "agent").expect("create");
        distil(&store, "unit", "value", &[], "2026-01-02T00:00:00Z");
        let answer = || {
            canonical_get(&store, "bank", "slot", None)
                .expect("the slot reads")
                .expect("the slot holds a value")
                .item_id
        };

        replace(
            &store,
            "unit",
            "the summary, reworded",
            "2026-01-03T00:00:00Z",
        );
        assert_eq!(answer(), "value");
        again(
            &store,
            "the summary, reworded",
            "a second wording of it",
            "2026-01-04T00:00:00Z",
        );
        assert_eq!(answer(), "value");

        replace(&store, "value", "port 8443", "2026-01-05T00:00:00Z");
        assert_eq!(answer(), "port 8443");
    }
}

#[test]
fn sqlite_a_replaced_unit_is_no_canonical_value() {
    check(|| SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("store"));
}

#[test]
fn postgres_a_replaced_unit_is_no_canonical_value() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the replaced canonical slot unit") else {
        return;
    };
    let _guard = lock_pg_test();
    let schemas = [ScopedSchema::new(&url), ScopedSchema::new(&url)];
    let next = std::cell::Cell::new(0);
    check(|| {
        let schema = &schemas[next.replace(next.get() + 1)];
        PostgresStore::open(schema.url(), Arc::new(LocalDevKms::new())).expect("store")
    });
}
