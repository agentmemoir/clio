// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing what an erasure does with the task and
//! failure records of an item it purges because the item is built from an erased one,
//! on both backends.
//!
//! ## Owns
//! - The records of a derived carrier, and the sync copies and audit notes that name them
//! - A task that has a version on an item that stays
//!
//! ## Does not own
//! - The records of the erased subject's own items
//!   (`sqlite_erase_subject_copies_tests`, `postgres_erase_records_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::copy_owner_fixtures::{dead_letter, journal, journal_blanked};
use crate::erase_test_support::{link_hub, seed_hub, spec, unique};
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::EraseStore;
use crate::subject_slot::subject_slot_fixtures::on_sqlite;

fn the_records_of_a_derived_item_go(store: &impl EraseStore) {
    let [bank, erased, kept] = ["bank", "erased", "kept"].map(unique);
    let source = seed_hub(store, &bank, &erased);
    let derived = seed_hub(store, &bank, &kept);
    link_hub(store, &bank, &derived, &source);
    let live = seed_hub(store, &bank, &kept);
    let task = |id: &str, item: &str, version: i64| {
        let row = unique("task-row");
        store.sql(&format!(
            "INSERT INTO task_records (id, bank_id, item_id, task_id, subject_id, version,
               status, definition_cipher, steps_cipher, admission_score, created_at)
             VALUES ('{row}', '{bank}', '{item}', '{bank}-{id}', '{kept}', {version},
               'open', 'c', 'c', 0.5, 't0')"
        ));
    };
    let failure = |id: &str, item: &str| {
        store.sql(&format!(
            "INSERT INTO failure_records (id, bank_id, item_id, task_id, subject_id, attempt_n,
               what_failed_cipher, lesson_cipher, lesson_tokens, admission_score,
               epistemic_kind, created_at)
             VALUES ('{bank}-{id}', '{bank}', '{item}', '{id}', '{kept}', 1, 'c', 'c', 1, 0.5,
               'belief', 't0')"
        ));
    };
    task("gone", &derived, 1);
    task("shared", &derived, 1);
    task("shared", &live, 2);
    failure("failed", &derived);
    failure("kept", &live);
    let copies = [
        ("gone", "task", true),
        ("shared", "task", false),
        ("failed", "failure", true),
        ("kept", "failure", false),
    ];
    for (id, kind, _) in copies {
        let named = format!("{bank}-{id}");
        let mut row = journal(&bank, id, kind, None);
        row.entity_id.clone_from(&named);
        store.journal_append(&row).unwrap();
        let mut letter = dead_letter(&bank, id, kind, None);
        letter.envelope_json = serde_json::json!({
            "entity_kind": kind,
            "entity_id": named,
            "content": {"mode": "plain",
                        "data": {"item": {"subject_id": kept}, "gist": format!("mark of {id}")}},
        })
        .to_string();
        store.dead_letter_open(&letter).unwrap();
        let detail = serde_json::json!({"task_id": named, "note": format!("mark of {id}")});
        store
            .record_audit_event(&bank, "task_upsert", Some(&live), "agent", &detail)
            .unwrap();
    }

    let outcome = store
        .erase_subject(&spec(&bank, &erased, &unique("request")))
        .unwrap();
    assert_eq!(outcome.derived_items_purged, 1);

    let carriers = |table: &str| {
        store.strings(
            &format!("SELECT item_id FROM {table} WHERE bank_id = $1"),
            &bank,
        )
    };
    assert_eq!(carriers("task_records"), [live.as_str()]);
    assert_eq!(carriers("failure_records"), [live.as_str()]);
    for (id, kind, blanked) in copies {
        assert_eq!(journal_blanked(store, &bank, id), blanked, "{kind} {id}");
        for (table, column) in [
            ("sync_dead_letter", "envelope_json"),
            ("audit_events", "detail_json"),
        ] {
            let holding = format!(
                "SELECT bank_id FROM {table} WHERE bank_id = $1 AND {column} LIKE '%mark of {id}%'"
            );
            let gone = store.strings(&holding, &bank).is_empty();
            assert_eq!(gone, blanked, "{kind} {id} in {table}");
        }
    }
}

#[test]
fn sqlite_the_records_of_a_derived_item_go() {
    on_sqlite(|open| the_records_of_a_derived_item_go(&open()));
}

#[test]
fn postgres_the_records_of_a_derived_item_go() {
    crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres(|open| {
        the_records_of_a_derived_item_go(&open());
    });
}
