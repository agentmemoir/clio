// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sync copies whose recorded owner does not
//! say whose they are, and what an erasure takes of them, on either backend.
//!
//! ## Owns
//! - Copies with an owner that does not parse
//! - Plain triple dead letters without a recorded owner
//! - A copy that can get no owner: when the store records an erasure, and that
//!   only such a copy is blanked on request
//!
//! ## Does not own
//! - Copies whose owner is recorded or missing (`copy_owner_fixtures`)
//!
//! ## Boundary
//!
//! A new form of an unclear owner should normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::copy_owner::CopyTable;
use crate::copy_owner_fixtures::{dead_letter, journal, journal_blanked, letter_blanked, owned_by};
use crate::erase_test_support::{memory_item, on_shared_slot, spec, unique};
use crate::subject_slot::subject_slot_fixtures::SlotStore;

/// No later pass records an owner over one that does not parse, so such a copy
/// goes like one of unknown owner: a dead letter with every erasure that covers
/// its bank, a journal row in a bank the erasure took something from.
pub(crate) fn an_erasure_takes_copies_with_an_unreadable_owner(
    store: &(impl SlotStore + ComplianceStore),
) {
    let [bank, untouched] = ["unreadable-a", "unreadable-b"].map(unique);
    let subject = unique("subject");
    store.sql(&on_shared_slot(&[&bank], &subject));
    store
        .create_memory_item(&memory_item(&bank, &unique("item"), &subject), "tester")
        .expect("item");
    for bank in [&bank, &untouched] {
        for id in ["unreadable", "other"] {
            let owner = Some(owned_by("another-subject"));
            store
                .journal_append(&journal(bank, id, "task", owner.clone()))
                .expect("journal");
            store
                .dead_letter_open(&dead_letter(bank, id, "task", owner))
                .expect("dead letter");
        }
        for table in ["sync_mutations", "sync_dead_letter"] {
            store.sql(&format!(
                "UPDATE {table} SET copy_owner = '{{\"subjects\":1}}'
                 WHERE sync_mutation_id = '{bank}-unreadable'"
            ));
        }
    }

    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .expect("erase");

    assert!(journal_blanked(store, &bank, "unreadable"));
    assert!(letter_blanked(store, &bank, "unreadable"));
    assert!(!journal_blanked(store, &untouched, "unreadable"));
    assert!(letter_blanked(store, &untouched, "unreadable"));
    for bank in [&bank, &untouched] {
        assert!(!journal_blanked(store, bank, "other"), "{bank}");
        assert!(!letter_blanked(store, bank, "other"), "{bank}");
    }
}

/// The store records an erasure from the mark its purge commits with, before a
/// tombstone exists. A blank of an unowned copy takes no copy with an owner.
pub(crate) fn only_an_unowned_copy_is_blanked_on_request(
    store: &(impl SlotStore + ComplianceStore),
) {
    let bank = unique("unowned");
    assert!(!store.records_erasure().expect("fresh store"));
    store.sql(&format!(
        "INSERT INTO subject_keys
           (subject_id, dek_ref, status, shredded_at, created_at, updated_at)
         VALUES ('{bank}', 'shredded', 'shredded', 'now', 'now', 'now')"
    ));
    assert!(store.records_erasure().expect("marked"));

    for (id, owner) in [("open", None), ("owned", Some(owned_by("s")))] {
        store
            .journal_append(&journal(&bank, id, "triple", owner.clone()))
            .expect("journal");
        store
            .dead_letter_open(&dead_letter(&bank, id, "triple", owner))
            .expect("dead letter");
        for table in [CopyTable::Journal, CopyTable::DeadLetter] {
            let mutation = format!("{bank}-{id}");
            store
                .blank_unowned_copy(table, &bank, &mutation)
                .expect("blank");
        }
        assert_eq!(journal_blanked(store, &bank, id), id == "open", "{id}");
        assert_eq!(letter_blanked(store, &bank, id), id == "open", "{id}");
    }
}

/// A plain triple dead letter whose sender named another subject, or no one, is
/// no copy of the erased subject. One without the field can be.
pub(crate) fn an_erasure_keeps_a_plain_triple_that_names_another_subject(
    store: &(impl SlotStore + ComplianceStore),
) {
    let (bank, subject) = (unique("plain-triple"), unique("subject"));
    store
        .create_memory_item(&memory_item(&bank, &unique("item"), &subject), "tester")
        .expect("item");
    let cases = [
        (
            "another",
            serde_json::json!({"subject_id": "another"}),
            false,
        ),
        ("no-one", serde_json::json!({"subject_id": null}), false),
        ("unnamed", serde_json::json!({"object": "text"}), true),
        ("own", serde_json::json!({"subject_id": subject}), true),
    ];
    for (id, data, _) in &cases {
        let mut letter = dead_letter(&bank, id, "triple", None);
        letter.envelope_json = serde_json::json!({
            "entity_kind": "triple",
            "entity_id": format!("entity-{id}"),
            "content": {"mode": "plain", "data": data},
        })
        .to_string();
        store.dead_letter_open(&letter).expect("dead letter");
    }

    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .expect("erase");

    for (id, _, goes) in cases {
        assert_eq!(letter_blanked(store, &bank, id), goes, "{id}");
    }
}
