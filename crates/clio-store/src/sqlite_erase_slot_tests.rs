// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a SQLite erasure destroys the
//! slot its bank uses for the subject, and reaches only the banks on that slot.
//!
//! ## Owns
//! - One bank erased under a slot of its own, once and over a retry
//! - Banks on the shared slot erased beside a bank with a slot of its own
//! - The answer for a bank that holds nothing of the subject
//!
//! ## Does not own
//! - The sync copies and the push feed (`sqlite_erase_slot_copies_tests`)
//! - What a purge removes in one bank (`sqlite_erase_purge_tests`)
//!
//! ## Boundary
//!
//! Changes to which slot or which banks an erasure reaches should normally
//! update tests here.
//!
//! Test-only. Never compiled into production builds.

use super::sqlite_erase_slot_fixtures::{bank_rows, fill, name_shared_slot};
use crate::compliance_store::erase_crash_window_fixtures::{DestroyWindow, Scratch};
use crate::compliance_store::{
    ComplianceStore, ComplianceTombstoneView, ERASE_KEY_STORE_REFUSAL, SubjectEraseOutcome,
};
use crate::erase_test_support::{local_kms, seed, spec, unique};
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{
    NO_REFS, SlotStore, give_own_key, semantic, shared_refs, shred_shared_key,
};
use crate::subject_slot::subject_slot_tests::assert_values_read_back;
use clio_types::{AmError, ErrorCode};
use std::sync::atomic::Ordering;

const ITEMS: &str = "SELECT id FROM items WHERE bank_id = $1 ORDER BY id";

fn store() -> SqliteStore {
    SqliteStore::open_in_memory(local_kms()).unwrap()
}

fn erase(store: &SqliteStore, bank: &str, subject: &str) -> Result<SubjectEraseOutcome, AmError> {
    store.erase_subject(&spec(bank, subject, "request"))
}

/// The status of the key row of the pair, empty without one.
fn own_status(store: &SqliteStore, bank: &str) -> Vec<String> {
    let status = "SELECT status FROM subject_bank_keys WHERE bank_id = $1";
    store.strings(status, bank)
}

/// `bank` holds the subject under `slot`, with a live key: every value reads
/// back and a new write is accepted.
fn assert_live(store: &SqliteStore, bank: &str, subject: &str) {
    assert_values_read_back(store, bank);
    assert!(!store.subject_dek_destroyed(bank, subject).unwrap());
    let late = semantic(bank, subject, &unique("late"));
    store.create_memory_item(&late, "agent").unwrap();
    assert!(store.get_memory_item(bank, &late.id).unwrap().is_some());
}

/// `bank` keeps no readable value and no purged row of the subject, and takes
/// no new write of it.
fn assert_erased(store: &SqliteStore, bank: &str, subject: &str) {
    assert!(store.subject_dek_destroyed(bank, subject).unwrap());
    let items = store.strings(ITEMS, bank);
    assert_ne!(items, NO_REFS);
    for id in items {
        let read = store.get_memory_item(bank, &id).unwrap_err();
        assert_eq!(read.code, ErrorCode::ErasedSubject, "{id}");
    }
    for table in [
        "beliefs",
        "triples",
        "task_records",
        "failure_records",
        "assoc_edges",
    ] {
        let left = format!("SELECT id FROM {table} WHERE bank_id = $1");
        assert_eq!(store.strings(&left, bank), NO_REFS, "{table}");
    }
    let persona = "SELECT context_cipher FROM persona_stable_entries
         WHERE bank_id = $1 AND context_cipher IS NOT NULL";
    assert_eq!(store.strings(persona, bank), NO_REFS);
    let refused = store.create_memory_item(&semantic(bank, subject, "late"), "agent");
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
}

/// Two banks that each hold `subject` under a slot of their own.
fn two_own_banks(store: &SqliteStore, subject: &str) -> ([String; 2], [String; 2]) {
    let banks = ["bank-a", "bank-b"].map(str::to_owned);
    let slots = [&banks[0], &banks[1]].map(|bank| give_own_key(store, bank, subject));
    for bank in &banks {
        fill(store, bank, subject);
    }
    (banks, slots)
}

#[test]
fn an_erasure_under_an_own_slot_leaves_the_other_bank_untouched() {
    let store = store();
    let subject = unique("subject");
    let ([a, b], [slot_a, slot_b]) = two_own_banks(&store, &subject);
    for bank in [&a, &b] {
        seed(&store, bank, &subject);
    }
    let (items_a, rows_b) = (store.strings(ITEMS, &a), bank_rows(&store, &b));

    let outcome = erase(&store, &a, &subject).unwrap();

    assert_eq!(outcome.item_ids, items_a);
    assert_eq!(outcome.tombstones_written, items_a.len());
    assert_eq!(
        store.read_tombstones(&a, "request").unwrap().len(),
        items_a.len()
    );
    assert_erased(&store, &a, &subject);
    assert_eq!(own_status(&store, &a), ["shredded"]);
    assert!(store.keys().dek_destroyed(&slot_a).unwrap());

    assert_eq!(
        bank_rows(&store, &b),
        rows_b,
        "no row of the other bank moves"
    );
    assert!(!store.keys().dek_destroyed(&slot_b).unwrap());
    assert_live(&store, &b, &subject);
    assert_eq!(shared_refs(&store, &subject), NO_REFS);
}

/// What an erasure reports and records, without the counts of rows an attempt
/// cleared: a retry finds those rows gone.
fn reported(
    store: &SqliteStore,
    bank: &str,
    outcome: SubjectEraseOutcome,
) -> (SubjectEraseOutcome, Vec<ComplianceTombstoneView>) {
    let reported = SubjectEraseOutcome {
        vectors_purged: 0,
        assoc_edges_purged: 0,
        memtree_nodes_purged: 0,
        triples_purged: 0,
        derived_items_purged: 0,
        persona_context_rows_purged: 0,
        ..outcome
    };
    (reported, store.list_tombstones(bank).unwrap())
}

/// The erasure stops after the marker commit and is retried: the marker of the
/// slot is durable before the key goes, the bank is closed in between, and the
/// retry ends where one run ends.
#[test]
fn an_interrupted_erasure_under_an_own_slot_completes_on_a_retry() {
    let subject = unique("subject");
    let once = store();
    let ([a, _], _) = two_own_banks(&once, &subject);
    let outcome = erase(&once, &a, &subject).unwrap();
    let expected = reported(&once, &a, outcome);

    let scratch = Scratch::new();
    let window = DestroyWindow::on_disk(&scratch.db());
    window.refuse_until.store(1, Ordering::SeqCst);
    let store = SqliteStore::open(&scratch.db(), window.as_provider()).unwrap();
    let ([a, b], [slot_a, _]) = two_own_banks(&store, &subject);
    let rows_b = bank_rows(&store, &b);

    let stopped = erase(&store, &a, &subject).unwrap_err();
    assert_eq!(stopped.code, ErrorCode::Internal);
    assert_eq!(own_status(&store, &a), ["shredded"]);
    assert!(!store.keys().dek_destroyed(&slot_a).unwrap());
    assert_eq!(store.list_tombstones(&a).unwrap().first(), None);
    let refused = store.create_memory_item(&semantic(&a, &subject, "late"), "agent");
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);

    let outcome = erase(&store, &a, &subject).unwrap();
    assert_eq!(reported(&store, &a, outcome), expected);
    assert_eq!(window.destroy_calls.load(Ordering::SeqCst), 2);
    assert_erased(&store, &a, &subject);
    assert_eq!(bank_rows(&store, &b), rows_b);
    assert_live(&store, &b, &subject);
}

/// A provider that destroys the key of the slot and then reports a failure: the
/// retry reads the marker of that slot and is not stopped by the next refusal.
#[test]
fn a_retry_over_a_destroyed_own_slot_completes() {
    let window = DestroyWindow::failing_after_once(1);
    let store = SqliteStore::open_in_memory(window.as_provider()).unwrap();
    let subject = unique("subject");
    let ([a, _], _) = two_own_banks(&store, &subject);

    erase(&store, &a, &subject).unwrap_err();
    window.fail_after.store(2, Ordering::SeqCst);
    let outcome = erase(&store, &a, &subject).unwrap();
    assert_eq!(outcome.item_ids, store.strings(ITEMS, &a));
}

#[test]
fn an_erasure_under_the_shared_slot_covers_every_bank_on_it() {
    let store = store();
    let subject = unique("subject");
    let [a, b, named] = ["bank-a", "bank-b", "bank-named"];
    // A key row of the pair can name the shared slot too.
    name_shared_slot(&store, named, &subject);
    for bank in [a, b, named] {
        fill(&store, bank, &subject);
    }
    let items: Vec<String> = [a, b, named]
        .iter()
        .flat_map(|bank| store.strings(ITEMS, bank))
        .collect();

    let outcome = erase(&store, a, &subject).unwrap();

    assert_eq!(outcome.item_ids, items);
    for bank in [a, b, named] {
        assert_erased(&store, bank, &subject);
    }
    assert_eq!(shared_refs(&store, &subject), ["shredded"]);
    assert_eq!(own_status(&store, named), ["shredded"]);
}

#[test]
fn the_shared_slot_and_an_own_slot_are_erased_apart() {
    for own_first in [false, true] {
        let store = store();
        let subject = unique("subject");
        let (shared, own) = ("bank-shared", "bank-own");
        give_own_key(&store, own, &subject);
        for bank in [shared, own] {
            fill(&store, bank, &subject);
        }
        let (first, second) = if own_first {
            (own, shared)
        } else {
            (shared, own)
        };
        let (rows, refs) = (bank_rows(&store, second), shared_refs(&store, &subject));

        erase(&store, first, &subject).unwrap();

        assert_erased(&store, first, &subject);
        assert_eq!(bank_rows(&store, second), rows, "{first} erased first");
        assert_live(&store, second, &subject);
        if own_first {
            assert_eq!(shared_refs(&store, &subject), refs);
        }

        // The erased bank is not reported again by the other erasure.
        let items = store.strings(ITEMS, second);
        let outcome = store
            .erase_subject(&spec(second, &subject, "request-2"))
            .unwrap();
        assert_eq!(outcome.item_ids, items);
        assert_erased(&store, second, &subject);
    }
}

/// A bank that holds nothing of a subject answers the same whether another bank
/// holds it under a slot of its own or no bank does.
#[test]
fn a_subject_of_another_bank_is_answered_like_an_unknown_one() {
    let store = store();
    let subject = unique("subject");
    let holder = "bank-holder";
    give_own_key(&store, holder, &subject);
    fill(&store, holder, &subject);
    let rows = bank_rows(&store, holder);

    let held = erase(&store, "bank-empty", &subject).unwrap_err();
    let unknown = erase(&store, "bank-empty", "nobody").unwrap_err();

    assert_eq!(held.code, ErrorCode::NotFound);
    assert_eq!(unknown.code, held.code);
    assert_eq!(unknown.message, held.message.replace(&subject, "nobody"));
    assert_eq!(bank_rows(&store, holder), rows);
    assert_eq!(shared_refs(&store, &subject), NO_REFS);
}

/// The live key row of the pair names a slot this key store never held: the
/// erasure is refused before it changes a row.
#[test]
fn an_own_slot_of_another_key_store_is_refused() {
    let store = store();
    let subject = unique("subject");
    let bank = "bank-a";
    give_own_key(&store, bank, &subject);
    store.keys().ensure_dek(&subject).unwrap();

    let refused = erase(&store, bank, &subject).unwrap_err();

    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(refused.message, ERASE_KEY_STORE_REFUSAL);
    assert_eq!(own_status(&store, bank), ["active"]);
}

/// Two key rows name one slot and only one is marked erased: the slot still has
/// a live row, so the erasure needs the key store that holds it.
#[test]
fn a_slot_with_one_live_key_row_is_not_already_erased() {
    let store = store();
    let subject = unique("subject");
    let bank = "bank-named";
    name_shared_slot(&store, bank, &subject);
    shred_shared_key(&store, &subject);
    store.keys().ensure_dek("another-subject").unwrap();

    let refused = erase(&store, bank, &subject).unwrap_err();

    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(refused.message, ERASE_KEY_STORE_REFUSAL);
    assert_eq!(own_status(&store, bank), ["active"]);
}
