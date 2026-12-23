// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that every SQLite write of subject
//! content uses the slot and the key row of the bank and subject.
//!
//! ## Owns
//! - The assertions on stored envelopes, key rows, refusals, and read-back
//!
//! ## Does not own
//! - The write set (`subject_slot_fixtures`)
//! - Guards of writes that seal nothing (`subject_slot_guard_tests`)
//! - Slot names (`bank_slot_tests`)
//!
//! ## Boundary
//!
//! Changes to which slot or key row a write uses should normally update tests
//! here.
//!
//! Test-only. Never compiled into production builds.

use super::begin_subject_write;
use super::subject_slot_fixtures::{
    LATER, NO_REFS, Outcome, all_writes, envelope_slots, envelopes, give_own_key, seed, semantic,
    shared_refs, shred_own_key, shred_shared_key, strings,
};
use crate::batch_test_support_tests::store;
use crate::belief_store::BeliefStore;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::ErrorCode;

fn assert_all_stored(outcomes: Vec<Outcome>) {
    for (name, outcome) in outcomes {
        outcome.unwrap_or_else(|err| panic!("{name}: {err}"));
    }
}

fn assert_all_refused(outcomes: Vec<Outcome>, slot: &str) {
    let accepted: Vec<String> = outcomes
        .into_iter()
        .filter_map(|(name, outcome)| match outcome {
            Err(err) if err.code == ErrorCode::ErasedSubject && !err.message.contains(slot) => None,
            other => Some(format!("{name}: {other:?}")),
        })
        .collect();
    assert_eq!(accepted, Vec::<String>::new());
}

fn assert_values_read_back(store: &SqliteStore, bank: &str) {
    for id in strings(store, "SELECT id FROM items WHERE bank_id = ?1", bank) {
        let read = store.get_memory_item(bank, &id).unwrap().expect("item");
        assert!(read.snapshot.is_some() && read.gist.is_some(), "{id}");
    }
    for id in strings(store, "SELECT id FROM beliefs WHERE bank_id = ?1", bank) {
        let read = store.get_belief(bank, &id).unwrap().expect("belief");
        assert!(read.context.is_some(), "{id}");
        assert!(read.proposition.starts_with("proposition "), "{id}");
    }
    for id in ["triple", "batch-triple"] {
        let edge = store
            .get_triple_impl(bank, &format!("edge-{bank}-{id}"))
            .unwrap()
            .expect("edge");
        assert_eq!(edge.object, "o");
    }
    let history = crate::history_store::HistoryStore::task_history(store, bank, "task-a", 10);
    let versions = history.unwrap();
    assert_eq!(versions.len(), 2);
    assert!(versions.iter().all(|task| task.steps == ["run tests"]));
    for id in strings(
        store,
        "SELECT id FROM failure_records WHERE bank_id = ?1",
        bank,
    ) {
        let read = crate::history_store::HistoryStore::get_failure(store, bank, &id);
        assert_eq!(read.unwrap().expect("failure").lesson, "read the fixture");
    }
}

#[test]
fn a_bank_without_its_own_key_uses_the_shared_slot_and_row() {
    let store = store();
    let (bank, subject) = (unique("b-shared"), unique("s-shared"));
    seed(&store, &bank, &subject);
    assert_all_stored(all_writes(&store, &bank, &subject));

    let slots = envelope_slots(&store, &bank);
    assert!(slots.iter().all(|slot| *slot == subject), "{slots:?}");
    let live = store.kms().ensure_dek(&subject).unwrap();
    assert_eq!(shared_refs(&store, &subject), [live]);
    let own = "SELECT slot FROM subject_bank_keys WHERE bank_id = ?1";
    assert!(strings(&store, own, &bank).is_empty(), "no row is created");
    assert_values_read_back(&store, &bank);
}

#[test]
fn a_bank_with_its_own_key_seals_every_write_under_it() {
    let store = store();
    let (bank, subject) = (unique("b-own"), unique("s-own"));
    let slot = give_own_key(&store, &bank, &subject);
    seed(&store, &bank, &subject);
    assert_all_stored(all_writes(&store, &bank, &subject));

    let slots = envelope_slots(&store, &bank);
    assert!(slots.iter().all(|named| *named == slot), "{slots:?}");
    let live = store.kms().ensure_dek(&slot).unwrap();
    let own = "SELECT dek_ref FROM subject_bank_keys WHERE bank_id = ?1";
    assert_eq!(strings(&store, own, &bank), [live]);
    assert_eq!(shared_refs(&store, &subject), NO_REFS);
    assert_values_read_back(&store, &bank);
}

#[test]
fn an_erased_own_key_refuses_every_write_of_that_bank_only() {
    let store = store();
    let (bank, other) = (unique("b-erased"), unique("b-other"));
    let subject = unique("s-erased");
    let slot = give_own_key(&store, &bank, &subject);
    seed(&store, &bank, &subject);
    let before = envelope_slots(&store, &bank).len();
    shred_own_key(&store, &bank, &subject);
    assert_all_refused(all_writes(&store, &bank, &subject), &slot);
    assert_eq!(envelope_slots(&store, &bank).len(), before);
    assert_eq!(shared_refs(&store, &subject), NO_REFS);

    seed(&store, &other, &subject);
    assert_all_stored(all_writes(&store, &other, &subject));
    shred_shared_key(&store, &subject);
    let refused = store.create_memory_item_impl(&semantic(&other, &subject, "late"), "agent");
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
}

#[test]
fn a_marked_shared_row_stops_every_write_of_a_bank_without_its_own() {
    // An interrupted erasure: the shared row is marked and its key is live.
    let store = store();
    let (bank, subject) = (unique("b-marked"), unique("s-marked"));
    seed(&store, &bank, &subject);
    let unit_id = format!("hub-distill:{bank}:revised");
    let unit = store.get_distilled_unit_impl(&bank, &unit_id).unwrap();
    let unit = unit.expect("seeded unit");
    let stored = envelopes(&store, &bank);
    shred_shared_key(&store, &subject);

    for (name, outcome) in all_writes(&store, &bank, &subject) {
        let code = outcome.expect_err(name).code;
        assert_eq!(code, ErrorCode::ErasedSubject, "{name}");
    }
    // A new projection is not refused: the unit is dead and stays as it was.
    let mut stale = unit.clone();
    stale.stale_reason = Some(crate::distilled_unit::STALE_SOURCE_REMOVED.to_owned());
    stale.stale_at = Some(LATER.into());
    store.update_distilled_unit_impl(&stale, "agent").unwrap();
    let applied = store.update_distilled_unit_if_unchanged_impl(&unit, &stale, "agent");
    assert!(!applied.unwrap());
    let kept = store.get_distilled_unit_impl(&bank, &unit_id).unwrap();
    assert_eq!(kept, Some(unit));
    assert_eq!(envelopes(&store, &bank), stored);
}

#[test]
fn an_erased_shared_key_does_not_stop_a_bank_with_its_own() {
    let store = store();
    let (bank, subject) = (unique("b-survives"), unique("s-survives"));
    let slot = give_own_key(&store, &bank, &subject);
    shred_shared_key(&store, &subject);
    seed(&store, &bank, &subject);
    assert_all_stored(all_writes(&store, &bank, &subject));

    let slots = envelope_slots(&store, &bank);
    assert!(slots.iter().all(|named| *named == slot), "{slots:?}");
    assert_eq!(shared_refs(&store, &subject), ["gone"]);
    assert_values_read_back(&store, &bank);
}

#[test]
fn a_new_projection_keeps_the_slot_of_the_bank() {
    let store = store();
    let (bank, subject) = (unique("b-project"), unique("s-project"));
    let slot = give_own_key(&store, &bank, &subject);
    seed(&store, &bank, &subject);
    let unit_id = format!("hub-distill:{bank}:revised");
    let mut unit = record(&bank, &unit_id, "revised", &[]);
    unit.stale_reason = Some(crate::distilled_unit::STALE_SOURCE_REMOVED.to_owned());
    unit.stale_at = Some(LATER.into());
    store.update_distilled_unit_impl(&unit, "agent").unwrap();
    let stored = store.get_distilled_unit_impl(&bank, &unit_id).unwrap();
    assert!(stored.unwrap().stale_reason.is_some());
    let slots = envelope_slots(&store, &bank);
    assert!(slots.iter().all(|named| *named == slot), "{slots:?}");

    // An erased unit is a dead unit: it is left alone, and the caller goes on.
    shred_own_key(&store, &bank, &subject);
    unit.stale_at = Some("2026-08-01T00:00:00Z".into());
    store.update_distilled_unit_impl(&unit, "agent").unwrap();
    let stored = store.get_distilled_unit_impl(&bank, &unit_id).unwrap();
    assert_eq!(stored.unwrap().stale_at.as_deref(), Some(LATER));
}

#[test]
fn a_subject_write_takes_the_write_lock_before_it_reads_the_slot() {
    let shared = format!("file:{}?mode=memory&cache=shared", unique("write-lock"));
    let mut writer = rusqlite::Connection::open(&shared).unwrap();
    let other = rusqlite::Connection::open(&shared).unwrap();
    let tx = begin_subject_write(&mut writer, "test begin").unwrap();
    other
        .execute_batch("BEGIN IMMEDIATE")
        .expect_err("a second writer cannot start before this write ends");
    tx.commit().unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
}
