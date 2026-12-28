// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests which notes a repeat erasure clears when an earlier version
//! did the first one, on SQLite and Postgres.
//!
//! ## Owns
//! - The notes about a belief and about a derived item that the earlier version left
//! - The notes about an item of a subject erased before
//!
//! ## Does not own
//! - The notes a first erasure clears (`sqlite_erase_notes_tests`, `note_purge_tests`)
//!
//! ## Boundary
//!
//! A change to what a repeat erasure reaches should normally update tests here.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::erase_test_support::{memory_item, on_shared_slot, purged_derivative, spec};
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, belief, on_sqlite, shred_shared_key};
use crate::test_unique::unique;
use serde_json::json;

/// The reason `SlotStore::correct_context` gives.
const REASON: &str = "a better value";

/// The records of `bank` that an audit row with the reason is about, sorted.
fn noted(store: &impl SlotStore, bank: &str) -> Vec<String> {
    let query = format!(
        "SELECT item_id FROM audit_events WHERE bank_id = $1 AND detail_json LIKE '%{REASON}%'
         ORDER BY item_id"
    );
    let mut ids = store.strings(&query, bank);
    ids.sort_unstable();
    ids
}

/// The subject had an item in the bank of the request and only a belief in
/// another bank, which has no row of the subject left. A bank where nothing was
/// erased keeps each note, also one about a record that is gone.
fn a_repeat_reaches_a_bank_that_held_only_a_belief<S>(open: &dyn Fn() -> S)
where
    S: SlotStore + ComplianceStore,
{
    let store = open();
    let subject = unique("s-repeat");
    let [asked, held, other] = ["b-asked", "b-held", "b-other"].map(unique);
    store.sql(&on_shared_slot(&[&asked, &held], &subject));
    let item = memory_item(&asked, &unique("item"), &subject);
    store.create_memory_item(&item, "agent").unwrap();
    let gone = belief(&held, &subject, "gone");
    let kept = belief(&held, &unique("s-kept"), "kept");
    let elsewhere = belief(&other, &unique("s-other"), "elsewhere");
    for belief in [&gone, &kept, &elsewhere] {
        store.create_belief(belief, "agent").unwrap();
        store
            .correct_context(&belief.bank_id, &belief.id, "corrected")
            .unwrap();
    }
    let note = json!({"note": REASON});
    store
        .record_audit_event(&other, "removed", Some("z-removed"), "agent", &note)
        .unwrap();
    store.sql(&format!(
        "DELETE FROM belief_confidence_entries WHERE belief_id = '{0}';
         DELETE FROM beliefs WHERE id = '{0}'",
        gone.id
    ));
    shred_shared_key(&store, &subject);
    store.keys().destroy_dek(&subject).unwrap();

    store
        .erase_subject(&spec(&asked, &subject, &unique("req")))
        .unwrap();

    assert_eq!(noted(&store, &held), [kept.id]);
    assert_eq!(noted(&store, &other), [elsewhere.id.as_str(), "z-removed"]);
}

/// An item of a subject whose erasure destroyed the key. Its row keeps the ciphertext.
fn item_of_an_erased_subject<S: SlotStore + ComplianceStore>(store: &S, bank: &str) -> String {
    let subject = unique("s-before");
    let id = unique("item-before");
    let item = memory_item(bank, &id, &subject);
    store.create_memory_item(&item, "agent").unwrap();
    store
        .erase_subject(&spec(bank, &subject, &unique("req")))
        .unwrap();
    let kept = "SELECT id FROM items WHERE id = $1 AND content_ciphertext <> ''";
    assert_eq!(store.strings(kept, &id), [id.as_str()]);
    id
}

/// An earlier erasure took the item `erased` returns and left the notes about it. One
/// row about a live item names it too.
fn a_later_erasure_clears_the_notes_of<S>(open: &dyn Fn() -> S, erased: impl Fn(&S, &str) -> String)
where
    S: SlotStore + ComplianceStore,
{
    let store = open();
    let (bank, subject) = (unique("b-derived"), unique("s-later"));
    let derived = erased(&store, &bank);
    let live = memory_item(&bank, &unique("live"), &unique("s-live"));
    store.create_memory_item(&live, "agent").unwrap();
    store.sql(&format!(
        "UPDATE items SET discard_reason = '{REASON}', hygiene_flag = '{REASON}'
           WHERE id = '{derived}';
         INSERT INTO audit_events
           (id, bank_id, operation, item_id, actor, detail_json, created_at)
         VALUES ('{derived}-note', '{bank}', 'validate_attest', '{derived}', 'agent',
             '{{\"note\":\"{REASON}\"}}', 't0'),
           ('{derived}-named', '{bank}', 'validate_attest', '{live}', 'agent',
             '{{\"note\":\"{REASON}\",\"closed_ids\":[\"{derived}\"]}}', 't0'),
           ('{derived}-live', '{bank}', 'validate_attest', '{live}', 'agent',
             '{{\"note\":\"{REASON}\"}}', 't0')",
        live = live.id
    ));
    let item = memory_item(&bank, &unique("item"), &subject);
    store.create_memory_item(&item, "agent").unwrap();

    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();

    assert_eq!(noted(&store, &bank), [live.id]);
    let columns = "SELECT discard_reason FROM items WHERE id = $1
         UNION ALL SELECT hygiene_flag FROM items WHERE id = $1";
    assert_eq!(store.strings(columns, &derived), ["[erased]"; 2]);
}

#[test]
fn a_repeat_clears_the_notes_of_a_bank_that_held_only_a_belief() {
    on_sqlite(|open| a_repeat_reaches_a_bank_that_held_only_a_belief(open));
}

#[test]
fn postgres_a_repeat_clears_the_notes_of_a_bank_that_held_only_a_belief() {
    on_postgres(|open| a_repeat_reaches_a_bank_that_held_only_a_belief(open));
}

#[test]
fn a_later_erasure_clears_the_notes_of_a_purged_derived_item() {
    on_sqlite(|open| {
        a_later_erasure_clears_the_notes_of(open, |store, bank| purged_derivative(store, bank).id);
    });
}

#[test]
fn postgres_a_later_erasure_clears_the_notes_of_a_purged_derived_item() {
    on_postgres(|open| {
        a_later_erasure_clears_the_notes_of(open, |store, bank| purged_derivative(store, bank).id);
    });
}

#[test]
fn an_erasure_clears_the_notes_of_an_item_of_a_subject_erased_before() {
    on_sqlite(|open| a_later_erasure_clears_the_notes_of(open, item_of_an_erased_subject));
}

#[test]
fn postgres_an_erasure_clears_the_notes_of_an_item_of_a_subject_erased_before() {
    on_postgres(|open| a_later_erasure_clears_the_notes_of(open, item_of_an_erased_subject));
}
