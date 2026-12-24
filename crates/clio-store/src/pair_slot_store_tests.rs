// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing which banks move off the shared key
//! slot, and the slot a sync peer seals under, on both backends.
//!
//! ## Owns
//! - The banks that move and the ones that stay
//! - The slot of a pair without a key row
//!
//! ## Does not own
//! - The values a move seals again (`slot_move_tests`)
//!
//! ## Boundary
//!
//! Changes to when a bank leaves the shared slot should normally require changes
//! here. Changes to the sealed columns should not.
//!
//! Keep this module focused on the slot writes of a sync peer.

use super::PairSlotStore;
use crate::bank_slot::subject_bank_slot;
use crate::erase_test_support::{as_released, on_shared_slot};
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{
    NO_REFS, SlotStore, on_sqlite, semantic, shred_shared_key,
};
use crate::test_unique::unique;
use clio_types::ErrorCode;

fn row(store: &impl SlotStore, bank: &str) -> Vec<String> {
    store.strings(
        "SELECT status || ' ' || slot FROM subject_bank_keys WHERE bank_id = $1",
        bank,
    )
}

fn write(store: &impl SlotStore, bank: &str, subject: &str) {
    let item = semantic(bank, subject, &unique("item"));
    store.create_memory_item(&item, "agent").unwrap();
}

fn only_a_bank_on_the_live_shared_slot_moves<S: SlotStore + PairSlotStore>(open: &dyn Fn() -> S) {
    let store = open();
    let banks = ["recorded", "released", "own", "empty"].map(unique);
    let [recorded, released, own, empty] = &banks;
    let subject = unique("s");
    store.sql(&on_shared_slot(&[released], &subject));
    write(&store, released, &subject);
    store.sql(&as_released(&subject));
    store.sql(&on_shared_slot(&[recorded], &subject));
    write(&store, own, &subject);
    let live = |bank: &str| {
        let slot = subject_bank_slot(store.keys(), bank, &subject).unwrap();
        [format!("active {slot}")]
    };

    for _ in 0..2 {
        for bank in &banks {
            store.move_off_shared_slot(bank, &subject).unwrap();
        }
        for bank in [recorded, released, own] {
            assert_eq!(row(&store, bank), live(bank));
        }
        assert_eq!(row(&store, empty), NO_REFS, "a bank without content stays");
    }

    let (bank, erased) = (unique("erased"), unique("s"));
    store.sql(&on_shared_slot(&[&bank], &erased));
    write(&store, &bank, &erased);
    shred_shared_key(&store, &erased);
    store.move_off_shared_slot(&bank, &erased).unwrap();
    assert_eq!(row(&store, &bank), [format!("shredded {erased}")]);
}

fn a_copy_is_sealed_under_the_slot_of_the_pair<S: SlotStore + PairSlotStore>(open: &dyn Fn() -> S) {
    let store = open();
    let (new, shared, subject) = (unique("new"), unique("shared"), unique("s"));
    store.sql(&on_shared_slot(&[&shared], &subject));
    let slot = store.subject_seal_slot(&new, &subject).unwrap();
    assert_eq!(
        slot,
        subject_bank_slot(store.keys(), &new, &subject).unwrap()
    );
    assert!(store.keys().dek_held(&slot).unwrap());
    assert_eq!(row(&store, &new), [format!("active {slot}")]);
    assert_eq!(store.subject_seal_slot(&shared, &subject).unwrap(), subject);

    shred_shared_key(&store, &subject);
    let refused = store.subject_seal_slot(&shared, &subject).unwrap_err();
    assert_eq!(refused.code, ErrorCode::ErasedSubject);
    assert_eq!(store.subject_seal_slot(&new, &subject).unwrap(), slot);
}

#[test]
fn sqlite_only_a_bank_on_the_live_shared_slot_moves() {
    on_sqlite(|open| only_a_bank_on_the_live_shared_slot_moves(open));
}

#[test]
fn postgres_only_a_bank_on_the_live_shared_slot_moves() {
    on_postgres(|open| only_a_bank_on_the_live_shared_slot_moves(open));
}

#[test]
fn sqlite_a_copy_is_sealed_under_the_slot_of_the_pair() {
    on_sqlite(|open| a_copy_is_sealed_under_the_slot_of_the_pair(open));
}

#[test]
fn postgres_a_copy_is_sealed_under_the_slot_of_the_pair() {
    on_postgres(|open| a_copy_is_sealed_under_the_slot_of_the_pair(open));
}
