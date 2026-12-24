// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the journal payload slot in a
//! bank that has a key of its own for a subject, on both backends.
//!
//! ## Boundary
//!
//! A change to which slot a journal payload is sealed under should normally
//! update tests here.
//!
//! Test-only. Never compiled into production builds.

use super::journal_seal_tests::{open_row, sealed_row, slot_of};
use super::{BATCH, journal_seal_slot, reseal_postgres};
use crate::bank_slot::subject_bank_slot;
use crate::erase_test_support::on_shared_slot;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of, waiter_for,
};
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{
    SlotStore, give_own_key, on_sqlite, shred_own_key, shred_shared_key,
};
use crate::test_unique::unique;
use clio_types::ErrorCode;
use serde_json::{Value, json};

pub(super) const FIXED: &str = "sync-journal";

pub(super) fn append(store: &impl SlotStore, bank: &str, id: &str, slot: &str, payload: &Value) {
    let row = sealed_row(store.keys(), bank, id, slot, payload);
    store.journal_append(&row).unwrap();
}

/// The stored payload of the one row of `bank` with this mutation id.
pub(super) fn sealed_of(store: &impl SlotStore, id: &str) -> String {
    let query = "SELECT content_sealed FROM sync_mutations WHERE sync_mutation_id = $1";
    store.strings(query, id).remove(0)
}

fn the_slot_of_the_pair_seals_a_payload<S: SlotStore>(open: &dyn Fn() -> S) {
    let store = open();
    let (bank, other, subject) = (unique("b-seal"), unique("b-other"), unique("s-seal"));
    let slot = give_own_key(&store, &bank, &subject);
    let payload = json!({"item": {"subject_id": subject}});
    let resolve = |bank: &str| journal_seal_slot(store.keys(), &store, bank, &payload);
    assert_eq!(resolve(&bank).unwrap(), slot);
    store.sql(&on_shared_slot(&[&other], &subject));
    assert_eq!(resolve(&other).unwrap(), subject);
    // The first copy of a pair creates its slot, its key and its row.
    let first = unique("b-first");
    let own = subject_bank_slot(store.keys(), &first, &subject).unwrap();
    assert_eq!(resolve(&first).unwrap(), own);
    assert!(store.keys().dek_held(&own).unwrap());
    let row = "SELECT slot FROM subject_bank_keys WHERE bank_id = $1";
    assert_eq!(store.strings(row, &first), [own]);

    shred_own_key(&store, &bank, &subject);
    assert_eq!(resolve(&bank).unwrap_err().code, ErrorCode::ErasedSubject);
    shred_shared_key(&store, &subject);
    let new = unique("b-new");
    assert_eq!(resolve(&new).unwrap_err().code, ErrorCode::ErasedSubject);
}

/// A row of an earlier build moves to the slot of its pair, and a row that is
/// under such a slot stays as it is.
fn the_pass_uses_the_slot_of_the_pair<S: SlotStore>(open: &dyn Fn() -> S) {
    let (bank, subject, text) = (unique("b-pass"), unique("s-pass"), unique("likes tea"));
    let [fixed, belief, own] = ["m-fixed", "m-belief", "m-own"].map(unique);
    let text_subject = format!("belief:{text}");
    let item = json!({"subject_id": subject, "gist": "a gist"});
    let generated = json!({"id": "bel-1", "subject_id": text_subject, "proposition": text});
    let store = open();
    let subject_slot = give_own_key(&store, &bank, &subject);
    let belief_slot = give_own_key(&store, &bank, "belief:bel-1");
    append(&store, &bank, &fixed, FIXED, &item);
    append(&store, &bank, &belief, &text_subject, &generated);
    append(&store, &bank, &own, &subject_slot, &item);
    let kept = sealed_of(&store, &own);
    drop(store);

    let store = open();
    let moved = [&fixed, &belief].map(|id| sealed_of(&store, id));
    assert_eq!(slot_of(&moved[0]), subject_slot);
    assert_eq!(slot_of(&moved[1]), belief_slot);
    assert_eq!(sealed_of(&store, &own), kept);
    assert_eq!(open_row(store.keys(), &bank, &fixed, &moved[0]), item);
    assert_eq!(open_row(store.keys(), &bank, &belief, &moved[1]), generated);
    assert_eq!(open_row(store.keys(), &bank, &own, &kept), item);
    drop(store);

    let store = open();
    assert_eq!([&fixed, &belief].map(|id| sealed_of(&store, id)), moved);
    assert_eq!(sealed_of(&store, &own), kept);
}

#[test]
fn a_payload_is_sealed_under_the_slot_of_the_pair() {
    on_sqlite(|open| the_slot_of_the_pair_seals_a_payload(open));
}

#[test]
fn postgres_a_payload_is_sealed_under_the_slot_of_the_pair() {
    on_postgres(|open| the_slot_of_the_pair_seals_a_payload(open));
}

#[test]
fn the_open_time_pass_uses_the_slot_of_the_pair() {
    on_sqlite(|open| the_pass_uses_the_slot_of_the_pair(open));
}

#[test]
fn postgres_the_open_time_pass_uses_the_slot_of_the_pair() {
    on_postgres(|open| the_pass_uses_the_slot_of_the_pair(open));
}

/// An erasure holds its subject lock while it goes on to the rows, so the pass
/// takes every subject lock before it changes the first row.
#[test]
fn postgres_the_pass_locks_every_subject_before_a_row() {
    on_postgres(|open| {
        let store = open();
        let bank = unique("b-lock");
        let subjects = [unique("s-lock-a"), unique("s-lock-b")];
        let ids = [unique("m-lock-a"), unique("m-lock-b")];
        for (id, subject) in ids.iter().zip(&subjects) {
            append(&store, &bank, id, FIXED, &json!({"subject_id": subject}));
        }
        let mut other = connect();
        // Whichever row is sealed first, the other subject is the held one.
        for held in [0, 1] {
            let mut tx = other.transaction().unwrap();
            let holder = session_of(&mut tx);
            lock_subject_write_tx(&mut tx, &subjects[held]).unwrap();
            std::thread::scope(|scope| {
                let kms = store.keys();
                let pass = scope.spawn(move || {
                    // A failed pass rolls back, so the second round meets the
                    // same rows.
                    let mut client = connect();
                    client.batch_execute("SET lock_timeout = '2s'").unwrap();
                    reseal_postgres(&mut client, kms)
                });
                assert!(is_waited_for(holder, || pass.is_finished()));
                let row = tx.query_one(
                    "SELECT 1 FROM sync_mutations WHERE sync_mutation_id = $1 FOR UPDATE NOWAIT",
                    &[&ids[1 - held]],
                );
                pass.join().unwrap().expect_err("the lock is still held");
                row.expect("the pass held a row while it waited");
            });
            tx.rollback().unwrap();
        }
    });
}

/// The server keeps every held lock in one table of fixed size, so the locks the
/// pass holds at once do not grow with the journal.
#[test]
fn postgres_the_pass_holds_a_bounded_number_of_subject_locks() {
    on_postgres(|open| {
        let store = open();
        let bank = unique("b-many");
        let rows = 2 * BATCH + 2;
        let subject = |n: usize| format!("{bank}-s-{n:04}");
        for n in 0..rows {
            let payload = json!({"subject_id": subject(n)});
            append(&store, &bank, &format!("{bank}-m-{n}"), FIXED, &payload);
        }
        // The pass locks in byte order, so it waits for this one last.
        let mut other = connect();
        let mut tx = other.transaction().unwrap();
        let holder = session_of(&mut tx);
        lock_subject_write_tx(&mut tx, &subject(rows - 1)).unwrap();
        std::thread::scope(|scope| {
            let kms = store.keys();
            let pass = scope.spawn(move || reseal_postgres(&mut connect(), kms));
            let held = waiter_for(holder, || pass.is_finished()).map(|pid| {
                let locks = "SELECT count(*) FROM pg_locks
                     WHERE pid = $1 AND locktype = 'advisory' AND granted";
                connect()
                    .query_one(locks, &[&pid])
                    .unwrap()
                    .get::<_, i64>(0)
            });
            tx.rollback().unwrap();
            assert!(pass.join().unwrap().unwrap() >= rows);
            let held = usize::try_from(held.expect("the pass waited")).unwrap();
            assert!(held <= 2 * BATCH, "{held} locks held at once");
        });
        let left = store.strings(
            "SELECT sync_mutation_id FROM sync_mutations WHERE bank_id = $1
             AND content_sealed LIKE '{\"subject_id\":\"sync-journal\"%'",
            &bank,
        );
        assert_eq!(left.len(), 0, "every batch is sealed again");
    });
}
