// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `BankScopeStore` dispatch tests: reading
//! the live erasure bank set through a `dyn` trait object on each backend.
//!
//! ## Owns
//! - The bank-set scenario: items across banks plus the requesting bank
//! - The bank set of each slot when one bank has a slot of its own
//!
//! ## Does not own
//! - Test fixtures or the erasure transaction (`erase_test_support`, `*_erase`)
//!
//! ## Boundary
//!
//! Changes to the bank-set scenario should normally require changes here.
//! Changes to the erasure transaction should not.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::{BankScopeStore, SubjectBankSlot};
use crate::dek::{DekProvider, LocalDevKms};
use crate::erase_test_support::{memory_item, on_shared_slot, unique};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, give_own_key};
use std::sync::Arc;

fn seed_subject_items(store: &dyn Store, banks: &[String], subject: &str) {
    for bank in banks {
        let id = unique("bank-scope-item");
        store
            .create_memory_item(&memory_item(bank, &id, subject), "tester")
            .unwrap();
    }
}

/// The bank set is every bank holding the subject's items plus the requesting
/// bank, sorted, read through the trait object.
fn run_bank_scope(store: &(impl SlotStore + BankScopeStore)) {
    let subject = unique("bank-scope-subject");
    let bank_a = unique("bank-scope-a");
    let bank_b = unique("bank-scope-b");
    let requesting = unique("bank-scope-req");
    store.sql(&on_shared_slot(&[&bank_a, &bank_b], &subject));
    seed_subject_items(store, &[bank_a.clone(), bank_b.clone()], &subject);

    let scoped: &dyn BankScopeStore = store;
    let mut holders = vec![bank_a.clone(), bank_b.clone()];
    holders.sort();
    assert_eq!(
        scoped.subject_bank_set(&requesting, &subject).unwrap(),
        holders
    );
    assert!(
        scoped
            .subject_bank_set(&requesting, &unique("bank-scope-none"))
            .unwrap()
            .is_empty(),
        "no bank holds an unknown subject"
    );
    let mut expected = vec![bank_a, bank_b, requesting.clone()];
    expected.sort();
    assert_eq!(
        scoped.erase_bank_set(&requesting, &subject).unwrap(),
        expected
    );
}

#[test]
fn sqlite_bank_scope_lists_every_affected_bank() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    run_bank_scope(&store);
}

#[test]
fn postgres_bank_scope_lists_every_affected_bank() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = PostgresStore::open(&url, kms).unwrap_or_else(|e| panic!("postgres required: {e}"));
    run_bank_scope(&store);
}

/// A requesting bank that already holds a subject item is kept once, and a bank
/// holding only another subject stays out of the set.
fn run_bank_scope_duplicate_and_other_subject(store: &(impl SlotStore + BankScopeStore)) {
    let subject = unique("bank-scope-subject");
    let bank_a = unique("bank-scope-a");
    let requesting = unique("bank-scope-req");
    let other_subject = unique("bank-scope-subject-other");
    let bank_other = unique("bank-scope-other");
    store.sql(&on_shared_slot(&[&bank_a, &requesting], &subject));
    seed_subject_items(store, &[bank_a.clone(), requesting.clone()], &subject);
    seed_subject_items(store, std::slice::from_ref(&bank_other), &other_subject);

    let scoped: &dyn BankScopeStore = store;
    let mut expected = vec![bank_a, requesting.clone()];
    expected.sort();
    assert_eq!(
        scoped.erase_bank_set(&requesting, &subject).unwrap(),
        expected
    );
}

#[test]
fn sqlite_bank_scope_keeps_requesting_bank_once_and_excludes_other_subject() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    run_bank_scope_duplicate_and_other_subject(&store);
}

#[test]
fn postgres_bank_scope_keeps_requesting_bank_once_and_excludes_other_subject() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = PostgresStore::open(&url, kms).unwrap_or_else(|e| panic!("postgres required: {e}"));
    run_bank_scope_duplicate_and_other_subject(&store);
}

/// Two banks on the shared slot and one with a slot of its own: every holder is
/// listed with its slot. Returns the bank set of a bank on the shared slot and
/// the one of the bank with its own slot, by the names `shared`, `other`, `own`.
fn run_bank_slots(store: &(impl SlotStore + BankScopeStore)) -> [Vec<&'static str>; 2] {
    let subject = unique("bank-slot-subject");
    let names = ["shared", "other", "own"];
    let banks = names.map(|name| unique(&format!("bank-slot-{name}")));
    let slot = give_own_key(store, &banks[2], &subject);
    store.sql(&on_shared_slot(&[&banks[0], &banks[1]], &subject));
    seed_subject_items(store, &banks, &subject);

    let mut expected: Vec<SubjectBankSlot> = banks
        .iter()
        .zip([&subject, &subject, &slot])
        .map(|(bank, slot)| SubjectBankSlot {
            bank_id: bank.clone(),
            slot: slot.clone(),
        })
        .collect();
    expected.sort_by(|a, b| a.bank_id.cmp(&b.bank_id));
    let scoped: &dyn BankScopeStore = store;
    assert_eq!(scoped.subject_bank_slots(&subject).unwrap(), expected);
    [&banks[0], &banks[2]].map(|from| {
        let held = scoped.subject_bank_set(from, &subject).unwrap();
        assert_eq!(scoped.erase_bank_set(from, &subject).unwrap(), held);
        let mut held: Vec<&str> = (0..3)
            .filter(|i| held.contains(&banks[*i]))
            .map(|i| names[i])
            .collect();
        held.sort_unstable();
        held
    })
}

/// A bank with a slot of its own is erased alone and is not part of the set of
/// the shared slot.
#[test]
fn sqlite_bank_scope_keeps_each_slot_apart() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    assert_eq!(
        run_bank_slots(&store),
        [vec!["other", "shared"], vec!["own"]]
    );
}

#[test]
fn postgres_bank_scope_keeps_each_slot_apart() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = PostgresStore::open(&url, kms).unwrap_or_else(|e| panic!("postgres required: {e}"));
    assert_eq!(
        run_bank_slots(&store),
        [vec!["other", "shared"], vec!["own"]]
    );
}
