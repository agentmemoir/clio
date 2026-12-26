// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that every write of subject content
//! uses the slot and the key row of the bank and subject.
//!
//! ## Owns
//! - The scenarios and their assertions on stored envelopes, key rows,
//!   refusals, and read-back, and their runs on SQLite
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
    LATER, NO_REFS, Outcome, SlotStore, all_writes, envelope_slots, envelopes, give_own_key, seed,
    semantic, shared_refs, shred_own_key, shred_shared_key,
};
use crate::bank_slot::subject_bank_slot;
use crate::batch_test_support_tests::store;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::erase_test_support::on_shared_slot;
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

pub(crate) fn assert_values_read_back(store: &impl SlotStore, bank: &str) {
    for id in store.strings("SELECT id FROM items WHERE bank_id = $1", bank) {
        let read = store.get_memory_item(bank, &id).unwrap().expect("item");
        assert!(read.snapshot.is_some() && read.gist.is_some(), "{id}");
    }
    for id in store.strings("SELECT id FROM beliefs WHERE bank_id = $1", bank) {
        let read = store.get_belief(bank, &id).unwrap().expect("belief");
        assert!(read.context.is_some(), "{id}");
        assert!(read.proposition.starts_with("proposition "), "{id}");
    }
    for id in ["triple", "batch-triple"] {
        let edge = store
            .get_triple(bank, &format!("edge-{bank}-{id}"))
            .unwrap()
            .expect("edge");
        assert_eq!(edge.object, "o");
    }
    let versions = store.task_history(bank, "task-a", 10).unwrap();
    assert_eq!(versions.len(), 2);
    assert!(versions.iter().all(|task| task.steps == ["run tests"]));
    for id in store.strings("SELECT id FROM failure_records WHERE bank_id = $1", bank) {
        let read = store.get_failure(bank, &id);
        assert_eq!(read.unwrap().expect("failure").lesson, "read the fixture");
    }
}

pub(crate) fn shared_slot_without_an_own_key(store: &impl SlotStore) {
    let (bank, subject) = (unique("b-shared"), unique("s-shared"));
    store.sql(&on_shared_slot(&[&bank], &subject));
    seed(store, &bank, &subject);
    assert_all_stored(all_writes(store, &bank, &subject));

    let slots = envelope_slots(store, &bank);
    assert!(slots.iter().all(|slot| *slot == subject), "{slots:?}");
    let live = store.keys().ensure_dek(&subject).unwrap();
    assert_eq!(shared_refs(store, &subject), [live]);
    let named = "SELECT slot FROM subject_bank_keys WHERE bank_id = $1";
    assert_eq!(store.strings(named, &bank), [subject]);
    assert_values_read_back(store, &bank);
}

pub(crate) fn own_slot_seals_every_write(store: &impl SlotStore) {
    let (bank, subject) = (unique("b-own"), unique("s-own"));
    let slot = give_own_key(store, &bank, &subject);
    seed(store, &bank, &subject);
    assert_all_stored(all_writes(store, &bank, &subject));

    let slots = envelope_slots(store, &bank);
    assert!(slots.iter().all(|named| *named == slot), "{slots:?}");
    let live = store.keys().ensure_dek(&slot).unwrap();
    let own = "SELECT dek_ref FROM subject_bank_keys WHERE bank_id = $1";
    assert_eq!(store.strings(own, &bank), [live]);
    assert_eq!(shared_refs(store, &subject), NO_REFS);
    assert_values_read_back(store, &bank);
}

pub(crate) fn an_erased_own_key_refuses_its_bank(store: &impl SlotStore) {
    let (bank, other) = (unique("b-erased"), unique("b-other"));
    let subject = unique("s-erased");
    let slot = give_own_key(store, &bank, &subject);
    seed(store, &bank, &subject);
    let before = envelope_slots(store, &bank).len();
    shred_own_key(store, &bank, &subject);
    assert_all_refused(all_writes(store, &bank, &subject), &slot);
    assert_eq!(envelope_slots(store, &bank).len(), before);
    assert_eq!(shared_refs(store, &subject), NO_REFS);

    store.sql(&on_shared_slot(&[&other], &subject));
    seed(store, &other, &subject);
    assert_all_stored(all_writes(store, &other, &subject));
    shred_shared_key(store, &subject);
    let refused = store.create_memory_item(&semantic(&other, &subject, "late"), "agent");
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
}

pub(crate) fn a_write_refused_for_an_erased_pair_makes_no_key(store: &impl SlotStore) {
    let (bank, subject) = (unique("b-keyless"), unique("s-keyless"));
    let slot = give_own_key(store, &bank, &subject);
    shred_own_key(store, &bank, &subject);
    let refused = store.create_memory_item(&semantic(&bank, &subject, "late"), "agent");
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
    assert!(!store.keys().dek_held(&slot).unwrap(), "a key was made");
}

/// The shared row is marked and the key store holds no slot for the subject,
/// as after a change of key store.
pub(crate) fn a_write_refused_by_the_shared_row_makes_no_key(store: &impl SlotStore) {
    let (bank, subject) = (unique("b-unkeyed"), unique("s-unkeyed"));
    shred_shared_key(store, &subject);
    let refused = store.create_memory_item(&semantic(&bank, &subject, "late"), "agent");
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
    let own = subject_bank_slot(store.keys(), &bank, &subject).unwrap();
    for slot in [&subject, &own] {
        assert!(!store.keys().dek_held(slot).unwrap(), "a key was made");
    }
}

/// An interrupted erasure: the shared row is marked and its key is live.
pub(crate) fn a_marked_shared_row_stops_every_write(store: &impl SlotStore) {
    let (bank, subject) = (unique("b-marked"), unique("s-marked"));
    store.sql(&on_shared_slot(&[&bank], &subject));
    seed(store, &bank, &subject);
    let unit_id = format!("hub-distill:{bank}:revised");
    let unit = store.get_distilled_unit(&bank, &unit_id).unwrap();
    let unit = unit.expect("seeded unit");
    let stored = envelopes(store, &bank);
    shred_shared_key(store, &subject);

    for (name, outcome) in all_writes(store, &bank, &subject) {
        let code = outcome.expect_err(name).code;
        assert_eq!(code, ErrorCode::ErasedSubject, "{name}");
    }
    // A new projection is not refused: the unit is dead and stays as it was.
    let mut stale = unit.clone();
    stale.stale_reason = Some(crate::distilled_unit::STALE_SOURCE_REMOVED.to_owned());
    stale.stale_at = Some(LATER.into());
    store.update_distilled_unit(&stale, "agent").unwrap();
    let applied = store.update_distilled_unit_if_unchanged(&unit, &stale, "agent");
    assert!(!applied.unwrap());
    let kept = store.get_distilled_unit(&bank, &unit_id).unwrap();
    assert_eq!(kept, Some(unit));
    assert_eq!(envelopes(store, &bank), stored);
}

pub(crate) fn an_erased_shared_key_spares_an_own_key(store: &impl SlotStore) {
    let (bank, subject) = (unique("b-survives"), unique("s-survives"));
    let slot = give_own_key(store, &bank, &subject);
    shred_shared_key(store, &subject);
    seed(store, &bank, &subject);
    assert_all_stored(all_writes(store, &bank, &subject));

    let slots = envelope_slots(store, &bank);
    assert!(slots.iter().all(|named| *named == slot), "{slots:?}");
    assert_eq!(shared_refs(store, &subject), ["gone"]);
    assert_values_read_back(store, &bank);
}

pub(crate) fn a_new_projection_keeps_the_slot(store: &impl SlotStore) {
    let (bank, subject) = (unique("b-project"), unique("s-project"));
    let slot = give_own_key(store, &bank, &subject);
    seed(store, &bank, &subject);
    let unit_id = format!("hub-distill:{bank}:revised");
    let mut unit = record(&bank, &unit_id, "revised", &[]);
    unit.stale_reason = Some(crate::distilled_unit::STALE_SOURCE_REMOVED.to_owned());
    unit.stale_at = Some(LATER.into());
    store.update_distilled_unit(&unit, "agent").unwrap();
    let stored = store.get_distilled_unit(&bank, &unit_id).unwrap();
    assert!(stored.unwrap().stale_reason.is_some());
    let slots = envelope_slots(store, &bank);
    assert!(slots.iter().all(|named| *named == slot), "{slots:?}");

    // An erased unit is a dead unit: it is left alone, and the caller goes on.
    shred_own_key(store, &bank, &subject);
    unit.stale_at = Some("2026-08-01T00:00:00Z".into());
    store.update_distilled_unit(&unit, "agent").unwrap();
    let stored = store.get_distilled_unit(&bank, &unit_id).unwrap();
    assert_eq!(stored.unwrap().stale_at.as_deref(), Some(LATER));
}

/// A discard of a source flags the unit that claims it only while the unit's
/// subject is live, whether its own row or the shared one is marked.
pub(crate) fn a_discard_leaves_an_erased_unit(store: &impl SlotStore) {
    for own_key in [false, true] {
        let (bank, subject) = (unique("b-discard"), unique("s-discard"));
        if own_key {
            give_own_key(store, &bank, &subject);
        } else {
            store.sql(&on_shared_slot(&[&bank], &subject));
        }
        let source = semantic(&bank, &subject, "source");
        store.create_memory_item(&source, "agent").unwrap();
        let unit_id = format!("hub-distill:{bank}:claims");
        let first = hub_item(&bank, &unit_id, &subject, "claims", &[&source.id]);
        let unit = record(&bank, &unit_id, "claims", std::slice::from_ref(&source.id));
        store.commit_distilled_unit(&first, &unit, "agent").unwrap();
        let unit = store.get_distilled_unit(&bank, &unit_id).unwrap();
        let stored = envelopes(store, &bank);
        if own_key {
            shred_own_key(store, &bank, &subject);
        } else {
            shred_shared_key(store, &subject);
        }
        store
            .discard_item(&bank, &source.id, "wrong", LATER, "agent")
            .unwrap();
        assert_eq!(store.get_distilled_unit(&bank, &unit_id).unwrap(), unit);
        assert_eq!(envelopes(store, &bank), stored, "own key: {own_key}");
    }
}

#[test]
fn a_bank_without_its_own_key_uses_the_shared_slot_and_row() {
    shared_slot_without_an_own_key(&store());
}

#[test]
fn a_bank_with_its_own_key_seals_every_write_under_it() {
    own_slot_seals_every_write(&store());
}

#[test]
fn an_erased_own_key_refuses_every_write_of_that_bank_only() {
    an_erased_own_key_refuses_its_bank(&store());
}

#[test]
fn a_write_refused_for_an_erased_pair_leaves_no_key() {
    a_write_refused_for_an_erased_pair_makes_no_key(&store());
}

#[test]
fn a_write_refused_for_a_marked_shared_row_leaves_no_key() {
    a_write_refused_by_the_shared_row_makes_no_key(&store());
}

#[test]
fn a_marked_shared_row_stops_every_write_of_a_bank_without_its_own() {
    a_marked_shared_row_stops_every_write(&store());
}

#[test]
fn an_erased_shared_key_does_not_stop_a_bank_with_its_own() {
    an_erased_shared_key_spares_an_own_key(&store());
}

#[test]
fn a_new_projection_keeps_the_slot_of_the_bank() {
    a_new_projection_keeps_the_slot(&store());
}

#[test]
fn a_discard_does_not_flag_a_unit_of_an_erased_subject() {
    a_discard_leaves_an_erased_unit(&store());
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
