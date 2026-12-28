// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the conflict rows of one bank and what an
//! erasure leaves of the ids in them, on either backend.
//!
//! ## Owns
//! - One contested task, failure, and persona entry per case, and the ids kept
//! - The key of a persona journal row that holds no payload
//!
//! ## Does not own
//! - Contested links, whose id is cut instead (`erase_notes_fixtures`)
//!
//! ## Boundary
//!
//! A new entity kind whose id a caller chooses should normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::copy_owner_fixtures::journal;
use crate::erase_test_support::{memory_item, spec, unique};
use crate::sqlite::sqlite_history_tests::{failure_draft, item, task_draft};
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::EraseStore;
use crate::subject_slot::subject_slot_fixtures::LATER;
use crate::sync_store::{SyncConflictRow, SyncStore};
use clio_types::EpisodicType;

/// Store a task and a failure of `subject` in `bank`, under the ids given.
fn store_history(store: &impl EraseStore, bank: &str, subject: &str, [task, failure]: [&str; 2]) {
    let mut carrier = item(&unique("carrier"), bank, EpisodicType::Task, false);
    carrier.subject_id = subject.into();
    let mut record = task_draft(bank, &carrier.id);
    record.subject_id = subject.into();
    record.task_id = task.into();
    store
        .commit_task_upsert(&carrier, &record, "agent")
        .unwrap();
    let mut carrier = item(&unique("carrier"), bank, EpisodicType::Failure, true);
    carrier.subject_id = subject.into();
    let mut record = failure_draft(bank, &carrier.id, 1);
    record.subject_id = subject.into();
    record.id = failure.into();
    record.task_id = task.into();
    store
        .commit_failure_record(&carrier, &record, "agent")
        .unwrap();
}

/// Store a conflict about the record `id` of one kind.
pub(crate) fn contest(store: &impl SyncStore, bank: &str, kind: &str, id: &str) {
    store
        .conflict_insert(&SyncConflictRow {
            bank_id: bank.into(),
            entity_kind: kind.into(),
            entity_id: id.into(),
            winner_mutation_id: format!("local:{id}"),
            loser_mutation_id: unique("loser"),
            winner_transaction_time: LATER.into(),
            loser_transaction_time: LATER.into(),
            winner_device_id: "dev-1".into(),
            loser_device_id: "dev-2".into(),
            created_at: LATER.into(),
        })
        .unwrap();
}

/// An erasure takes the id out of a conflict about a task or a failure the bank
/// no longer stores, and about any persona entry of the bank. A conflict about a
/// record that stays keeps its id, and so does every conflict of another bank.
pub(crate) fn an_erasure_takes_the_ids_of_lost_records(store: &impl EraseStore) {
    let [bank, other] = ["conflict-bank", "conflict-other"].map(unique);
    let [erased, kept] = ["conflict-erased", "conflict-kept"].map(unique);
    let gone = ["gone-task", "gone-failure"].map(unique);
    let stays = ["kept-task", "kept-failure"].map(unique);
    store_history(store, &bank, &erased, [&gone[0], &gone[1]]);
    store_history(store, &bank, &kept, [&stays[0], &stays[1]]);
    let lost = unique("losing-failure");
    let persona = unique("persona-key");
    let link = memory_item(&bank, &unique("item"), &kept).id;
    for (kind, id) in [
        ("task", &gone[0]),
        ("failure", &gone[1]),
        ("failure", &lost),
        ("persona", &persona),
        ("task", &stays[0]),
        ("failure", &stays[1]),
        ("item", &link),
    ] {
        contest(store, &bank, kind, id);
        contest(store, &other, kind, id);
    }
    let ids = |bank: &str| {
        let mut ids: Vec<String> = store
            .conflict_list(bank, 50)
            .unwrap()
            .into_iter()
            .map(|row| {
                assert_eq!(row.winner_mutation_id, format!("local:{}", row.entity_id));
                row.entity_id
            })
            .collect();
        ids.sort();
        ids
    };
    let elsewhere = ids(&other);

    store
        .erase_subject(&spec(&bank, &erased, &unique("request")))
        .unwrap();

    let mut expected = vec!["[erased]".to_owned(); 4];
    expected.extend([stays[0].clone(), stays[1].clone(), link]);
    expected.sort();
    assert_eq!(ids(&bank), expected);
    assert_eq!(ids(&other), elsewhere);
}

/// An erasure takes the key out of a persona journal row that holds no payload. The row
/// is no persona content, so the bank stays open to persona writes.
pub(crate) fn an_erasure_takes_the_key_of_an_empty_persona_row(store: &impl EraseStore) {
    let [bank, other] = ["empty-persona", "empty-persona-other"].map(unique);
    let subject = unique("subject");
    let item = memory_item(&bank, &unique("item"), &subject);
    store.create_memory_item(&item, "agent").unwrap();
    for bank in [&bank, &other] {
        let mut row = journal(bank, "empty", "persona", None);
        row.content_sealed = None;
        row.client_encrypted = false;
        store.journal_append(&row).unwrap();
    }

    let outcome = store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .unwrap();

    let key = |bank: &str| {
        let row = store.journal_get(bank, &format!("{bank}-empty")).unwrap();
        row.unwrap().entity_id
    };
    assert_eq!([key(&bank), key(&other)], ["", "entity-empty"]);
    assert_eq!(outcome.persona_context_rows_purged, 0);
    assert!(!store.persona_context_erased(&bank).unwrap());
}
