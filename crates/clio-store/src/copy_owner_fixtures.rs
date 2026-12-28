// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rules both backends keep for the owner of
//! a stored sync copy, written once over the store traits, and for the row
//! fixtures they read.
//!
//! ## Owns
//! - The owner fixtures and the bare journal and dead-letter rows
//! - One function per rule, which each backend's test module runs
//!
//! ## Does not own
//! - Opening a backend (`sqlite_copy_owner_tests`, `postgres_copy_owner_tests`)
//! - The column encoding and the catalog guard (`copy_owner_tests`)
//!
//! ## Boundary
//!
//! Changes to what an erasure or a backfill does with a recorded owner should
//! normally require changes here. Changes to one backend's SQL should not.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::copy_owner::{CopyOwner, CopySet, CopyTable, OwnedCopy};
use crate::erase_test_support::{memory_item, on_shared_slot, spec, unique};
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::SlotStore;
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow, SyncJournalRow, SyncStore};
use clio_types::TripleRecord;

const T0: &str = "2026-06-01T00:00:00Z";

/// A copy known to belong to one subject.
pub(crate) fn owned_by(subject: &str) -> CopyOwner {
    CopyOwner {
        subjects: vec![subject.to_owned()],
        items: Vec::new(),
        ..CopyOwner::default()
    }
}

/// A journal row of `bank` whose id names the case.
pub(crate) fn journal(
    bank: &str,
    id: &str,
    kind: &str,
    copy_owner: Option<CopyOwner>,
) -> SyncJournalRow {
    SyncJournalRow {
        seq: 0,
        sync_mutation_id: format!("{bank}-{id}"),
        bank_id: bank.into(),
        entity_kind: kind.into(),
        entity_id: format!("entity-{id}"),
        op: "upsert".into(),
        transaction_time: T0.into(),
        device_id: "dev-1".into(),
        content_hash: format!("hash-{id}"),
        content_sealed: Some(format!("content-{id}")),
        client_encrypted: true,
        admission_receipt: None,
        created_at: T0.into(),
        copy_owner,
    }
}

/// A dead letter of `bank` that holds a client-sealed change of one kind.
pub(crate) fn dead_letter(
    bank: &str,
    id: &str,
    kind: &str,
    copy_owner: Option<CopyOwner>,
) -> SyncDeadLetterRow {
    SyncDeadLetterRow {
        sync_mutation_id: format!("{bank}-{id}"),
        bank_id: bank.into(),
        reason_code: "malformed".into(),
        detail: format!("detail-{id}"),
        envelope_json: serde_json::json!({
            "entity_kind": kind,
            "entity_id": format!("entity-{id}"),
            "content": {"mode": "cipher", "data": format!("content-{id}")},
        })
        .to_string(),
        status: DeadLetterStatus::Open,
        first_seen: T0.into(),
        last_error: Some(format!("error-{id}")),
        updated_at: None,
        copy_owner,
    }
}

fn row(store: &impl SyncStore, bank: &str, id: &str) -> SyncJournalRow {
    store
        .journal_get(bank, &format!("{bank}-{id}"))
        .expect("journal read")
        .expect("the row stays")
}

fn letter(store: &impl SyncStore, bank: &str, id: &str) -> SyncDeadLetterRow {
    store
        .dead_letter_list(bank, DeadLetterStatus::Open, 50)
        .expect("dead letters")
        .into_iter()
        .find(|row| row.sync_mutation_id == format!("{bank}-{id}"))
        .expect("the row stays")
}

/// Whether the row was blanked, and with the content its owner and any text the
/// payload could leave in the other columns.
pub(crate) fn journal_blanked(store: &impl SyncStore, bank: &str, id: &str) -> bool {
    let row = row(store, bank, id);
    let blanked = row.content_sealed.as_deref() == Some(crate::ERASED_SYNC_PAYLOAD);
    assert_eq!(blanked, row.copy_owner.is_none() && !row.client_encrypted);
    blanked
}

/// The dead-letter twin of [`journal_blanked`].
pub(crate) fn letter_blanked(store: &impl SyncStore, bank: &str, id: &str) -> bool {
    let row = letter(store, bank, id);
    let blanked = row.envelope_json == crate::ERASED_SYNC_PAYLOAD;
    assert_eq!(
        blanked,
        row.detail == "content erased" && row.last_error.is_none()
    );
    assert!(!blanked || row.copy_owner.is_none());
    blanked
}

/// An erasure blanks a copy its owner names, in any bank, and keeps a copy
/// known to be another's or no one's. A triple copy whose owner is unknown goes
/// too: a dead letter in every bank, a journal row only in a bank where the
/// erasure destroyed or blanked something. So does the dead letter of a link
/// whose items have no known subject.
pub(crate) fn an_erasure_takes_owned_and_unknown_copies(
    store: &(impl SlotStore + ComplianceStore),
) {
    let [bank, copies, untouched] = ["owner-a", "owner-b", "owner-c"].map(unique);
    let subject = unique("subject");
    let item = unique("item");
    store.sql(&on_shared_slot(&[&bank], &subject));
    store
        .create_memory_item(&memory_item(&bank, &item, &subject), "tester")
        .expect("item");
    let of_item = Some(CopyOwner {
        subjects: Vec::new(),
        items: vec![item],
        ..CopyOwner::default()
    });
    let no_one = Some(CopyOwner::default());
    let other = Some(owned_by("another-subject"));
    let cases = [
        (&bank, "of-item", "assoc_edge", &of_item, true, true),
        (&bank, "unknown", "triple", &None, true, true),
        (&bank, "no-one", "triple", &no_one, false, false),
        (&bank, "other", "triple", &other, false, false),
        (
            &copies,
            "of-subject",
            "task",
            &Some(owned_by(&subject)),
            true,
            true,
        ),
        (&copies, "of-item", "assoc_edge", &of_item, false, true),
        (&copies, "unknown", "triple", &None, true, true),
        (&untouched, "unknown", "triple", &None, false, true),
        (&untouched, "other", "belief", &other, false, false),
    ];
    for (bank, id, kind, owner, _, _) in &cases {
        store
            .journal_append(&journal(bank, id, kind, (*owner).clone()))
            .expect("journal");
        store
            .dead_letter_open(&dead_letter(bank, id, kind, (*owner).clone()))
            .expect("dead letter");
    }

    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .expect("erase");

    for (bank, id, _, _, journal_goes, letter_goes) in &cases {
        assert_eq!(
            journal_blanked(store, bank, id),
            *journal_goes,
            "{bank} {id}"
        );
        assert_eq!(letter_blanked(store, bank, id), *letter_goes, "{bank} {id}");
    }
}

/// A subject whose only trace is a relayed copy is still erasable, and the
/// blanked row keeps no id a caller chose. A redelivery of it stays a duplicate.
pub(crate) fn a_relayed_copy_alone_is_erased(store: &(impl Store + SyncStore + ComplianceStore)) {
    let relay = unique("owner-relay");
    let subject = unique("subject");
    let kinds = ["assoc_edge", "persona", "task", "failure", "item", "triple"];
    for kind in kinds {
        store
            .journal_append(&journal(&relay, kind, kind, Some(owned_by(&subject))))
            .expect("journal");
    }

    store
        .erase_subject(&spec(&relay, &subject, &unique("request")))
        .expect("a relayed copy is erasable content");

    for kind in kinds {
        assert!(journal_blanked(store, &relay, kind), "{kind}");
        let kept = match kind {
            "item" | "triple" => format!("entity-{kind}"),
            _ => String::new(),
        };
        assert_eq!(row(store, &relay, kind).entity_id, kept, "{kind}");
        let again = store
            .journal_append(&journal(&relay, kind, kind, Some(owned_by(&subject))))
            .expect("redelivery");
        assert!(!again.inserted, "{kind}");
        assert!(journal_blanked(store, &relay, kind), "{kind}");
    }
}

/// The rows a backfill reads are the ones that hold content and name no owner,
/// in pages, and recording never replaces an owner. A copy whose subject is
/// already erased is blanked instead. The store must hold no other rows.
pub(crate) fn a_backfill_records_each_missing_owner_once(
    store: &(impl Store + SyncStore + ComplianceStore),
) {
    let bank = unique("owner-fill");
    let erased = unique("erased");
    store
        .create_memory_item(&memory_item(&bank, &unique("item"), &erased), "tester")
        .expect("item");
    store
        .erase_subject(&spec(&bank, &erased, &unique("request")))
        .expect("erase");
    let mut server_sealed = journal(&bank, "1-server", "item", None);
    server_sealed.client_encrypted = false;
    let mut content_free = journal(&bank, "6-none", "item", None);
    content_free.content_sealed = None;
    for row in [
        server_sealed,
        journal(&bank, "2-sealed", "task", None),
        journal(&bank, "3-erased", "task", None),
        journal(&bank, "4-owned", "task", Some(owned_by("first"))),
        journal(&bank, "5-persona", "persona", None),
        journal(&bank, "7-tombstone", "tombstone_meta", None),
        content_free,
    ] {
        store.journal_append(&row).expect("journal");
    }
    let mut blanked = dead_letter(&bank, "5-blank", "task", None);
    blanked.envelope_json = crate::ERASED_SYNC_PAYLOAD.into();
    for row in [
        dead_letter(&bank, "2-sealed", "task", None),
        dead_letter(&bank, "3-erased", "task", None),
        dead_letter(&bank, "4-owned", "task", Some(owned_by("first"))),
        blanked,
    ] {
        store.dead_letter_open(&row).expect("dead letter");
    }

    let journal_ids = |after: &str, limit, client_sealed| -> Vec<String> {
        store
            .journal_copies(CopySet::NoOwner, (&bank, after), limit, client_sealed)
            .expect("page")
            .into_iter()
            .map(|row| row.sync_mutation_id)
            .collect()
    };
    let id = |name: &str| format!("{bank}-{name}");
    let all = ["1-server", "2-sealed", "3-erased", "5-persona"].map(id);
    assert_eq!(journal_ids("", 50, true), all);
    assert_eq!(journal_ids("", 2, true), all[..2]);
    assert_eq!(journal_ids(&all[1], 2, true), all[2..]);
    assert_eq!(journal_ids("", 50, false), all[..1], "a node without a key");
    let letters: Vec<String> = store
        .dead_letter_copies(CopySet::NoOwner, ("", ""), 50)
        .expect("page")
        .into_iter()
        .map(|row| row.sync_mutation_id)
        .collect();
    assert_eq!(letters, all[1..3]);

    for table in [CopyTable::Journal, CopyTable::DeadLetter] {
        let copy = |name: &str, subject: &str| OwnedCopy {
            bank_id: bank.clone(),
            sync_mutation_id: id(name),
            owner: owned_by(subject),
            unnamed: false,
        };
        store
            .record_copy_owners(
                table,
                &[
                    copy("2-sealed", "second"),
                    copy("3-erased", &erased),
                    copy("4-owned", "second"),
                ],
            )
            .expect("record");
    }
    assert_eq!(
        row(store, &bank, "2-sealed").copy_owner,
        Some(owned_by("second"))
    );
    assert_eq!(
        row(store, &bank, "4-owned").copy_owner,
        Some(owned_by("first"))
    );
    assert!(journal_blanked(store, &bank, "3-erased"));
    assert_eq!(row(store, &bank, "3-erased").entity_id, "");
    assert_eq!(
        letter(store, &bank, "2-sealed").copy_owner,
        Some(owned_by("second"))
    );
    assert_eq!(
        letter(store, &bank, "4-owned").copy_owner,
        Some(owned_by("first"))
    );
    assert!(letter_blanked(store, &bank, "3-erased"));
}

/// The local records an owner is read from: the carriers of the triples a close
/// matches, and the subjects of items.
pub(crate) fn an_owner_is_found_through_local_records(store: &(impl Store + SyncStore)) {
    let [bank, other_bank] = ["owner-look", "owner-look-other"].map(unique);
    let subject = unique("subject");
    let mut items = Vec::new();
    for object in ["one", "two"] {
        let mut carrier = memory_item(&bank, &unique("carrier"), &subject);
        carrier.kind = clio_types::ItemKind::Episodic;
        carrier.category = None;
        carrier.episodic_type = Some(clio_types::EpisodicType::Triple);
        let triple = TripleRecord {
            id: unique("triple"),
            bank_id: bank.clone(),
            item_id: carrier.id.clone(),
            subject: "svc".into(),
            predicate: "uses".into(),
            object: object.into(),
            epistemic_kind: clio_types::EpistemicKind::Fact,
            source_type: None,
            confidence: None,
            valid_from: T0.into(),
            valid_until: None,
            tx_from: T0.into(),
            tx_until: None,
            snapshot_ref: None,
            gist_ref: None,
            context: None,
            created_at: T0.into(),
            updated_at: None,
        };
        store
            .commit_triple_add(&carrier, &triple, true, "tester")
            .expect("triple");
        items.push(carrier.id);
    }
    let carriers = |bank: &str, predicate: &str, object: Option<&str>| {
        let mut found = store
            .triple_carriers(bank, "svc", predicate, object)
            .expect("carriers");
        found.sort();
        found
    };
    assert_eq!(carriers(&bank, "uses", Some("two")), items[1..]);
    assert_eq!(carriers(&bank, "uses", Some("three")), Vec::<String>::new());
    assert_eq!(carriers(&other_bank, "uses", None), Vec::<String>::new());
    let subjects = |bank: &str| store.item_subjects(bank, &items).expect("subjects");
    assert_eq!(subjects(&bank), std::slice::from_ref(&subject));
    assert_eq!(subjects(&other_bank), Vec::<String>::new());
    items.sort();
    assert_eq!(carriers(&bank, "uses", None), items);
}

/// A row that no key opens is blanked only while it holds the content it was read
/// with, and no other row is.
pub(crate) fn an_unreadable_row_is_blanked_as_it_was_read(store: &impl SyncStore) {
    let bank = unique("owner-unreadable");
    for id in ["read", "other"] {
        let stored = journal(&bank, id, "task", Some(owned_by("s")));
        store.journal_append(&stored).expect("journal");
    }
    let read = row(store, &bank, "read");
    let changed = SyncJournalRow {
        content_sealed: Some("other content".into()),
        ..read.clone()
    };
    store.blank_erased_row(&changed).expect("changed since");
    assert!(!journal_blanked(store, &bank, "read"));
    store.blank_erased_row(&read).expect("blank");
    assert!(journal_blanked(store, &bank, "read"));
    assert!(!journal_blanked(store, &bank, "other"));
}

/// A reopened dead letter keeps its first envelope, so it keeps the first owner
/// recorded for it. A content-free reopen drops both, for good.
pub(crate) fn a_reopened_dead_letter_keeps_its_owner_with_its_envelope(store: &impl SyncStore) {
    let bank = unique("owner-reopen");
    let owner = |subject: Option<&str>| subject.map(owned_by);
    for (id, subjects, expected) in [
        ("first", [Some("one"), Some("two")], Some("one")),
        ("late", [None, Some("two")], Some("two")),
    ] {
        for subject in subjects {
            store
                .dead_letter_open(&dead_letter(&bank, id, "task", owner(subject)))
                .expect("open");
        }
        assert_eq!(letter(store, &bank, id).copy_owner, owner(expected), "{id}");
    }
    for (id, refused) in [("first", false), ("late", true)] {
        let mut erased = dead_letter(&bank, id, "task", None);
        erased.envelope_json = crate::ERASED_SYNC_PAYLOAD.into();
        if refused {
            store.dead_letter_open_refused(&erased).expect("refuse");
        } else {
            store.dead_letter_open(&erased).expect("open");
        }
        store
            .dead_letter_open(&dead_letter(&bank, id, "task", owner(Some("one"))))
            .expect("open");
        let row = letter(store, &bank, id);
        assert_eq!(row.envelope_json, crate::ERASED_SYNC_PAYLOAD, "{id}");
        assert_eq!(row.copy_owner, None, "{id}");
    }
}
