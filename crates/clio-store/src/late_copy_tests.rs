// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing a journal row and a dead letter that
//! were sealed before an erasure or a move and stored after it, on both backends.
//!
//! ## Owns
//! - The late copies of a bank that moved, that was erased, and of another bank
//! - The late copies a client sealed, by their recorded owner
//!
//! ## Does not own
//! - The move of the stored values (`slot_move_tests`)
//!
//! ## Boundary
//!
//! Changes to what happens to a late copy should normally require changes here.
//! Changes to the journal feed should not.
//!
//! Keep this module focused on copies that arrive late.

use crate::ERASED_SYNC_PAYLOAD;
use crate::bank_slot::subject_bank_slot;
use crate::copy_owner::CopyOwner;
use crate::copy_owner_fixtures::{dead_letter, journal, journal_blanked, letter_blanked, owned_by};
use crate::dek::{CiphertextEnvelope, composite_row_id};
use crate::erase_test_support::{memory_item, on_shared_slot, spec};
use crate::journal_seal::JOURNAL_FIELD;
use crate::pair_slot_store::PairSlotStore;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::sealed_copies::sealed_copies_tests::{append, sealed};
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::EraseStore;
use crate::subject_slot::subject_slot_fixtures::{on_sqlite, semantic};
use crate::test_unique::unique;

/// The stored content of the journal row and of the dead letter `id`.
fn stored(store: &impl EraseStore, id: &str) -> Vec<String> {
    store.strings(
        "SELECT content_sealed FROM sync_mutations WHERE sync_mutation_id = $1
         UNION ALL SELECT envelope_json FROM sync_dead_letter WHERE sync_mutation_id = $1",
        id,
    )
}

/// Whether both copies `id` of `bank` open, and under `slot`.
fn opens_under(store: &impl EraseStore, bank: &str, id: &str, slot: &str) -> bool {
    let copies = stored(store, id);
    copies.len() == 2
        && copies.iter().all(|raw| {
            let envelope = CiphertextEnvelope::from_storage_string(raw).unwrap();
            let row_id = composite_row_id(&[bank, id]);
            envelope.subject_id == slot
                && store
                    .keys()
                    .decrypt(JOURNAL_FIELD, &row_id, &envelope)
                    .is_ok()
        })
}

fn a_late_copy_follows_its_bank<S: EraseStore + PairSlotStore>(open: &dyn Fn() -> S) {
    let store = open();
    let (moved, stayed, subject) = (unique("moved"), unique("stayed"), unique("s"));
    store.sql(&on_shared_slot(&[&moved, &stayed], &subject));
    for bank in [&moved, &stayed] {
        let item = semantic(bank, &subject, "held");
        store.create_memory_item(&item, "agent").unwrap();
    }
    let ids = ["one", "two", "three"].map(unique);
    let banks = [&moved, &stayed, &stayed];
    let late: Vec<_> = ids
        .iter()
        .zip(banks)
        .map(|(id, bank)| sealed(&store, bank, id, &subject))
        .collect();

    store.move_off_shared_slot(&moved, &subject).unwrap();
    append(&store, &late[0]);
    append(&store, &late[1]);

    let own = subject_bank_slot(store.keys(), &moved, &subject).unwrap();
    assert!(opens_under(&store, &moved, &ids[0], &own));
    assert!(opens_under(&store, &stayed, &ids[1], &subject));

    store
        .erase_subject(&spec(&stayed, &subject, "request"))
        .unwrap();
    append(&store, &late[2]);

    assert_eq!(stored(&store, &ids[2]), [ERASED_SYNC_PAYLOAD; 2]);
    assert!(opens_under(&store, &moved, &ids[0], &own));
}

/// A copy a client sealed names no key slot, so its recorded owner alone tells
/// that the erasure missed it.
fn a_late_client_sealed_copy_of_an_erased_subject_is_blanked(store: &impl EraseStore) {
    let (bank, erased) = (unique("late"), unique("belief:erased"));
    let other = unique("other");
    let holds_text = |name: &str| CopyOwner {
        text_name: Some(name.to_owned()),
        ..owned_by(&other)
    };
    // The first copy with a mark creates the key an erasure of a text name reads.
    store
        .journal_append(&journal(
            &bank,
            "first",
            "task",
            Some(holds_text("belief:other")),
        ))
        .unwrap();
    store
        .create_memory_item(&memory_item(&bank, &unique("item"), &erased), "agent")
        .unwrap();
    store
        .erase_subject(&spec(&bank, &erased, &unique("request")))
        .unwrap();

    let mut shared = owned_by(&other);
    shared.subjects.push(erased.clone());
    for (id, owner, blanked) in [
        ("text name", holds_text(&erased), true),
        ("other text name", holds_text("belief:other"), false),
        ("erased", owned_by(&erased), true),
        ("shared", shared, true),
        ("other", owned_by(&other), false),
    ] {
        let owner = Some(owner);
        store
            .journal_append(&journal(&bank, id, "task", owner.clone()))
            .unwrap();
        store
            .dead_letter_open(&dead_letter(&bank, id, "task", owner))
            .unwrap();
        assert_eq!(journal_blanked(store, &bank, id), blanked, "journal {id}");
        assert_eq!(letter_blanked(store, &bank, id), blanked, "letter {id}");
    }
}

#[test]
fn sqlite_a_late_client_sealed_copy_of_an_erased_subject_is_blanked() {
    on_sqlite(|open| a_late_client_sealed_copy_of_an_erased_subject_is_blanked(&open()));
}

#[test]
fn postgres_a_late_client_sealed_copy_of_an_erased_subject_is_blanked() {
    on_postgres(|open| a_late_client_sealed_copy_of_an_erased_subject_is_blanked(&open()));
}

#[test]
fn sqlite_a_late_copy_follows_its_bank() {
    on_sqlite(|open| a_late_copy_follows_its_bank(open));
}

#[test]
fn postgres_a_late_copy_follows_its_bank() {
    on_postgres(|open| a_late_copy_follows_its_bank(open));
}
