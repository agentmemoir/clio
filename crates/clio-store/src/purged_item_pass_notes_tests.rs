// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which notes, record ids, and push watermarks
//! the first open clears in a database that records an erasure, on SQLite and Postgres.
//!
//! ## Owns
//! - A marker in every note column, conflict, emptied journal row, and watermark about
//!   erased records, and the scan of every table for it
//! - The notes of live items, of a bank without an erasure, and of a store without one
//!
//! ## Does not own
//! - The records and the sync copies the pass clears (`purged_item_pass_tests`)
//! - Which notes keep their text (`erase_notes_tests`)
//!
//! ## Boundary
//!
//! A new column the purge of the notes clears should add its marker here.
//!
//! Test-only. Never compiled into production builds.

use super::purged_item_pass_tests::NO_SETTING;
use crate::conflict_id_fixtures::contest;
use crate::copy_owner_fixtures::journal;
use crate::distilled_unit::HUB_DISTILL_EDGE_RELATIONSHIP;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_notes_fixtures::{NOTE_TABLES, Notes, rows_about_no_stored_record, seed_notes};
use crate::erase_sync_copies::ERASED_SYNC_PAYLOAD;
use crate::erase_test_support::{local_kms, memory_item};
use crate::hygiene_store::HygieneStore;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::postgres_erase::note_purge::note_purge_tests;
use crate::push_watermark::{decode_watermark, encode_watermark};
use crate::sqlite_erase_notes::sqlite_erase_notes_tests;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, on_sqlite, shred_shared_key};
use crate::sync_store_rows::WM_ENTITY_SEP;
use crate::test_unique::unique;
use serde_json::json;
use std::sync::Arc;

/// The kinds whose id is text a caller chose, or ends with it.
const NAMED_KINDS: [&str; 3] = ["assoc_edge", "task", "failure"];

/// The tables that hold text about an erased record once its links are gone.
const LEFT_IN: [&str; 5] = [
    "audit_events",
    "hygiene_audit_logs",
    "items",
    "sync_conflicts",
    "sync_mutations",
];

/// Leave of the subject of `notes` what a shared key and a purge without the notes
/// leave: the item rows, one of them without content, and no link and no belief.
fn erase_records_alone(store: &impl SlotStore, notes: &Notes) {
    let Notes {
        bank,
        subject,
        belief,
        ..
    } = notes;
    let gone = format!(
        "(SELECT id FROM items WHERE bank_id = '{bank}'
           AND (subject_id = '{subject}' OR content_ciphertext IS NULL))"
    );
    store.sql(&format!(
        "UPDATE items SET content_ciphertext = NULL WHERE id IN (
           SELECT source_id FROM assoc_edges
           WHERE relationship = '{HUB_DISTILL_EDGE_RELATIONSHIP}' AND target_id IN {gone});
         DELETE FROM assoc_edges WHERE source_id IN {gone} OR target_id IN {gone};
         DELETE FROM belief_confidence_entries WHERE belief_id = '{belief}';
         DELETE FROM beliefs WHERE id = '{belief}';
         DELETE FROM subject_bank_keys WHERE subject_id = '{subject}'"
    ));
    shred_shared_key(store, subject);
}

/// Store an emptied journal row of each kind that still has its id, and a conflict about
/// a task and a failure no table holds. The ids hold `text`.
fn name_lost_records(store: &impl SlotStore, bank: &str, text: &str) {
    for kind in NAMED_KINDS {
        let mut row = journal(bank, kind, kind, None);
        row.content_sealed = Some(ERASED_SYNC_PAYLOAD.into());
        row.client_encrypted = false;
        store.journal_append(&row).unwrap();
        store.sql(&format!(
            "UPDATE sync_mutations SET entity_id = '{text}-{kind}'
             WHERE bank_id = '{bank}' AND sync_mutation_id = '{}'",
            row.sync_mutation_id
        ));
    }
    for kind in ["task", "failure"] {
        contest(store, bank, kind, &format!("{text}-{kind}"));
    }
}

/// Store the watermark of a push whose last row was the link `text`.
fn add_watermark(store: &impl SlotStore, bank: &str, text: &str) {
    let token = encode_watermark(bank, &format!("t0{WM_ENTITY_SEP}{text}"));
    store.sql(&format!(
        "INSERT INTO sync_cursors (bank_id, peer_id, cursor_token, created_at, updated_at)
         VALUES ('{bank}', 'push_wm:assoc_edge', '{token}', 't0', 't0')"
    ));
}

/// What the watermark of `bank` names.
fn watermark(store: &impl SlotStore, bank: &str) -> String {
    let query = "SELECT cursor_token FROM sync_cursors WHERE bank_id = $1";
    decode_watermark(bank, &store.strings(query, bank)[0]).unwrap()
}

/// Every row of `bank` that holds `text` in a note or an id, sorted.
fn rows_with(store: &impl SlotStore, bank: &str, text: &str) -> Vec<String> {
    let query = format!(
        "SELECT line FROM (
           SELECT bank_id, id || '|' || COALESCE(item_id, '') || '|' || detail_json AS line
             FROM audit_events
           UNION ALL SELECT bank_id, id || '|' || item_id || '|' || detail_json
             FROM hygiene_audit_logs
           UNION ALL SELECT bank_id, id || '|' || COALESCE(discard_reason, '') || '|'
             || COALESCE(hygiene_flag, '') || '|' || COALESCE(source_ref, '') || '|'
             || COALESCE(content_ciphertext, '') FROM items
           UNION ALL SELECT bank_id, entity_id || '|' || winner_mutation_id FROM sync_conflicts
           UNION ALL SELECT bank_id, id || '|' || COALESCE(relationship, '') FROM assoc_edges
         ) AS found WHERE bank_id = $1 AND line LIKE '%{text}%'"
    );
    let mut rows = store.strings(&query, bank);
    rows.sort_unstable();
    rows
}

/// Store a note about a removed record and a watermark in a bank with one live item.
fn seed_quiet_bank(store: &impl SlotStore, text: &str) -> String {
    let bank = unique("quiet-bank");
    let item = memory_item(&bank, &unique("item"), &unique("quiet-subject"));
    store.create_memory_item(&item, "agent").unwrap();
    let note = json!({"note": text});
    store
        .record_audit_event(&bank, "removed", Some("a-removed-record"), "agent", &note)
        .unwrap();
    contest(store, &bank, "task", &format!("{text}-task"));
    add_watermark(store, &bank, text);
    bank
}

/// The first open leaves no text about an erased record in any table. The rows about
/// live items stay as they are, and so do the notes of a bank no erasure worked in.
fn the_first_open_clears_the_notes_of_erased_records<S: SlotStore + HygieneStore>(
    open: &dyn Fn() -> S,
    tables_holding: &dyn Fn(&S, &str) -> Vec<String>,
) {
    let store = open();
    let notes = seed_notes(&store, "");
    let Notes {
        bank, erased, kept, ..
    } = &notes;
    let context = store.correct_context(bank, &notes.belief, erased);
    context.unwrap();
    store.sql(&rows_about_no_stored_record(&notes));
    name_lost_records(&store, bank, erased);
    add_watermark(&store, bank, erased);
    let quiet = unique("quiet-note");
    let quiet_bank = seed_quiet_bank(&store, &quiet);
    erase_records_alone(&store, &notes);
    assert_eq!(tables_holding(&store, erased), LEFT_IN);
    assert_eq!(tables_holding(&store, kept), NOTE_TABLES);
    let [live, elsewhere] = [
        rows_with(&store, bank, kept),
        rows_with(&store, &quiet_bank, &quiet),
    ];
    store.sql(NO_SETTING);
    drop(store);

    let store = open();
    assert_eq!(tables_holding(&store, erased), [""; 0]);
    assert_eq!(tables_holding(&store, &notes.removed), [""; 0]);
    assert_eq!(rows_with(&store, bank, kept), live);
    assert_eq!(rows_with(&store, &quiet_bank, &quiet), elsewhere);
    for bank in [bank, &quiet_bank] {
        assert_eq!(watermark(&store, bank), format!("t0{WM_ENTITY_SEP}"));
    }
}

/// A store that records no erasure keeps each note and the row a watermark names.
fn the_first_open_keeps_the_notes_of_a_store_without_an_erasure<S: SlotStore>(
    open: &dyn Fn() -> S,
) {
    let store = open();
    let text = unique("quiet-note");
    let bank = seed_quiet_bank(&store, &text);
    let before = rows_with(&store, &bank, &text);
    assert_eq!(before.len(), 2);
    store.sql(NO_SETTING);
    drop(store);

    let store = open();
    assert_eq!(rows_with(&store, &bank, &text), before);
    assert_eq!(watermark(&store, &bank), format!("t0{WM_ENTITY_SEP}{text}"));
}

/// Run a scenario on a Postgres schema of its own, as the pass reads every bank.
fn on_schema(scenario: impl FnOnce(&dyn Fn() -> PostgresStore)) {
    let _guard = crate::pg_lock::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let kms = local_kms();
    scenario(&|| PostgresStore::open(schema.url(), Arc::clone(&kms)).unwrap());
}

#[test]
fn sqlite_the_first_open_clears_the_notes_of_erased_records() {
    on_sqlite(|open| {
        the_first_open_clears_the_notes_of_erased_records(
            open,
            &sqlite_erase_notes_tests::tables_holding,
        );
    });
}

#[test]
fn postgres_the_first_open_clears_the_notes_of_erased_records() {
    on_schema(|open| {
        the_first_open_clears_the_notes_of_erased_records(open, &note_purge_tests::tables_holding);
    });
}

#[test]
fn sqlite_the_first_open_keeps_the_notes_of_a_store_without_an_erasure() {
    on_sqlite(|open| the_first_open_keeps_the_notes_of_a_store_without_an_erasure(open));
}

#[test]
fn postgres_the_first_open_keeps_the_notes_of_a_store_without_an_erasure() {
    on_schema(|open| the_first_open_keeps_the_notes_of_a_store_without_an_erasure(open));
}
