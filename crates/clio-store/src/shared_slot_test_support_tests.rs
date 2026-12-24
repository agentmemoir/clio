// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the key rows that the statements of
//! `shared_slot_test_support` leave in a store.
//!
//! ## Owns
//! - The rows `on_shared_slot` makes
//! - The rows `as_released` takes back, and the ones it keeps
//!
//! ## Does not own
//! - The slot a first write gets (`first_write_tests`)
//!
//! ## Boundary
//!
//! A change to one of the statements should normally require a change here.
//!
//! Keep this module focused on the stored rows.

use super::{as_released, on_shared_slot};
use crate::dek::LocalDevKms;
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, give_own_key, shared_refs};
use std::sync::Arc;

fn store() -> SqliteStore {
    SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap()
}

/// The bank and the slot of each key row of the subject `s`.
fn rows(store: &SqliteStore) -> Vec<String> {
    store.strings(
        "SELECT bank_id || ' ' || slot FROM subject_bank_keys
         WHERE subject_id = $1 ORDER BY bank_id",
        "s",
    )
}

#[test]
fn on_shared_slot_puts_each_bank_on_the_slot_of_the_subject() {
    let store = store();
    store.sql(&on_shared_slot(&["a", "b"], "s"));
    assert_eq!(rows(&store), ["a s", "b s"]);
    assert_eq!(shared_refs(&store, "s"), ["local:s:v1"]);
}

#[test]
fn as_released_keeps_the_row_of_a_bank_with_a_key_of_its_own() {
    let store = store();
    let own = give_own_key(&store, "own", "s");
    store.sql(&on_shared_slot(&["shared"], "s"));
    store.sql(&as_released("s"));
    assert_eq!(rows(&store), [format!("own {own}")]);
}
