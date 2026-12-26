// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that an erasure finds the sync copies
//! this server sealed under its slot, in every bank, on both backends.
//!
//! ## Owns
//! - Blanking by the slot a copy names, on the first run and on a repeat
//! - The banks such a copy makes holders of the shared slot
//! - What still counts as content of a subject once its rows are gone
//!
//! ## Does not own
//! - Copies matched by a recorded owner (`sqlite_erase_slot_copies_tests`)
//! - The Postgres run of these scenarios (`postgres_erase/slot_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a copy sealed under a destroyed key stays, or when a
//! copy under another key goes.
//!
//! Test-only. Never compiled into production builds.

use super::envelope_head;
use crate::ERASED_SYNC_PAYLOAD;
use crate::compliance_store::{BankScopeStore, SubjectBankSlot};
use crate::copy_owner_fixtures::dead_letter;
use crate::erase_test_support::{local_kms, on_shared_slot, spec, unique};
use crate::journal_seal::journal_seal_tests::sealed_row;
use crate::sqlite::SqliteStore;
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::{EraseStore, Open};
use crate::subject_slot::subject_slot_fixtures::{give_own_key, semantic};
use crate::sync_store::{SyncDeadLetterRow, SyncJournalRow};
use clio_types::ErrorCode;
use serde_json::json;

/// A journal row of `bank` sealed under `slot`, and the dead letter that took
/// the same sealed content.
pub(crate) fn sealed(
    store: &impl EraseStore,
    bank: &str,
    id: &str,
    slot: &str,
) -> (SyncJournalRow, SyncDeadLetterRow) {
    let row = sealed_row(store.keys(), bank, id, slot, &json!({"value": id}));
    let mut letter = dead_letter(bank, id, "persona", None);
    letter.sync_mutation_id = id.to_owned();
    letter.envelope_json = row.content_sealed.clone().unwrap();
    (row, letter)
}

pub(crate) fn append(store: &impl EraseStore, (row, letter): &(SyncJournalRow, SyncDeadLetterRow)) {
    store.journal_append(row).unwrap();
    store.dead_letter_open(letter).unwrap();
}

/// Store copies sealed under the shared slot of `subject` in a bank that has the
/// slot `own`, past the check of a new row.
fn append_shared(
    store: &impl EraseStore,
    copies: &(SyncJournalRow, SyncDeadLetterRow),
    [subject, own]: [&str; 2],
) {
    let name = |slot: &str| {
        store.sql(&format!(
            "UPDATE subject_bank_keys SET slot = '{slot}'
             WHERE bank_id = '{}' AND subject_id = '{subject}'",
            copies.0.bank_id
        ));
    };
    name(subject);
    append(store, copies);
    name(own);
}

/// How many copies of `bank` are blanked, and how many are not.
fn copies(store: &impl EraseStore, bank: &str) -> (usize, usize) {
    let stored = store.strings(
        "SELECT content_sealed FROM sync_mutations WHERE bank_id = $1
         UNION ALL SELECT envelope_json FROM sync_dead_letter WHERE bank_id = $1",
        bank,
    );
    let blanked = stored
        .iter()
        .filter(|copy| *copy == ERASED_SYNC_PAYLOAD)
        .count();
    (blanked, stored.len() - blanked)
}

#[test]
fn the_head_is_the_start_of_an_envelope_of_that_slot_alone() {
    let kms = local_kms();
    for slot in ["plain", r#"quo"te\slash"#, "ünïcode\n", "plain%"] {
        let row = sealed_row(kms.as_ref(), "bank", "id", slot, &json!({}));
        let stored = row.content_sealed.unwrap();
        assert!(stored.starts_with(&envelope_head(slot)), "{stored}");
        assert!(!stored.starts_with(&envelope_head("plai")), "{stored}");
    }
}

/// `old` holds the subject under a live slot of its own and still has copies
/// sealed under the shared slot. The erasure of the shared slot blanks those
/// and no other copy; one that lands after it goes with the next repeat.
pub(crate) fn shared_copies_in_an_own_slot_bank<S: EraseStore + BankScopeStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    let (shared, old) = ("bank-shared", "bank-old");
    let own_slot = give_own_key(&store, old, &subject);
    store.sql(&on_shared_slot(&[shared], &subject));
    for bank in [shared, old] {
        let item = semantic(bank, &subject, "item");
        store.create_memory_item(&item, "agent").unwrap();
    }
    let slots = [subject.as_str(), own_slot.as_str()];
    append_shared(&store, &sealed(&store, old, "before", &subject), slots);
    let late = sealed(&store, old, "late", &subject);
    append(&store, &sealed(&store, old, "own", &own_slot));

    let held = |bank: &str, slot: &str| SubjectBankSlot {
        bank_id: bank.into(),
        slot: slot.into(),
    };
    let mut holders = [
        held(old, &own_slot),
        held(old, &subject),
        held(shared, &subject),
    ];
    holders.sort();
    assert_eq!(store.subject_bank_slots(&subject).unwrap(), holders);
    assert_eq!(
        store.subject_bank_set(shared, &subject).unwrap(),
        [old, shared]
    );
    assert_eq!(store.subject_bank_set(old, &subject).unwrap(), [old]);

    let spec = spec(shared, &subject, "request");
    store.erase_subject(&spec).unwrap();
    assert_eq!(copies(&store, old), (2, 2));
    let item = store.get_memory_item(old, &format!("{old}-item")).unwrap();
    assert!(item.is_some(), "the other bank keeps its key");
    assert_eq!(store.subject_bank_set(shared, &subject).unwrap(), [shared]);

    append_shared(&store, &late, slots);
    assert_eq!(copies(&store, old), (2, 4));
    store.erase_subject(&spec).unwrap();
    assert_eq!(copies(&store, old), (4, 2));
}

/// The erasure of a slot of one bank leaves the copies another bank has sealed
/// under the shared slot.
pub(crate) fn an_own_slot_erasure_keeps_shared_copies<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    let own_slot = give_own_key(&store, "own", &subject);
    append(&store, &sealed(&store, "own", "own", &own_slot));
    append(&store, &sealed(&store, "other", "other", &subject));

    store
        .erase_subject(&spec("own", &subject, "request"))
        .unwrap();

    assert_eq!(copies(&store, "own"), (2, 0));
    assert_eq!(copies(&store, "other"), (0, 2));
}

/// With no row left, a sealed copy or a key in the slot is still content to
/// erase, also a copy whose key this key store never had. A subject with neither
/// is unknown.
pub(crate) fn a_copy_or_a_key_is_content<S: EraseStore>(open: Open<'_, S>) {
    for (copy, key) in [(true, true), (true, false), (false, true), (false, false)] {
        let store = open(local_kms());
        let subject = unique("subject");
        if copy {
            let sealing = if key { &store } else { &open(local_kms()) };
            append(&store, &sealed(sealing, "other", "id", &subject));
        } else if key {
            store.keys().ensure_dek(&subject).unwrap();
        }
        let erased = store.erase_subject(&spec("empty", &subject, "request"));
        if copy || key {
            assert_eq!(erased.unwrap().tombstones_written, 1);
            assert!(store.keys().dek_destroyed(&subject).unwrap());
            assert_eq!(copies(&store, "other"), (if copy { 2 } else { 0 }, 0));
        } else {
            assert_eq!(erased.unwrap_err().code, ErrorCode::NotFound);
        }
    }
}

/// `own` has a key of its own and holds one item sealed under the shared key,
/// as a release from before the per-bank keys writes it. The erasure of `own`
/// destroys the key of `own` alone, so it clears that item; the other bank keeps
/// the shared key and its content.
pub(crate) fn an_own_slot_erasure_clears_content_under_another_key<S: EraseStore>(
    open: Open<'_, S>,
) {
    let store = open(local_kms());
    let subject = unique("subject");
    store.sql(&on_shared_slot(&["other"], &subject));
    let kept = semantic("other", &subject, "item");
    store.create_memory_item(&kept, "agent").unwrap();
    let own_slot = give_own_key(&store, "own", &subject);
    let name = |slot: &str| {
        store.sql(&format!(
            "UPDATE subject_bank_keys SET slot = '{slot}'
             WHERE bank_id = 'own' AND subject_id = '{subject}'"
        ));
    };
    name(&subject);
    let late = semantic("own", &subject, "late");
    store.create_memory_item(&late, "agent").unwrap();
    name(&own_slot);
    let item = semantic("own", &subject, "item");
    store.create_memory_item(&item, "agent").unwrap();
    let sealed = "SELECT content_ciphertext FROM items
         WHERE bank_id = $1 AND content_ciphertext IS NOT NULL ORDER BY id";
    let under = |bank: &str, slot: &str| {
        let head = envelope_head(slot);
        let stored = store.strings(sealed, bank);
        stored.iter().filter(|raw| raw.starts_with(&head)).count()
    };
    assert_eq!((under("own", &own_slot), under("own", &subject)), (1, 1));

    store
        .erase_subject(&spec("own", &subject, "request"))
        .unwrap();

    assert_eq!(under("own", &subject), 0, "content under the shared key");
    assert!(!store.keys().dek_destroyed(&subject).unwrap());
    assert_eq!(under("other", &subject), 1, "the other bank keeps its item");
}

fn in_memory(kms: std::sync::Arc<dyn crate::DekProvider>) -> SqliteStore {
    SqliteStore::open_in_memory(kms).unwrap()
}

#[test]
fn a_shared_erasure_blanks_shared_copies_in_a_bank_with_its_own_slot() {
    shared_copies_in_an_own_slot_bank(&in_memory);
}

#[test]
fn an_erasure_of_one_bank_keeps_copies_under_the_shared_slot() {
    an_own_slot_erasure_keeps_shared_copies(&in_memory);
}

#[test]
fn an_erasure_of_one_bank_clears_its_content_under_another_key() {
    an_own_slot_erasure_clears_content_under_another_key(&in_memory);
}

#[test]
fn a_sealed_copy_or_a_held_key_is_erasable_without_rows() {
    a_copy_or_a_key_is_content(&in_memory);
}
