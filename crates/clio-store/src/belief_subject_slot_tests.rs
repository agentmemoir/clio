// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the generated belief subject
//! move in a bank that has a key of its own for a subject, on both backends.
//!
//! ## Boundary
//!
//! A change to which slot a moved belief is sealed under should normally
//! update tests here.
//!
//! Test-only. Never compiled into production builds.

use super::move_generated_subjects_postgres;
use crate::bank_slot::subject_bank_slot;
use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::erase_test_support::{as_released, on_shared_slot};
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{
    NO_REFS, SlotStore, envelope_slots, envelopes, give_own_key, on_sqlite, shared_refs,
    shred_own_key, shred_shared_key,
};
use crate::test_unique::unique;
use clio_types::BeliefObject;

/// A belief the way v0.2.3 stored one written without `subject_id`.
pub(crate) fn generated(bank: &str) -> BeliefObject {
    let mut belief = mk_belief(&unique("bel-slot"), bank, "");
    belief.proposition = unique("likes green tea");
    belief.subject_id = format!("belief:{}", belief.proposition);
    belief.context = Some("said over lunch".into());
    belief
}

/// Store `belief` the way a released build did: under the shared slot of its
/// subject, without a key row of the pair.
pub(crate) fn released_belief(store: &impl SlotStore, belief: &BeliefObject) {
    store.sql(&on_shared_slot(&[&belief.bank_id], &belief.subject_id));
    store.create_belief(belief, "agent").unwrap();
    store.sql(&as_released(&belief.subject_id));
}

fn subjects(store: &impl SlotStore, bank: &str) -> Vec<String> {
    store.strings("SELECT subject_id FROM beliefs WHERE bank_id = $1", bank)
}

/// The belief moves to the slot the bank has for its keyed subject, from the
/// shared slot of the text subject or from a slot of the bank for it.
fn a_move_seals_under_the_slot_of_the_pair<S: SlotStore>(open: &dyn Fn() -> S) {
    for own_text_key in [false, true] {
        let bank = unique("b-move");
        let belief = generated(&bank);
        let keyed = format!("belief:{}", belief.id);
        let store = open();
        if own_text_key {
            give_own_key(&store, &bank, &belief.subject_id);
            store.create_belief(&belief, "agent").unwrap();
        } else {
            released_belief(&store, &belief);
        }
        let slot = give_own_key(&store, &bank, &keyed);
        drop(store);

        let store = open();
        assert_eq!(subjects(&store, &bank), [keyed.as_str()]);
        assert_eq!(envelope_slots(&store, &bank), [slot.as_str(), &slot]);
        let own = "SELECT dek_ref FROM subject_bank_keys WHERE slot = $1";
        let live = store.keys().ensure_dek(&slot).unwrap();
        assert_eq!(store.strings(own, &slot), [live]);
        assert_eq!(shared_refs(&store, &keyed), NO_REFS);
        let read = store.get_belief(&bank, &belief.id).unwrap().unwrap();
        assert_eq!(read.proposition, belief.proposition);
        assert_eq!(read.context, belief.context);
        let stored = envelopes(&store, &bank);
        drop(store);

        assert_eq!(envelopes(&open(), &bank), stored, "a second open");
    }
}

/// A real subject, and a generated one that is its belief's own already: the
/// proposition is the belief id, so both forms of the subject are one.
fn a_belief_under_the_slot_of_its_pair_stays<S: SlotStore>(open: &dyn Fn() -> S) {
    for is_generated in [false, true] {
        let bank = unique("b-real");
        let mut belief = mk_belief(&unique("bel-real"), &bank, &unique("belief:someone"));
        if is_generated {
            belief.proposition.clone_from(&belief.id);
            belief.subject_id = format!("belief:{}", belief.proposition);
        }
        let store = open();
        let slot = give_own_key(&store, &bank, &belief.subject_id);
        store.create_belief(&belief, "agent").unwrap();
        let stored = envelopes(&store, &bank);
        drop(store);

        let store = open();
        assert_eq!(envelopes(&store, &bank), stored, "{is_generated}");
        assert!(envelope_slots(&store, &bank).iter().all(|s| *s == slot));
        let read = store.get_belief(&bank, &belief.id).unwrap().unwrap();
        assert_eq!(read.proposition, belief.proposition);
    }
}

/// The marker of the keyed subject stops the move, and no key is made.
fn an_erased_keyed_subject_stops_the_move<S: SlotStore>(open: &dyn Fn() -> S) {
    for own_key in [false, true] {
        let bank = unique("b-erased-to");
        let belief = generated(&bank);
        let keyed = format!("belief:{}", belief.id);
        let store = open();
        released_belief(&store, &belief);
        let slot = if own_key {
            let slot = give_own_key(&store, &bank, &keyed);
            shred_own_key(&store, &bank, &keyed);
            slot
        } else {
            shred_shared_key(&store, &keyed);
            keyed
        };
        let stored = envelopes(&store, &bank);
        drop(store);

        let store = open();
        assert_eq!(subjects(&store, &bank), [belief.subject_id.as_str()]);
        assert_eq!(envelopes(&store, &bank), stored, "own key: {own_key}");
        assert!(!store.keys().dek_held(&slot).unwrap(), "a key was made");
    }
}

/// An interrupted erasure of the text subject: its row is marked and its key is
/// live. The move would take the belief out of the erasure's reach.
fn an_erased_text_subject_stops_the_move<S: SlotStore>(open: &dyn Fn() -> S) {
    for own_key in [false, true] {
        let bank = unique("b-erased-from");
        let belief = generated(&bank);
        let store = open();
        if own_key {
            give_own_key(&store, &bank, &belief.subject_id);
            store.create_belief(&belief, "agent").unwrap();
            shred_own_key(&store, &bank, &belief.subject_id);
        } else {
            released_belief(&store, &belief);
            shred_shared_key(&store, &belief.subject_id);
        }
        let stored = envelopes(&store, &bank);
        drop(store);

        let store = open();
        assert_eq!(subjects(&store, &bank), [belief.subject_id.as_str()]);
        assert_eq!(envelopes(&store, &bank), stored, "own key: {own_key}");
    }
}

/// A belief of an older copy keeps the text form where that form was erased, so
/// the erasure of its bank, and of no other, refuses it.
fn a_restored_belief_meets_the_erasure_of_its_bank(store: &impl SlotStore) {
    let [erased, live, shared, destroyed] = ["erased", "live", "shared", "gone"].map(unique);
    let rowless = unique("rowless");
    let belief = generated(&live);
    let text = belief.subject_id.clone();
    let keyed = format!("belief:{}", belief.id);
    for bank in [&erased, &live, &destroyed] {
        give_own_key(store, bank, &text);
    }
    let slot = store.subject_key_slot(&destroyed, &text).unwrap();
    store.keys().ensure_dek(&slot).unwrap();
    // The key of this pair is destroyed below, and no key row names its slot.
    let lost = subject_bank_slot(store.keys(), &rowless, &text).unwrap();
    store.keys().ensure_dek(&lost).unwrap();
    let restored = || {
        [&erased, &live, &shared, &destroyed, &rowless].map(|bank| {
            let subject = store.restored_subject(bank, &belief).unwrap();
            assert!(subject == text || subject == keyed, "{subject}");
            subject == keyed
        })
    };
    assert_eq!(restored(), [true; 5]);

    shred_own_key(store, &erased, &text);
    store.keys().destroy_dek(&slot).unwrap();
    store.keys().destroy_dek(&lost).unwrap();
    assert_eq!(restored(), [false, true, true, false, false]);

    shred_shared_key(store, &text);
    assert_eq!(restored(), [false, true, false, false, false]);
}

#[test]
fn a_belief_is_restored_under_the_subject_its_bank_allows() {
    on_sqlite(|open| a_restored_belief_meets_the_erasure_of_its_bank(&open()));
}

#[test]
fn postgres_a_belief_is_restored_under_the_subject_its_bank_allows() {
    on_postgres(|open| a_restored_belief_meets_the_erasure_of_its_bank(&open()));
}

#[test]
fn a_moved_belief_is_sealed_under_the_slot_of_the_pair() {
    on_sqlite(|open| a_move_seals_under_the_slot_of_the_pair(open));
}

#[test]
fn postgres_a_moved_belief_is_sealed_under_the_slot_of_the_pair() {
    on_postgres(|open| a_move_seals_under_the_slot_of_the_pair(open));
}

#[test]
fn a_belief_already_under_the_slot_of_its_pair_is_not_sealed_again() {
    on_sqlite(|open| a_belief_under_the_slot_of_its_pair_stays(open));
}

#[test]
fn postgres_a_belief_already_under_the_slot_of_its_pair_is_not_sealed_again() {
    on_postgres(|open| a_belief_under_the_slot_of_its_pair_stays(open));
}

#[test]
fn a_belief_does_not_move_to_an_erased_subject() {
    on_sqlite(|open| an_erased_keyed_subject_stops_the_move(open));
}

#[test]
fn postgres_a_belief_does_not_move_to_an_erased_subject() {
    on_postgres(|open| an_erased_keyed_subject_stops_the_move(open));
}

#[test]
fn a_belief_of_an_erased_subject_does_not_move() {
    on_sqlite(|open| an_erased_text_subject_stops_the_move(open));
}

#[test]
fn postgres_a_belief_of_an_erased_subject_does_not_move() {
    on_postgres(|open| an_erased_text_subject_stops_the_move(open));
}

/// An erasure holds its subject lock while it goes on to the rows, so the move
/// takes every subject lock before it changes the first belief.
#[test]
fn postgres_the_move_locks_every_subject_before_a_belief() {
    on_postgres(|open| {
        let bank = unique("b-lock");
        let beliefs = [generated(&bank), generated(&bank)];
        let store = open();
        for belief in &beliefs {
            store.create_belief(belief, "agent").unwrap();
        }
        let mut other = connect();
        // Whichever belief is moved first, the other subject is the held one.
        for held in [0, 1] {
            let mut tx = other.transaction().unwrap();
            let holder = session_of(&mut tx);
            lock_subject_write_tx(&mut tx, &beliefs[held].subject_id).unwrap();
            std::thread::scope(|scope| {
                let kms = store.keys();
                let pass = scope.spawn(move || {
                    // A failed pass rolls back, so the second round meets the
                    // same rows.
                    let mut client = connect();
                    client.batch_execute("SET lock_timeout = '2s'").unwrap();
                    move_generated_subjects_postgres(&mut client, kms)
                });
                assert!(is_waited_for(holder, || pass.is_finished()));
                let row = tx.query_one(
                    "SELECT 1 FROM beliefs WHERE id = $1 FOR UPDATE NOWAIT",
                    &[&beliefs[1 - held].id],
                );
                pass.join().unwrap().expect_err("the lock is still held");
                row.expect("the pass held a belief while it waited");
            });
            tx.rollback().unwrap();
        }
    });
}
