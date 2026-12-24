// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests that the sync store reads the erased
//! marker of one bank, on both backends.
//!
//! ## Owns
//! - The erasure probe, with a key row and with none
//! - The items the change feed of each bank sends
//!
//! ## Does not own
//! - The apply paths that ask the probe (`clio-sync`)
//! - Journal blanking (`journal_seal_erased_tests`)
//!
//! ## Boundary
//!
//! A new sync read of the erased marker should normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::bank_slot::subject_bank_slot;
use crate::erase_test_support::on_shared_slot;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{
    SlotStore, give_own_key, on_sqlite, semantic, shred_own_key, shred_shared_key,
};
use crate::test_unique::unique;

fn the_row_of_the_bank_decides(store: &impl SlotStore) {
    let (erased, live, shared) = (unique("b-erased"), unique("b-live"), unique("b-shared"));
    let subject = unique("s-marker");
    give_own_key(store, &erased, &subject);
    give_own_key(store, &live, &subject);
    shred_own_key(store, &erased, &subject);
    let marked = |bank: &str| store.subject_is_shredded(bank, &subject).unwrap();
    assert_eq!(
        [&erased, &live, &shared].map(|b| marked(b)),
        [true, false, false]
    );

    shred_shared_key(store, &subject);
    assert_eq!(
        [&erased, &live, &shared].map(|b| marked(b)),
        [true, false, true]
    );
}

/// No row names the subject, as after a change of database under one key store.
fn a_destroyed_slot_refuses_without_a_row(store: &impl SlotStore) {
    let (bank, other) = (unique("b-slot"), unique("b-slot-other"));
    let marked = |bank: &str, subject: &str| store.subject_is_shredded(bank, subject).unwrap();

    let shared = unique("s-shared-slot");
    assert!(!marked(&bank, &shared));
    assert!(
        !store.keys().dek_held(&shared).unwrap(),
        "the probe made a key"
    );
    store.keys().ensure_dek(&shared).unwrap();
    assert!(!marked(&bank, &shared));
    store.keys().destroy_dek(&shared).unwrap();
    assert!(marked(&bank, &shared) && marked(&other, &shared));

    let own = unique("s-own-slot");
    let slot = subject_bank_slot(store.keys(), &bank, &own).unwrap();
    store.keys().ensure_dek(&slot).unwrap();
    assert!(!marked(&bank, &own));
    store.keys().destroy_dek(&slot).unwrap();
    assert!(marked(&bank, &own));
    assert!(!marked(&other, &own));

    assert!(!marked(&bank, ""), "a change without a subject");
}

fn the_feed_leaves_out_an_erased_subject_of_its_bank(store: &impl SlotStore) {
    let subject = unique("s-feed");
    let banks = [
        unique("b-feed"),
        unique("b-feed-live"),
        unique("b-feed-shared"),
    ];
    give_own_key(store, &banks[0], &subject);
    give_own_key(store, &banks[1], &subject);
    store.sql(&on_shared_slot(&[&banks[2]], &subject));
    for bank in &banks {
        for (id, owner) in [("of-subject", subject.as_str()), ("of-other", "someone")] {
            let item = semantic(bank, owner, id);
            store.create_memory_item(&item, "agent").unwrap();
        }
    }
    let sent = || {
        banks.each_ref().map(|bank| {
            let rows = store.feed_items(bank, "", 10).unwrap();
            rows.iter()
                .filter(|row| row.entity_id == format!("{bank}-of-subject"))
                .count()
        })
    };
    assert_eq!(sent(), [1, 1, 1]);
    shred_own_key(store, &banks[0], &subject);
    assert_eq!(sent(), [0, 1, 1]);
    shred_shared_key(store, &subject);
    assert_eq!(sent(), [0, 1, 0]);
    for bank in &banks {
        let rows = store.feed_items(bank, "", 10).unwrap();
        assert!(
            rows.iter()
                .any(|row| row.entity_id == format!("{bank}-of-other"))
        );
    }
}

#[test]
fn the_key_row_of_a_bank_decides_its_erased_marker() {
    on_sqlite(|open| the_row_of_the_bank_decides(&open()));
}

#[test]
fn postgres_the_key_row_of_a_bank_decides_its_erased_marker() {
    on_postgres(|open| the_row_of_the_bank_decides(&open()));
}

#[test]
fn a_destroyed_key_slot_refuses_a_subject_without_a_row() {
    on_sqlite(|open| a_destroyed_slot_refuses_without_a_row(&open()));
}

#[test]
fn postgres_a_destroyed_key_slot_refuses_a_subject_without_a_row() {
    on_postgres(|open| a_destroyed_slot_refuses_without_a_row(&open()));
}

#[test]
fn the_item_feed_reads_the_marker_of_its_bank() {
    on_sqlite(|open| the_feed_leaves_out_an_erased_subject_of_its_bank(&open()));
}

#[test]
fn postgres_the_item_feed_reads_the_marker_of_its_bank() {
    on_postgres(|open| the_feed_leaves_out_an_erased_subject_of_its_bank(&open()));
}
