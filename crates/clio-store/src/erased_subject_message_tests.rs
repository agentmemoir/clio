// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that an `ErasedSubject` refusal does
//! not carry the subject id or the name of its key slot.
//!
//! ## Owns
//! - A read and a seal under a destroyed key
//! - A write of an erased subject, and one the erasure journal denies
//!
//! ## Does not own
//! - Which writes and reads are refused (see `first_write_tests`)
//! - The PostgreSQL store, which builds the same errors
//!
//! ## Boundary
//!
//! Tests here break when a refusal message names its subject; they never change
//! the implementation.
//!
//! Keep this module focused on the message of the refusal.

use std::sync::Arc;

use clio_types::{AmError, ErrorCode};

use crate::compliance_store::ComplianceStore as _;
use crate::erase_test_support::spec;
use crate::erasure_denial::DenialVerdict;
use crate::sqlite::SqliteStore;
use crate::store::Store as _;
use crate::subject_slot::subject_slot_fixtures::{
    SlotStore as _, envelope_slots, on_sqlite, semantic,
};
use crate::test_unique::unique;

/// One stored item: its bank, subject, id, and the key slot that seals it.
struct Stored {
    bank: String,
    subject: String,
    id: String,
    slot: String,
}

fn stored(store: &SqliteStore) -> Stored {
    let (bank, subject, id) = (unique("bank"), unique("subject"), unique("item"));
    let new = semantic(&bank, &subject, &id);
    store
        .create_memory_item(&new, "agent")
        .expect("first write");
    let slot = envelope_slots(store, &bank).remove(0);
    Stored {
        bank,
        subject,
        id: new.id,
        slot,
    }
}

fn assert_unnamed(refused: &AmError, stored: &Stored) {
    assert_eq!(refused.code, ErrorCode::ErasedSubject, "{refused}");
    for name in [&stored.subject, &stored.slot] {
        assert!(!refused.message.contains(name.as_str()), "{refused}");
    }
}

#[test]
fn a_read_under_a_destroyed_key_does_not_name_the_subject() {
    on_sqlite(|open| {
        let store = open();
        let item = stored(&store);
        store.keys().destroy_dek(&item.slot).expect("destroy");

        let refused = store.get_memory_item(&item.bank, &item.id).unwrap_err();

        assert_unnamed(&refused, &item);
    });
}

#[test]
fn a_seal_under_a_destroyed_key_does_not_name_the_subject() {
    on_sqlite(|open| {
        let store = open();
        let item = stored(&store);
        store.keys().destroy_dek(&item.slot).expect("destroy");

        let refused = store
            .keys()
            .encrypt("field", "row", &item.slot, b"text")
            .unwrap_err();

        assert_unnamed(&refused, &item);
    });
}

#[test]
fn a_write_of_an_erased_subject_does_not_name_it() {
    on_sqlite(|open| {
        let store = open();
        let item = stored(&store);
        store
            .erase_subject(&spec(&item.bank, &item.subject, "request"))
            .expect("erase");

        let new = semantic(&item.bank, &item.subject, &unique("item"));
        let refused = store.create_memory_item(&new, "agent").unwrap_err();

        assert_unnamed(&refused, &item);
    });
}

#[test]
fn a_journal_denial_does_not_name_the_subject() {
    on_sqlite(|open| {
        let mut store = open();
        let item = stored(&store);
        store.set_denial_check(Some(Arc::new(|_, _| DenialVerdict::Denied)));

        // A bank without a slot of its own asks the journal.
        let new = semantic(&unique("bank"), &item.subject, &unique("item"));
        let refused = store.create_memory_item(&new, "agent").unwrap_err();

        assert_unnamed(&refused, &item);
    });
}
