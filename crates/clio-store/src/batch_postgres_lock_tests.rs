// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a Postgres batch takes the write lock
//! of every subject before it locks a row.
//!
//! ## Owns
//! - The order of the locks of a batch whose write reaches a stored subject
//!
//! ## Does not own
//! - The sorted set of the subjects the writes name (`batch_postgres_pg_tests`)
//! - The sessions and the waits between them (`postgres_subject_slot_lock_tests`)
//!
//! ## Boundary
//!
//! A batch write that reads the subject of a stored row should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::batch_model::{BatchStore, BatchWrite};
use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::erase_test_support::{opaque_write, seed_hub};
use crate::postgres::PostgresStore;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::test_unique::unique;
use clio_types::{ConfidenceEntry, SourceType};

/// Run a batch that first replaces an item and then does `second`, while the
/// write lock of the stored subject of `second` is held elsewhere. The holder
/// goes on to the replaced item, as an erasure does, so the batch must not hold
/// that row while it waits.
fn no_row_is_held_while_the_batch_waits(
    store: &PostgresStore,
    bank: &str,
    stored_subject: &str,
    second: BatchWrite,
) {
    let (first_subject, body) = (unique("s-first"), "opaque body");
    let first = seed_hub(store, bank, &first_subject);
    let writes = [opaque_write(bank, &first, &first_subject, body), second];

    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder = session_of(&mut tx);
    lock_subject_write_tx(&mut tx, stored_subject).unwrap();
    std::thread::scope(|scope| {
        let batch = scope.spawn(|| store.apply_batch(&writes));
        let waited = is_waited_for(holder, || batch.is_finished());
        let row = tx.query_one(
            "SELECT 1 FROM items WHERE id = $1 FOR UPDATE NOWAIT",
            &[&first],
        );
        let committed = row.and_then(|_| tx.commit());
        batch.join().unwrap().unwrap();
        committed.expect("the batch held the row while it waited");
        assert!(waited, "the batch did not wait for the stored subject");
    });
}

#[test]
fn postgres_an_opaque_write_takes_the_stored_subject_before_any_row() {
    let (_guard, store) = pg_store();
    let (bank, stored) = (unique("b-opaque-lock"), unique("s-stored"));
    let item = seed_hub(&store, &bank, &stored);
    let renamed = opaque_write(&bank, &item, &unique("s-named"), "opaque body");
    no_row_is_held_while_the_batch_waits(&store, &bank, &stored, renamed);
}

#[test]
fn postgres_a_confidence_entry_takes_the_stored_subject_before_any_row() {
    let (_guard, store) = pg_store();
    let (bank, stored, belief) = (unique("b-entry-lock"), unique("s-stored"), unique("bel"));
    store
        .create_belief(&mk_belief(&belief, &bank, &stored), "agent")
        .unwrap();
    let entry = BatchWrite::AppendBeliefConfidence {
        bank_id: bank.clone(),
        belief_id: belief,
        entry: ConfidenceEntry::new("2026-07-01T00:00:00Z", 0.9, "turn", SourceType::UserStated)
            .unwrap(),
        actor: "agent".into(),
    };
    no_row_is_held_while_the_batch_waits(&store, &bank, &stored, entry);
}
