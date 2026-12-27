// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of journal rows an earlier build
//! sealed under another slot, whose subject is erased: after an open and an
//! erasure, in either order, no such row is readable, on both backends.
//!
//! ## Boundary
//!
//! A change to what the open-time pass does with the row of an erased subject
//! should normally update tests here.
//!
//! Test-only. Never compiled into production builds.

use super::journal_seal_slot_tests::{FIXED, append, sealed_of};
use crate::ERASED_SYNC_PAYLOAD;
use crate::belief_subject::belief_subject_slot_tests::{generated, released_belief};
use crate::compliance_store::ComplianceStore;
use crate::erase_test_support::spec;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{
    SlotStore, give_own_key, on_sqlite, shred_own_key, shred_shared_key,
};
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow};
use crate::test_unique::unique;
use clio_types::{BeliefObject, ErrorCode};
use serde_json::{Value, json};

fn payload_of(belief: &BeliefObject) -> Value {
    json!({
        "id": belief.id,
        "subject_id": belief.subject_id,
        "proposition": belief.proposition,
    })
}

fn has_live_key(store: &impl SlotStore, slot: &str) -> bool {
    store.keys().dek_held(slot).unwrap() && !store.keys().dek_destroyed(slot).unwrap()
}

/// The marker that decides for the pair blanks the row, for the name the payload
/// holds and for the keyed form of it. No key is made.
fn a_marked_subject_blanks_the_row<S: SlotStore>(open: &dyn Fn() -> S) {
    for own_key in [false, true] {
        let (bank, id) = (unique("b-gone"), unique("m-gone"));
        let (subject, belief) = (unique("s-gone"), generated(&bank));
        let keyed = format!("belief:{}", belief.id);
        let keyed_id = unique("m-keyed");
        let store = open();
        append(&store, &bank, &id, FIXED, &json!({"subject_id": subject}));
        let text = &belief.subject_id;
        append(&store, &bank, &keyed_id, text, &payload_of(&belief));
        let slots = [subject, keyed].map(|subject| {
            if own_key {
                let slot = give_own_key(&store, &bank, &subject);
                shred_own_key(&store, &bank, &subject);
                slot
            } else {
                shred_shared_key(&store, &subject);
                subject
            }
        });
        drop(store);

        let store = open();
        for (id, slot) in [&id, &keyed_id].into_iter().zip(&slots) {
            let stored = sealed_of(&store, id);
            assert_eq!(stored, ERASED_SYNC_PAYLOAD, "{slot}, own key: {own_key}");
            assert!(!store.keys().dek_held(slot).unwrap(), "a key was made");
        }
    }
}

/// An erasure stopped after its marker, or after it destroyed the key, and its
/// retry before or after the open that meets the rows.
fn a_retried_erasure_leaves_no_readable_row<S>(open: &dyn Fn() -> S)
where
    S: SlotStore + ComplianceStore,
{
    for (destroyed, retry_first) in [(false, false), (false, true), (true, false), (true, true)] {
        let bank = unique("b-retry");
        let (task, belief) = (unique("s-task"), generated(&bank));
        // A task of a subject that only looks like a generated one.
        let named = unique("belief:someone");
        let store = open();
        released_belief(&store, &belief);
        // The belief of this row is gone, so an open drops its subject's key
        // row and only the destroyed key tells of the erasure.
        let lone = generated(&bank);
        let text = [&belief.subject_id, &lone.subject_id];
        let rows = [
            (&task, FIXED, json!({"item": {"subject_id": task}})),
            (&named, FIXED, json!({"item": {"subject_id": named}})),
            (text[0], text[0], payload_of(&belief)),
            (text[1], FIXED, payload_of(&lone)),
        ];
        let ids = rows.each_ref().map(|_| unique("m-retry"));
        let erase = |store: &S| {
            for (subject, ..) in &rows {
                let request = unique("req");
                // An open drops the key row of a destroyed generated subject,
                // so its retry can find nothing left to erase.
                if let Err(e) = store.erase_subject(&spec(&bank, subject, &request)) {
                    assert!(destroyed && e.code == ErrorCode::NotFound, "{e:?}");
                }
            }
        };
        for (id, (subject, slot, payload)) in ids.iter().zip(&rows) {
            store.keys().ensure_dek(subject).unwrap();
            append(&store, &bank, id, slot, payload);
            shred_shared_key(&store, subject);
            if destroyed {
                store.keys().destroy_dek(subject).unwrap();
            }
        }
        if retry_first {
            erase(&store);
        }
        drop(store);

        let store = open();
        if !retry_first {
            erase(&store);
        }
        let case = format!("key destroyed: {destroyed}, retry first: {retry_first}");
        for (id, (subject, ..)) in ids.iter().zip(&rows) {
            let stored = sealed_of(&store, id);
            assert_eq!(stored, ERASED_SYNC_PAYLOAD, "{subject}, {case}");
            assert!(!has_live_key(&store, subject), "{subject}, {case}");
        }
        for belief in [&belief, &lone] {
            let keyed = format!("belief:{}", belief.id);
            assert!(!has_live_key(&store, &keyed), "{case}");
            assert!(store.get_belief(&bank, &belief.id).unwrap().is_none());
        }
    }
}

/// A row an earlier build moved to the keyed slot of a belief whose text name was
/// erased, or to the bank's own slot of that subject, in the journal and in a dead
/// letter. The row of another belief stays, and so does the row of a bank that has a
/// live key of its own for the erased name.
fn a_moved_row_of_an_erased_name_is_blanked<S: SlotStore>(open: &dyn Fn() -> S) {
    for (own_key, destroyed) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("own key: {own_key}, key destroyed: {destroyed}");
        let bank = unique("b-moved");
        let [gone, kept] = [(); 2].map(|()| generated(&bank));
        let [gone_id, kept_id] = ["m-gone", "m-kept"].map(unique);
        let store = open();
        for (id, belief) in [(&gone_id, &gone), (&kept_id, &kept)] {
            let keyed = format!("belief:{}", belief.id);
            let slot = if own_key {
                give_own_key(&store, &bank, &keyed)
            } else {
                keyed
            };
            append(&store, &bank, id, &slot, &payload_of(belief));
            store
                .dead_letter_open(&SyncDeadLetterRow {
                    sync_mutation_id: id.clone(),
                    bank_id: bank.clone(),
                    reason_code: "malformed".into(),
                    detail: "refused".into(),
                    envelope_json: sealed_of(&store, id),
                    status: DeadLetterStatus::Open,
                    first_seen: "2026-09-10T00:00:00Z".into(),
                    last_error: None,
                    updated_at: None,
                    copy_owner: None,
                })
                .unwrap();
        }
        let (apart, apart_id) = (unique("b-apart"), unique("m-apart"));
        give_own_key(&store, &apart, &gone.subject_id);
        let slot = format!("belief:{}", gone.id);
        append(&store, &apart, &apart_id, &slot, &payload_of(&gone));
        let apart_before = sealed_of(&store, &apart_id);
        store.keys().ensure_dek(&gone.subject_id).unwrap();
        shred_shared_key(&store, &gone.subject_id);
        if destroyed {
            store.keys().destroy_dek(&gone.subject_id).unwrap();
        }
        let before = sealed_of(&store, &kept_id);
        drop(store);

        let store = open();
        let letter = |id: &str| {
            let query = "SELECT envelope_json FROM sync_dead_letter WHERE sync_mutation_id = $1";
            store.strings(query, id).remove(0)
        };
        for stored in [sealed_of(&store, &gone_id), letter(&gone_id)] {
            assert_eq!(stored, ERASED_SYNC_PAYLOAD, "{case}");
        }
        for stored in [sealed_of(&store, &kept_id), letter(&kept_id)] {
            assert_eq!(stored, before, "{case}");
        }
        assert_eq!(sealed_of(&store, &apart_id), apart_before, "{case}");
    }
}

#[test]
fn a_moved_row_of_an_erased_name_is_blanked_at_open() {
    on_sqlite(|open| a_moved_row_of_an_erased_name_is_blanked(open));
}

#[test]
fn postgres_a_moved_row_of_an_erased_name_is_blanked_at_open() {
    on_postgres(|open| a_moved_row_of_an_erased_name_is_blanked(open));
}

#[test]
fn a_row_of_a_marked_subject_is_blanked_at_open_and_gets_no_key() {
    on_sqlite(|open| a_marked_subject_blanks_the_row(open));
}

#[test]
fn postgres_a_row_of_a_marked_subject_is_blanked_at_open_and_gets_no_key() {
    on_postgres(|open| a_marked_subject_blanks_the_row(open));
}

#[test]
fn an_open_and_a_retried_erasure_leave_no_readable_row() {
    on_sqlite(|open| a_retried_erasure_leaves_no_readable_row(open));
}

#[test]
fn postgres_an_open_and_a_retried_erasure_leave_no_readable_row() {
    on_postgres(|open| a_retried_erasure_leaves_no_readable_row(open));
}
