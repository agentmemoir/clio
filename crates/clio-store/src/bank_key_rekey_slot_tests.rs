// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the test that the bank-key rekey moves bank
//! content to the bank's own slot when the bank also has a key of its own for a
//! subject named like the bank, on both backends.
//!
//! ## Boundary
//!
//! A change to which slot bank content moves to should normally update the test
//! here.
//!
//! Test-only. Never compiled into production builds.

use super::bank_key_rekey_tests::{GIST, node};
use crate::dek::CiphertextEnvelope;
use crate::memtree_model::MemTreeQuery;
use crate::memtree_seal::GIST_FIELD;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, give_own_key, on_sqlite};
use crate::test_unique::unique;

fn a_gist_moves_to_the_bank_slot<S: SlotStore>(open: &dyn Fn() -> S) {
    let (bank, id) = (unique("b-gist"), unique("node-gist"));
    let gists = |store: &S| {
        store.strings(
            "SELECT summary_gist FROM memtree_nodes WHERE bank_id = $1",
            &bank,
        )
    };
    let read = |store: &S| {
        let query = MemTreeQuery {
            bank_id: bank.clone(),
            ..Default::default()
        };
        let nodes = store.query_memtree_nodes(&query).unwrap();
        nodes[0].summary_gist.clone()
    };
    let store = open();
    give_own_key(&store, &bank, &bank);
    store.upsert_memtree_node(&node(&bank, &id), 0).unwrap();
    // An earlier build sealed the gist under the slot the bank id names.
    let earlier = store
        .keys()
        .encrypt(GIST_FIELD, &id, &bank, GIST.as_bytes())
        .unwrap()
        .to_storage_string();
    store.sql(&format!(
        "UPDATE memtree_nodes SET summary_gist = '{earlier}' WHERE id = '{id}'"
    ));
    assert_eq!(read(&store).as_deref(), Some(GIST));
    drop(store);

    let store = open();
    let moved = gists(&store);
    let envelope = CiphertextEnvelope::from_storage_string(&moved[0]).unwrap();
    let bank_slot = crate::bank_slot(store.keys(), &bank).unwrap();
    assert_eq!(envelope.subject_id, bank_slot);
    assert_eq!(read(&store).as_deref(), Some(GIST));
    drop(store);

    let store = open();
    assert_eq!(gists(&store), moved, "a second open changes nothing");
}

#[test]
fn a_gist_moves_to_the_bank_slot_beside_a_key_for_a_subject_of_that_name() {
    on_sqlite(|open| a_gist_moves_to_the_bank_slot(open));
}

#[test]
fn postgres_a_gist_moves_to_the_bank_slot_beside_a_key_for_a_subject_of_that_name() {
    on_postgres(|open| a_gist_moves_to_the_bank_slot(open));
}
