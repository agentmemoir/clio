// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite proof that a verified erasure leaves
//! no free-text note about the subject's records in any table, and that the
//! audit table accepts no other change.
//!
//! ## Owns
//! - The every-table marker scan before and after an erasure
//! - The kept audit rows, and the notes of records that stay
//! - The audit trigger's refusals and its upgrade on an existing file
//!
//! ## Does not own
//! - Postgres parity (`postgres_erase::note_purge`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::DETAIL_WITHOUT_NOTES;
use crate::compliance_store::ComplianceStore;
use crate::erase_notes::NOTE_KEYS;
use crate::erase_notes_fixtures::{
    NOTE_TABLES, Notes, PLAIN_DETAIL_KEYS, rows_about_no_stored_record, rows_without_an_object,
    seed_notes, special_parts,
};
use crate::erase_test_support::{local_kms, spec, unique};
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::test_unique::scratch_dir;

fn strings(s: &SqliteStore, sql: &str) -> Vec<String> {
    s.with_conn(|conn| {
        let mut stmt = conn.prepare(sql).am("test prepare")?;
        let rows = stmt.query_map([], |r| r.get(0)).am("test query")?;
        rows.collect::<Result<Vec<_>, _>>().am("test rows")
    })
    .expect(sql)
}

/// Every table with a column that holds `text`.
pub(crate) fn tables_holding(s: &SqliteStore, text: &str) -> Vec<String> {
    strings(
        s,
        "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
    )
    .into_iter()
    .filter(|table| {
        strings(s, &format!("SELECT name FROM pragma_table_info('{table}')"))
            .iter()
            .any(|column| {
                let sql = format!(
                    "SELECT 'hit' FROM \"{table}\"
                 WHERE instr(CAST(\"{column}\" AS TEXT), '{text}') > 0 LIMIT 1"
                );
                !strings(s, &sql).is_empty()
            })
    })
    .collect()
}

/// The parts of the bank's audit rows an erasure keeps.
fn events(s: &SqliteStore, bank: &str) -> Vec<String> {
    strings(
        s,
        &format!(
            "SELECT id || '|' || operation || '|' || actor || '|' || created_at
             FROM audit_events WHERE bank_id = '{bank}' AND operation <> 'compliance_erase'
             ORDER BY id"
        ),
    )
}

fn seeded(s: &SqliteStore) -> Notes {
    seeded_with(s, "")
}

fn seeded_with(s: &SqliteStore, part: &str) -> Notes {
    let notes = seed_notes(s, part);
    s.correct_belief_context(
        &notes.bank,
        &notes.belief,
        "new context",
        &notes.erased,
        "agent",
    )
    .expect("belief correct");
    notes
}

fn erase(s: &SqliteStore, notes: &Notes) {
    s.erase_subject(&spec(&notes.bank, &notes.subject, &unique("req")))
        .expect("erase");
}

#[test]
fn erasure_leaves_no_note_about_the_subjects_records_in_any_table() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let notes = seeded(&s);
    s.test_execute(&rows_about_no_stored_record(&notes))
        .expect("rows about no stored record");
    assert_eq!(tables_holding(&s, &notes.erased), NOTE_TABLES);
    assert_eq!(tables_holding(&s, &notes.kept), NOTE_TABLES);
    assert_eq!(tables_holding(&s, &notes.removed), ["audit_events"]);
    let before = events(&s, &notes.bank);

    erase(&s, &notes);

    assert_eq!(tables_holding(&s, &notes.erased), [""; 0]);
    assert_eq!(tables_holding(&s, &notes.removed), [""; 0]);
    assert_eq!(tables_holding(&s, &notes.kept), NOTE_TABLES);
    assert_eq!(events(&s, &notes.bank), before);
}

#[test]
fn an_erasure_takes_the_ids_of_lost_records_out_of_the_conflicts() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    crate::conflict_id_fixtures::an_erasure_takes_the_ids_of_lost_records(&s);
}

#[test]
fn an_erasure_takes_the_key_of_an_empty_persona_row() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    crate::conflict_id_fixtures::an_erasure_takes_the_key_of_an_empty_persona_row(&s);
}

#[test]
fn every_detail_key_of_the_seeded_rows_is_listed() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let notes = seeded(&s);
    s.test_execute(&rows_about_no_stored_record(&notes))
        .expect("rows about no stored record");
    let keys = |table: &str| {
        format!(
            "SELECT DISTINCT key.key FROM {table} AS row, json_each(row.detail_json) AS key
             WHERE json_valid(row.detail_json) AND json_type(row.detail_json) = 'object'"
        )
    };
    let found = strings(
        &s,
        &format!(
            "{} UNION {} ORDER BY 1",
            keys("audit_events"),
            keys("hygiene_audit_logs")
        ),
    );
    let mut listed: Vec<&str> = NOTE_KEYS.into_iter().chain(PLAIN_DETAIL_KEYS).collect();
    listed.sort_unstable();
    assert_eq!(
        found, listed,
        "decide whether a new detail key holds free text"
    );
}

#[test]
fn a_repeated_erasure_clears_the_notes_an_earlier_one_left() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let notes = seeded(&s);
    erase(&s, &notes);
    s.test_execute(&rows_about_no_stored_record(&notes))
        .expect("rows about no stored record");
    assert_eq!(tables_holding(&s, &notes.erased), ["audit_events"]);
    erase(&s, &notes);
    assert_eq!(tables_holding(&s, &notes.erased), [""; 0]);
    assert_eq!(tables_holding(&s, &notes.kept), NOTE_TABLES);
}

#[test]
fn a_repeated_erasure_clears_a_note_written_after_the_first() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let notes = seeded(&s);
    erase(&s, &notes);
    s.test_execute(&format!(
        "UPDATE items SET hygiene_flag = '{}' WHERE subject_id = '{}'",
        notes.erased, notes.subject
    ))
    .expect("later note");
    erase(&s, &notes);
    assert_eq!(tables_holding(&s, &notes.erased), [""; 0]);
}

#[test]
fn detail_that_is_not_an_object_becomes_a_marker() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let notes = seeded(&s);
    s.test_execute(&rows_without_an_object(&notes))
        .expect("rows without an object");
    erase(&s, &notes);
    assert_eq!(tables_holding(&s, &notes.erased), [""; 0]);
    let details = strings(
        &s,
        "SELECT replace(detail_json, ' ', '') FROM audit_events WHERE id LIKE 'no-object-%'",
    );
    assert_eq!(details, ["{\"erased\":true}"; 4]);
}

#[test]
fn erasure_is_complete_whatever_the_ids_and_notes_hold() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let nul = ["\0", "\0\u{1f}"].map(str::to_owned);
    for part in nul.into_iter().chain(special_parts()) {
        let notes = seeded_with(&s, &part);
        assert_eq!(tables_holding(&s, &notes.erased), NOTE_TABLES, "{part:?}");
        s.erase_subject(&spec(&notes.bank, &notes.subject, &unique("req")))
            .unwrap_or_else(|err| panic!("{part:?}: {err:?}"));
        assert_eq!(tables_holding(&s, &notes.erased), [""; 0], "{part:?}");
        assert_eq!(tables_holding(&s, &notes.kept), NOTE_TABLES, "{part:?}");
    }
}

#[test]
fn the_audit_table_refuses_the_rewrite_with_any_other_change() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let notes = seeded(&s);
    s.record_audit_event(
        &notes.bank,
        "graph_link",
        Some("other\u{1f}id"),
        "agent",
        &serde_json::json!({}),
    )
    .expect("another id with a separator");
    let rewrite = format!("UPDATE audit_events SET detail_json = {DETAIL_WITHOUT_NOTES}");
    let edges = "WHERE item_id LIKE 'expl%'";
    let cut = "substr(item_id, 1, instr(substr(item_id, 6), char(31)) + 4)";
    let blob = format!("item_id = CAST({cut} AS BLOB)");
    for change in [
        blob.as_str(),
        "item_id = NULL",
        "item_id = 'expl'",
        "item_id = item_id || 'other'",
        "item_id = 'expl' || char(31) || 'other'",
        "item_id = substr(item_id, 1, length(item_id) - 1)",
        "id = id || 'other'",
        "bank_id = 'other'",
        "operation = 'other'",
        "category = 'other'",
        "epistemic_kind = 'other'",
        "confidence = 0.25",
        "admission_score = 0.25",
        "actor = 'other'",
        "hygiene_action = 'other'",
        "created_at = 'other'",
    ] {
        let sql = format!("{rewrite}, {change} {edges}");
        let err = s.test_execute(&sql).expect_err(change);
        assert!(err.message.contains("append-only"), "{change}: {err:?}");
    }
    let err = s
        .test_execute(&format!(
            "{rewrite}, item_id = 'other' WHERE item_id LIKE 'other%'"
        ))
        .expect_err("a cut of another id");
    assert!(err.message.contains("append-only"), "{err:?}");
    s.test_execute(&format!("{rewrite} {edges}"))
        .expect("the rewrite alone");
    s.test_execute(&format!("{rewrite}, item_id = {cut} {edges}"))
        .expect("the cut as text");
}

#[test]
fn the_audit_table_refuses_every_other_change() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let notes = seeded(&s);
    s.test_execute(&rows_without_an_object(&notes))
        .expect("rows without an object");
    for sql in [
        "UPDATE audit_events SET detail_json = '{}'",
        "UPDATE audit_events SET detail_json = json_replace(detail_json, '$.reason', 'other')",
        "UPDATE audit_events SET item_id = NULL",
        "UPDATE audit_events SET item_id = 'expl'",
        "UPDATE audit_events SET category = 'other'",
        "UPDATE audit_events SET actor = 'other'",
        "UPDATE audit_events SET operation = 'other'",
        "UPDATE audit_events SET bank_id = 'other'",
        "UPDATE audit_events SET id = id || 'other'",
        "UPDATE audit_events SET rowid = rowid + 1000",
        "UPDATE audit_events SET rowid = rowid + 1000, detail_json = '{\"erased\":true}'
         WHERE id = 'no-object-0'",
        "UPDATE audit_events SET created_at = 'other'",
        "DELETE FROM audit_events",
    ] {
        let err = s.test_execute(sql).expect_err(sql);
        assert!(err.message.contains("append-only"), "{sql}: {err:?}");
    }
}

#[test]
fn opening_a_file_from_an_earlier_version_lets_its_notes_be_erased() {
    let dir = scratch_dir("erase-notes");
    let path = dir.join("clio.db");
    let kms = local_kms();
    let s = SqliteStore::open(&path, kms.clone()).expect("sqlite");
    let notes = seeded(&s);
    s.test_execute(
        "DROP TRIGGER IF EXISTS audit_events_no_rewrite;
         DROP TRIGGER IF EXISTS audit_events_no_update;
         CREATE TRIGGER audit_events_no_update BEFORE UPDATE ON audit_events
         BEGIN SELECT RAISE(ABORT, 'audit_events is append-only: UPDATE rejected'); END;",
    )
    .expect("earlier trigger");
    let refused = s
        .erase_subject(&spec(&notes.bank, &notes.subject, &unique("req")))
        .expect_err("the earlier trigger refuses");
    assert!(refused.message.contains("restart this node"), "{refused:?}");
    drop(s);

    let s = SqliteStore::open(&path, kms).expect("reopen");
    erase(&s, &notes);
    assert_eq!(tables_holding(&s, &notes.erased), [""; 0]);
    drop(s);
    let _ = std::fs::remove_dir_all(dir);
}
