// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a discard takes the subject
//! locks of its cascade before it locks a row.
//!
//! ## Owns
//! - The two-session discard case
//!
//! ## Does not own
//! - What the cascade writes (`postgres_distilled_unit_tests`)
//! - The wait probe (`postgres_subject_slot_lock_tests`)
//!
//! ## Boundary
//!
//! Changes to the locks a discard takes, or when, should normally update tests
//! here.
//!
//! Test-only. Never compiled into production builds.

use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{connect, is_waited_for};
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{LATER, semantic};
use crate::test_unique::unique;

/// An erasure or an item write holds the subject lock while it waits for rows,
/// so a discard takes that lock before it locks one.
#[test]
fn a_discard_takes_the_subject_lock_before_it_locks_a_row() {
    let (_guard, store) = pg_store();
    let (bank, subject) = (unique("b-order"), unique("s-order"));
    let source = semantic(&bank, &subject, "source");
    store.create_memory_item(&source, "agent").unwrap();
    let unit_id = format!("hub-distill:{bank}:claims");
    let first = hub_item(&bank, &unit_id, &subject, "claims", &[&source.id]);
    let unit = record(&bank, &unit_id, "claims", std::slice::from_ref(&source.id));
    store.commit_distilled_unit(&first, &unit, "agent").unwrap();

    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder: i32 = tx.query_one("SELECT pg_backend_pid()", &[]).unwrap().get(0);
    lock_subject_write_tx(&mut tx, &subject).unwrap();
    std::thread::scope(|scope| {
        let discard =
            scope.spawn(|| store.discard_item(&bank, &source.id, "wrong", LATER, "agent"));
        let waited = is_waited_for(holder, || discard.is_finished());
        // The holder of the lock goes on to the row, as an erasure does.
        let row = tx.execute(
            "UPDATE items SET updated_at = $1 WHERE id = $2 AND bank_id = $3",
            &[&LATER, &source.id, &bank],
        );
        let committed = row.and_then(|_| tx.commit());
        discard.join().unwrap().unwrap();
        committed.unwrap();
        assert!(waited, "the discard did not wait for the subject lock");
    });
    let kept = store.get_distilled_unit(&bank, &unit_id).unwrap().unwrap();
    assert_eq!(
        kept.stale_reason.as_deref(),
        Some(crate::distilled_unit::STALE_SOURCE_REMOVED)
    );
}
