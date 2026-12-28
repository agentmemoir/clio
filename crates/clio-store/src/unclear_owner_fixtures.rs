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
//! - Dead letters of a graph link with no known subject
//! - Dead letters whose readable content names no subject
//! - Sealed dead letters whose recorded owner has no subject
//! - A reopened dead letter whose later delivery has another envelope
//! - A dead letter without a subject that is stored after an erasure looked for it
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
use crate::copy_owner::{CopyOwner, CopyTable, OwnedCopy};
use crate::copy_owner_fixtures::{dead_letter, journal, journal_blanked, letter_blanked, owned_by};
use crate::erase_test_support::{memory_item, on_shared_slot, spec, unique};
use crate::subject_slot::subject_slot_fixtures::SlotStore;
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow};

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

/// A copy whose owner does not parse is erasable content also when it is the
/// only trace of the subject in its bank: the erasure reaches the bank, runs
/// instead of answering as for an unknown subject, and takes the quarantined
/// copy. The journal row of the pair stays, as one of unknown owner does in a
/// bank where the erasure destroyed no record and blanked no copy it could name.
pub(crate) fn an_unreadable_owner_alone_is_erasable(store: &(impl SlotStore + ComplianceStore)) {
    let bank = unique("unreadable-sole");
    let subject = unique("subject");
    let owner = Some(owned_by("another-subject"));
    store
        .journal_append(&journal(&bank, "unreadable", "task", owner.clone()))
        .expect("journal");
    store
        .dead_letter_open(&dead_letter(&bank, "unreadable", "task", owner))
        .expect("dead letter");
    for table in ["sync_mutations", "sync_dead_letter"] {
        store.sql(&format!(
            "UPDATE {table} SET copy_owner = '{{\"subjects\":1}}'
             WHERE sync_mutation_id = '{bank}-unreadable'"
        ));
    }

    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .expect("a copy with an unreadable owner is erasable content");

    assert!(letter_blanked(store, &bank, "unreadable"));
    assert!(!journal_blanked(store, &bank, "unreadable"));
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

/// A link names items, never a subject. A refused one can belong to anyone
/// while no subject of its items is known, so every erasure that covers its
/// bank takes it. One with a known subject goes with that subject alone.
pub(crate) fn a_refused_link_with_no_known_subject_is_blanked_by_any_covering_erasure(
    store: &(impl SlotStore + ComplianceStore),
) {
    let [bank, covered, apart] = ["link-a", "link-b", "link-own-slot"].map(unique);
    let subject = unique("subject");
    store.sql(&on_shared_slot(&[&bank], &subject));
    for bank in [&bank, &apart] {
        store
            .create_memory_item(&memory_item(bank, &unique("item"), &subject), "tester")
            .expect("item");
    }
    let items_alone = CopyOwner {
        subjects: Vec::new(),
        items: vec![unique("never-stored")],
        ..CopyOwner::default()
    };
    let cases = [
        ("unrecorded", None, true),
        ("items-alone", Some(items_alone), true),
        ("other", Some(owned_by("another-subject")), false),
    ];
    for bank in [&bank, &covered, &apart] {
        for (id, owner, _) in &cases {
            store
                .dead_letter_open(&dead_letter(bank, id, "assoc_edge", owner.clone()))
                .expect("dead letter");
        }
    }

    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .expect("erase");

    for (id, _, goes) in &cases {
        assert_eq!(letter_blanked(store, &bank, id), *goes, "{bank} {id}");
        assert_eq!(letter_blanked(store, &covered, id), *goes, "{covered} {id}");
        assert!(!letter_blanked(store, &apart, id), "{apart} {id}");
    }
}

/// A refused change of an item, a belief, or a task names its subject in its
/// content. One that does not say whose it is can belong to anyone, so every
/// erasure that covers its bank takes it, also when an owner is recorded without a
/// subject. The close of an item carries no content and stays.
pub(crate) fn a_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure(
    store: &(impl SlotStore + ComplianceStore),
) {
    let (bank, subject) = (unique("unnamed-content"), unique("subject"));
    store
        .create_memory_item(&memory_item(&bank, &unique("item"), &subject), "tester")
        .expect("item");
    let items_alone = || {
        Some(CopyOwner {
            subjects: Vec::new(),
            items: vec![unique("never-stored")],
            text_name: None,
        })
    };
    let text = serde_json::json!({"gist": "text of someone"});
    let nested = serde_json::json!({"item": {"gist": "text of someone"}});
    let other = serde_json::json!({"gist": "text", "subject_id": "another"});
    let cases = [
        ("item", "item", &text, None, true),
        ("item-owner", "item", &text, items_alone(), true),
        ("belief", "belief", &text, None, true),
        ("task", "task", &nested, None, true),
        ("named", "item", &other, None, false),
        ("recorded", "item", &text, Some(owned_by("another")), false),
        (
            "closed",
            "item",
            &serde_json::json!({}),
            items_alone(),
            false,
        ),
    ];
    for (id, kind, data, owner, _) in &cases {
        let mut letter = dead_letter(&bank, id, kind, owner.clone());
        letter.envelope_json = serde_json::json!({
            "entity_kind": kind,
            "entity_id": format!("entity-{id}"),
            "content": {"mode": "plain", "data": data},
        })
        .to_string();
        store.dead_letter_open(&letter).expect("dead letter");
    }

    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .expect("erase");

    for (id, _, _, _, goes) in &cases {
        assert_eq!(letter_blanked(store, &bank, id), *goes, "{id}");
    }
}

/// A sealed refused change with an owner without a subject was opened here and names
/// no subject, so every erasure that covers its bank takes it. One without a recorded
/// owner was not opened here and stays, as does a kind that has no subject to name.
pub(crate) fn a_sealed_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure(
    store: &(impl SlotStore + ComplianceStore),
) {
    let (bank, subject) = (unique("unnamed-sealed"), unique("subject"));
    store
        .create_memory_item(&memory_item(&bank, &unique("item"), &subject), "tester")
        .expect("item");
    let no_subject = || Some(CopyOwner::default());
    let cases = [
        ("item", no_subject(), true),
        ("belief", no_subject(), true),
        ("task", no_subject(), true),
        ("failure", no_subject(), true),
        ("triple", no_subject(), false),
        ("tombstone_meta", no_subject(), false),
        ("item", Some(owned_by("another")), false),
        ("item", None, false),
    ];
    for (n, (kind, owner, _)) in cases.iter().enumerate() {
        store
            .dead_letter_open(&dead_letter(&bank, &n.to_string(), kind, owner.clone()))
            .expect("dead letter");
    }

    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .expect("erase");

    for (n, (kind, owner, goes)) in cases.iter().enumerate() {
        let blanked = letter_blanked(store, &bank, &n.to_string());
        assert_eq!(blanked, *goes, "{kind} {owner:?}");
    }
}

/// A reopened dead letter keeps its first envelope. A later delivery of the id with
/// another envelope gives it no owner and no text, so the erasure of the subject of
/// that delivery keeps the row.
pub(crate) fn a_reopened_dead_letter_takes_nothing_from_another_envelope(
    store: &(impl SlotStore + ComplianceStore),
) {
    let (bank, subject) = (unique("reopen-other"), unique("subject"));
    store
        .create_memory_item(&memory_item(&bank, &unique("item"), &subject), "tester")
        .expect("item");
    let first = dead_letter(&bank, "sealed", "task", None);
    let mut later = first.clone();
    later.envelope_json = serde_json::json!({
        "entity_kind": "item",
        "entity_id": "another-record",
        "content": {"mode": "plain", "data": {"subject_id": subject}},
    })
    .to_string();
    later.reason_code = "plaintext_refused".into();
    later.detail = "text of the later delivery".into();
    later.last_error = Some("error of the later delivery".into());
    later.copy_owner = Some(owned_by(&subject));
    for letter in [&first, &later] {
        store.dead_letter_open(letter).expect("dead letter");
    }

    let stored = || {
        let rows = store.dead_letter_list(&bank, DeadLetterStatus::Open, 50);
        rows.expect("dead letters").remove(0)
    };
    let kept = stored();
    assert_eq!(kept.copy_owner, None);
    assert_eq!(kept.reason_code, later.reason_code);
    let text = |row: &SyncDeadLetterRow| {
        let (detail, last_error) = (row.detail.clone(), row.last_error.clone());
        (row.envelope_json.clone(), detail, last_error)
    };
    assert_eq!(text(&kept), text(&first));

    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .expect("erase");
    assert_eq!(text(&stored()), text(&first));
}

/// A sync that looked for an erasure before one committed still stores the change
/// after it, or records the owner of a stored one. The purge did not see that owner,
/// so a dead letter whose change names no subject loses its content then.
pub(crate) fn a_refused_change_that_names_no_subject_loses_its_content_behind_an_erasure(
    store: &(impl SlotStore + ComplianceStore),
) {
    let (bank, subject) = (unique("unnamed-behind"), unique("subject"));
    store
        .create_memory_item(&memory_item(&bank, &unique("item"), &subject), "tester")
        .expect("item");
    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .expect("erase");

    let cases = [
        ("item", CopyOwner::default(), true),
        ("belief", CopyOwner::default(), true),
        ("task", CopyOwner::default(), true),
        ("failure", CopyOwner::default(), true),
        ("assoc_edge", CopyOwner::default(), false),
        ("triple", CopyOwner::default(), false),
        ("item", owned_by("another"), false),
    ];
    for (n, (kind, owner, goes)) in cases.into_iter().enumerate() {
        for sealed in [true, false] {
            let [opened, recorded] =
                ["opened", "recorded"].map(|way| format!("{way}-{n}-{sealed}"));
            let letter = |id: &str, owner| {
                let mut letter = dead_letter(&bank, id, kind, owner);
                if !sealed {
                    letter.envelope_json = serde_json::json!({
                        "entity_kind": kind,
                        "entity_id": "entity",
                        "content": {"mode": "plain", "data": {"text": "text of someone"}},
                    })
                    .to_string();
                }
                letter
            };
            store
                .dead_letter_open(&letter(&opened, Some(owner.clone())))
                .expect("dead letter");
            let unowned = letter(&recorded, None);
            store.dead_letter_open(&unowned).expect("dead letter");
            let found = OwnedCopy {
                bank_id: bank.clone(),
                sync_mutation_id: unowned.sync_mutation_id,
                owner: owner.clone(),
            };
            store
                .record_copy_owners(CopyTable::DeadLetter, &[found])
                .expect("record");
            for id in [&opened, &recorded] {
                let blanked = letter_blanked(store, &bank, id);
                assert_eq!(blanked, goes, "{kind} {owner:?} {id}");
            }
        }
    }
}
