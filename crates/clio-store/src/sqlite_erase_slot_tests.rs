// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that an erasure destroys the slot its
//! bank uses for the subject, and reaches only the banks on that slot.
//!
//! ## Owns
//! - One bank erased under a slot of its own, once and over a retry
//! - Banks on the shared slot erased beside a bank with a slot of its own
//! - The answer for a bank that holds nothing of the subject
//! - One SQLite run of each scenario
//!
//! ## Does not own
//! - The sync copies and the push feed (`sqlite_erase_slot_copies_tests`)
//! - The PostgreSQL runs (`postgres_erase::slot`)
//! - What a purge removes in one bank (`sqlite_erase_purge_tests`)
//!
//! ## Boundary
//!
//! Changes to which slot or which banks an erasure reaches should normally
//! update tests here.
//!
//! Test-only. Never compiled into production builds.

use super::sqlite_erase_slot_fixtures::{EraseStore, Open, fill, name_shared_slot};
use crate::compliance_store::erase_crash_window_fixtures::{DestroyWindow, Scratch};
use crate::compliance_store::{ComplianceTombstoneView, SubjectEraseOutcome};
use crate::dek::DekProvider;
use crate::erase_key::ERASE_KEY_STORE_REFUSAL;
use crate::erase_test_support::{
    as_released, local_kms, on_shared_slot, persona_with_context, seed, spec, unique,
};
use crate::erasure_plan::{DeniedSlot, FoundContent};
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::{
    NO_REFS, give_own_key, semantic, shared_refs, shred_shared_key,
};
use crate::subject_slot::subject_slot_tests::assert_values_read_back;
use clio_types::{AmError, ErrorCode};
use std::sync::Arc;
use std::sync::atomic::Ordering;

fn in_memory(kms: Arc<dyn DekProvider>) -> SqliteStore {
    SqliteStore::open_in_memory(kms).unwrap()
}

const ITEMS: &str = "SELECT id FROM items WHERE bank_id = $1 ORDER BY id";

fn erase(
    store: &impl EraseStore,
    bank: &str,
    subject: &str,
) -> Result<SubjectEraseOutcome, AmError> {
    store.erase_subject(&spec(bank, subject, "request"))
}

/// The status of the key row of the pair, empty without one.
fn own_status(store: &impl EraseStore, bank: &str) -> Vec<String> {
    let status = "SELECT status FROM subject_bank_keys WHERE bank_id = $1";
    store.strings(status, bank)
}

/// `bank` holds the subject under `slot`, with a live key: every value reads
/// back and a new write is accepted.
fn assert_live(store: &impl EraseStore, bank: &str, subject: &str) {
    assert_values_read_back(store, bank);
    assert!(!store.subject_dek_destroyed(bank, subject).unwrap());
    let late = semantic(bank, subject, &unique("late"));
    store.create_memory_item(&late, "agent").unwrap();
    assert!(store.get_memory_item(bank, &late.id).unwrap().is_some());
}

/// `bank` keeps no readable value and no purged row of the subject, and takes
/// no new write of it.
fn assert_erased(store: &impl EraseStore, bank: &str, subject: &str) {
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
fn two_own_banks(store: &impl EraseStore, subject: &str) -> ([String; 2], [String; 2]) {
    let banks = ["bank-a", "bank-b"].map(str::to_owned);
    let slots = [&banks[0], &banks[1]].map(|bank| give_own_key(store, bank, subject));
    for bank in &banks {
        fill(store, bank, subject);
    }
    (banks, slots)
}

pub(crate) fn own_slot_alone<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    let ([a, b], [slot_a, slot_b]) = two_own_banks(&store, &subject);
    for bank in [&a, &b] {
        seed(&store, bank, &subject);
    }
    let (items_a, rows_b) = (store.strings(ITEMS, &a), store.bank_rows(&b));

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
        store.bank_rows(&b),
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
    store: &impl EraseStore,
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
///
/// `store` destroys its keys through `window`.
pub(crate) fn interrupted_own_slot<S: EraseStore>(
    open: Open<'_, S>,
    store: &S,
    window: &DestroyWindow,
) {
    window.refuse_until.store(1, Ordering::SeqCst);
    let subject = unique("subject");
    let once = open(local_kms());
    let ([a, _], _) = two_own_banks(&once, &subject);
    let outcome = erase(&once, &a, &subject).unwrap();
    let expected = reported(&once, &a, outcome);

    let ([a, b], [slot_a, _]) = two_own_banks(store, &subject);
    let rows_b = store.bank_rows(&b);

    let stopped = erase(store, &a, &subject).unwrap_err();
    assert_eq!(stopped.code, ErrorCode::Internal);
    assert_eq!(own_status(store, &a), ["shredded"]);
    assert!(!store.keys().dek_destroyed(&slot_a).unwrap());
    assert_eq!(store.list_tombstones(&a).unwrap().first(), None);
    let refused = store.create_memory_item(&semantic(&a, &subject, "late"), "agent");
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);

    let outcome = erase(store, &a, &subject).unwrap();
    assert_eq!(reported(store, &a, outcome), expected);
    assert_eq!(window.destroy_calls.load(Ordering::SeqCst), 2);
    assert_erased(store, &a, &subject);
    assert_eq!(store.bank_rows(&b), rows_b);
    assert_live(store, &b, &subject);
}

/// A provider that destroys the key of the slot and then reports a failure: the
/// retry reads the marker of that slot and is not stopped by the next refusal.
pub(crate) fn retry_over_a_destroyed_slot<S: EraseStore>(open: Open<'_, S>) {
    let window = DestroyWindow::failing_after_once(1);
    let store = open(window.as_provider());
    let subject = unique("subject");
    let ([a, _], _) = two_own_banks(&store, &subject);

    erase(&store, &a, &subject).unwrap_err();
    window.fail_after.store(2, Ordering::SeqCst);
    let outcome = erase(&store, &a, &subject).unwrap();
    assert_eq!(outcome.item_ids, store.strings(ITEMS, &a));
}

pub(crate) fn every_bank_on_the_shared_slot<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    let [a, b, named] = ["bank-a", "bank-b", "bank-named"];
    store.sql(&on_shared_slot(&[a, b, named], &subject));
    for bank in [a, b, named] {
        fill(&store, bank, &subject);
    }
    // Two banks as a released store has them. A key row of the pair can name
    // the shared slot too.
    store.sql(&as_released(&subject));
    name_shared_slot(&store, named, &subject);
    let items: Vec<String> = [a, b, named]
        .iter()
        .flat_map(|bank| store.strings(ITEMS, bank))
        .collect();

    let found = store.check_found(a, &subject, a, false).unwrap();
    let mut decided = spec(a, &subject, "request");
    decided.slot = Some(DeniedSlot {
        slot: &subject,
        value_banks: &found.value_banks,
    });
    let outcome = store.erase_subject(&decided).unwrap();

    assert_eq!(outcome.item_ids, items);
    for bank in [a, b, named] {
        assert_erased(&store, bank, &subject);
    }
    assert_eq!(shared_refs(&store, &subject), ["shredded"]);
    assert_eq!(own_status(&store, named), ["shredded"]);
}

pub(crate) fn shared_and_own_slot_apart<S: EraseStore>(open: Open<'_, S>) {
    for own_first in [false, true] {
        let store = open(local_kms());
        let subject = unique("subject");
        let (shared, own) = ("bank-shared", "bank-own");
        give_own_key(&store, own, &subject);
        store.sql(&on_shared_slot(&[shared], &subject));
        for bank in [shared, own] {
            fill(&store, bank, &subject);
        }
        let (first, second) = if own_first {
            (own, shared)
        } else {
            (shared, own)
        };
        let (rows, refs) = (store.bank_rows(second), shared_refs(&store, &subject));

        erase(&store, first, &subject).unwrap();

        assert_erased(&store, first, &subject);
        assert_eq!(store.bank_rows(second), rows, "{first} erased first");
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
pub(crate) fn subject_of_another_bank<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    let holder = "bank-holder";
    give_own_key(&store, holder, &subject);
    fill(&store, holder, &subject);
    let rows = store.bank_rows(holder);

    let held = erase(&store, "bank-empty", &subject).unwrap_err();
    let unknown = erase(&store, "bank-empty", "nobody").unwrap_err();

    assert_eq!(held.code, ErrorCode::NotFound);
    assert_eq!(unknown.code, held.code);
    assert_eq!(unknown.message, held.message.replace(&subject, "nobody"));
    assert_eq!(store.bank_rows(holder), rows);
    assert_eq!(shared_refs(&store, &subject), NO_REFS);
}

/// The question a caller asks before it records a denial has the answer of the
/// erasure. Persona context counts for the bank the request names, when the subject
/// owns something there or the caller allows an unknown subject.
pub(crate) fn check_before_a_denial<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    let (holder, empty) = ("bank-holder", "bank-empty");
    give_own_key(&store, holder, &subject);

    let asked = |bank, id, request_bank, allow| {
        store
            .check_found(bank, id, request_bank, allow)
            .and_then(|found| found.require(id))
    };
    let taken = |bank: &str| FoundContent {
        value_banks: vec![bank.to_owned()],
        ..FoundContent::default()
    };

    assert_eq!(
        asked(holder, &subject, holder, false).unwrap(),
        taken(holder)
    );
    for id in [subject.as_str(), "nobody"] {
        let refused = asked(empty, id, empty, false).unwrap_err();
        let erased = erase(&store, empty, id).unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound);
        assert_eq!(refused.message, erased.message);
    }

    for bank in [holder, empty] {
        store
            .put_stable_entry(&persona_with_context(bank), "agent")
            .unwrap();
    }
    assert_eq!(
        asked(holder, &subject, holder, false).unwrap(),
        taken(holder)
    );
    assert_eq!(asked(empty, "nobody", empty, true).unwrap(), taken(empty));
    let kept = asked(empty, "nobody", empty, false).unwrap_err();
    assert_eq!(kept.code, ErrorCode::NotFound);
    assert!(kept.message.contains("--allow-unknown-subject"), "{kept:?}");
    let other = asked(empty, "nobody", holder, true).unwrap_err();
    assert_eq!(other.code, ErrorCode::NotFound);
    assert!(
        !other.message.contains("--allow-unknown-subject"),
        "{other:?}"
    );
}

/// The live key row of the pair names a slot this key store never held: the
/// erasure is refused before it changes a row.
pub(crate) fn slot_of_another_key_store<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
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
pub(crate) fn slot_with_one_live_key_row<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    let bank = "bank-named";
    shred_shared_key(&store, &subject);
    name_shared_slot(&store, bank, &subject);
    store.keys().ensure_dek("another-subject").unwrap();

    let refused = erase(&store, bank, &subject).unwrap_err();

    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(refused.message, ERASE_KEY_STORE_REFUSAL);
    assert_eq!(own_status(&store, bank), ["active"]);
}

#[test]
fn an_erasure_under_an_own_slot_leaves_the_other_bank_untouched() {
    own_slot_alone(&in_memory);
}

#[test]
fn an_interrupted_erasure_under_an_own_slot_completes_on_a_retry() {
    let scratch = Scratch::new();
    let window = DestroyWindow::on_disk(&scratch.db());
    let store = SqliteStore::open(&scratch.db(), window.as_provider()).unwrap();
    interrupted_own_slot(&in_memory, &store, &window);
}

#[test]
fn a_retry_over_a_destroyed_own_slot_completes() {
    retry_over_a_destroyed_slot(&in_memory);
}

#[test]
fn an_erasure_under_the_shared_slot_covers_every_bank_on_it() {
    every_bank_on_the_shared_slot(&in_memory);
}

#[test]
fn the_shared_slot_and_an_own_slot_are_erased_apart() {
    shared_and_own_slot_apart(&in_memory);
}

#[test]
fn a_subject_of_another_bank_is_answered_like_an_unknown_one() {
    subject_of_another_bank(&in_memory);
}

#[test]
fn a_check_before_a_denial_has_the_answer_of_the_erasure() {
    check_before_a_denial(&in_memory);
}

#[test]
fn an_own_slot_of_another_key_store_is_refused() {
    slot_of_another_key_store(&in_memory);
}

#[test]
fn a_slot_with_one_live_key_row_is_not_already_erased() {
    slot_with_one_live_key_row(&in_memory);
}
