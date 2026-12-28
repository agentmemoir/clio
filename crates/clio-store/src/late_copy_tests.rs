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
//! - A dead letter whose opened change has no owner, by what the store records
//! - On Postgres, the order of an erasure and a dead letter that names no subject
//!   while both are in flight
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
use crate::compliance_store::ComplianceStore;
use crate::copy_owner::{CopyOwner, CopyOwnerStore, CopyTable, OwnedCopy};
use crate::copy_owner_fixtures::{dead_letter, journal, journal_blanked, letter_blanked, owned_by};
use crate::dek::{CiphertextEnvelope, composite_row_id};
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::{memory_item, on_shared_slot, spec};
use crate::journal_seal::JOURNAL_FIELD;
use crate::pair_slot_store::PairSlotStore;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::after_waiting;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::sealed_copies::sealed_copies_tests::{append, sealed};
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::EraseStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{on_sqlite, semantic};
use crate::sync_store::SyncStore;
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

/// A change the caller opened and found no owner for keeps its content until the store
/// records an erasure, and none after it. A change the caller did not open, and a row
/// that records an owner, keep theirs.
fn an_unowned_letter_keeps_no_content_in_a_store_with_an_erasure(
    store: &(impl Store + SyncStore + ComplianceStore),
) {
    let (bank, subject) = (unique("unowned"), unique("subject"));
    let item = memory_item(&bank, &unique("item"), &subject);
    store.create_memory_item(&item, "agent").unwrap();
    let letter = |id: &str, owner| dead_letter(&bank, id, "triple", owner);
    store
        .dead_letter_open_unnamed(&letter("early", None))
        .unwrap();
    assert!(!letter_blanked(store, &bank, "early"), "no erasure yet");

    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .unwrap();
    let owned = letter("owned", Some(owned_by("another")));
    store.dead_letter_open(&owned).unwrap();
    store.dead_letter_open(&letter("unopened", None)).unwrap();
    for id in ["owned", "late"] {
        store.dead_letter_open_unnamed(&letter(id, None)).unwrap();
    }

    for (id, blanked) in [("late", true), ("unopened", false), ("owned", false)] {
        assert_eq!(letter_blanked(store, &bank, id), blanked, "{id}");
    }
}

#[test]
fn sqlite_an_unowned_letter_keeps_no_content_in_a_store_with_an_erasure() {
    let kms = crate::erase_test_support::local_kms();
    let store = crate::sqlite::SqliteStore::open_in_memory(kms).unwrap();
    an_unowned_letter_keeps_no_content_in_a_store_with_an_erasure(&store);
}

#[test]
fn postgres_an_unowned_letter_keeps_no_content_in_a_store_with_an_erasure() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    an_unowned_letter_keeps_no_content_in_a_store_with_an_erasure(&schema.open());
}

/// A session of its own that can write to the tables of `schema`.
pub(crate) fn writer_of(schema: &ScopedSchema) -> postgres::Client {
    let mut client = crate::pg_tls::connect(schema.url()).unwrap();
    crate::store_gate::mark_postgres(&mut client).unwrap();
    client
}

/// The purge of an erasure waits for the write of a dead letter that names no
/// subject, so it finds the row.
#[test]
fn postgres_an_erasure_waits_for_a_letter_that_names_no_subject() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let item = memory_item("b", "item", "erased");
    store.create_memory_item(&item, "agent").unwrap();
    let letter = dead_letter("b", "in-flight", "item", Some(CopyOwner::default()));
    let mut other = writer_of(&schema);
    let mut tx = other.transaction().unwrap();
    let late = super::LateCopy::letter(&letter, false, store.kms().as_ref()).unwrap();
    super::lock_copies(&mut tx, &[late]).unwrap();
    tx.execute(
        r#"INSERT INTO sync_dead_letter (sync_mutation_id, bank_id, reason_code, detail,
             envelope_json, status, first_seen, copy_owner)
           VALUES ($1, 'b', 'malformed', 'detail', $2, 'open', $3, '{"subjects":[],"items":[]}')"#,
        &[
            &letter.sync_mutation_id,
            &letter.envelope_json,
            &letter.first_seen,
        ],
    )
    .unwrap();

    after_waiting(tx, || store.erase_subject(&spec("b", "erased", "request"))).unwrap();

    assert!(letter_blanked(&store, "b", "in-flight"));
}

/// The write of a dead letter that names no subject, and of an owner that tells it,
/// waits for an erasure in flight, so it finds the mark of that erasure.
#[test]
fn postgres_a_letter_that_names_no_subject_waits_for_an_erasure() {
    let _guard = crate::lock_pg_test();
    for id in ["opened", "unowned", "recorded"] {
        let schema = ScopedSchema::new(&base_url());
        let store = schema.open();
        let unowned = dead_letter("b", "recorded", "item", None);
        store.dead_letter_open(&unowned).unwrap();
        let mut other = writer_of(&schema);
        let mut tx = other.transaction().unwrap();
        super::await_unnamed_copies(&mut tx).unwrap();
        tx.execute(
            "INSERT INTO subject_keys (subject_id, dek_ref, status, shredded_at, created_at)
             VALUES ('erased', 'ref', 'shredded', $1, $1)",
            &[&unowned.first_seen],
        )
        .unwrap();

        let owner = CopyOwner::default();
        after_waiting(tx, || {
            if id == "opened" {
                return store.dead_letter_open(&dead_letter("b", id, "item", Some(owner)));
            }
            if id == "unowned" {
                return store.dead_letter_open_unnamed(&dead_letter("b", id, "triple", None));
            }
            let found = OwnedCopy {
                bank_id: "b".into(),
                sync_mutation_id: unowned.sync_mutation_id.clone(),
                owner,
                unnamed: false,
            };
            store.record_copy_owners(CopyTable::DeadLetter, &[found])
        })
        .unwrap();

        assert!(letter_blanked(&store, "b", id), "{id}");
    }
}
