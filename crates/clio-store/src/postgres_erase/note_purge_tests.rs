// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres proof that a verified erasure
//! leaves no free-text note about the subject's records in any table, and that
//! the audit table accepts no other change.
//!
//! ## Owns
//! - The every-table marker scan before and after an erasure
//! - The kept audit rows, and the notes of records that stay
//! - The audit trigger's refusals and its upgrade on an existing database
//!
//! ## Does not own
//! - SQLite parity (`sqlite_erase_notes`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds. Every case runs in a
//! private schema (`ScopedSchema`).

use super::purge_bank_notes;
use crate::compliance_store::ComplianceStore;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_notes::BankNotes;
use crate::erase_notes_fixtures::{
    NOTE_TABLES, Notes, rows_about_no_stored_record, rows_without_an_object, seed_notes,
    special_parts,
};
use crate::erase_test_support::{local_kms, memory_item, spec, unique};
use crate::migrate::IntoAmError;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{connect, session_of};
use crate::store::Store;
use serde_json::json;
use std::time::{Duration, Instant};

fn strings(s: &PostgresStore, sql: &str) -> Vec<String> {
    s.with_client(|client| {
        let rows = client.query(sql, &[]).am("test query")?;
        Ok(rows.iter().map(|row| row.get(0)).collect())
    })
    .expect(sql)
}

/// Every table with a row that holds `text` in any column.
pub(crate) fn tables_holding(s: &PostgresStore, text: &str) -> Vec<String> {
    let probes: Vec<String> = strings(
        s,
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'",
    )
    .iter()
    .map(|table| {
        format!(
            "SELECT '{table}'::text AS name WHERE EXISTS
               (SELECT 1 FROM \"{table}\" t WHERE strpos(row_to_json(t)::text, '{text}') > 0)"
        )
    })
    .collect();
    strings(s, &format!("{} ORDER BY name", probes.join(" UNION ALL ")))
}

/// The parts of the bank's audit rows an erasure keeps.
fn events(s: &PostgresStore, bank: &str) -> Vec<String> {
    strings(
        s,
        &format!(
            "SELECT id || '|' || operation || '|' || actor || '|' || created_at
             FROM audit_events WHERE bank_id = '{bank}' AND operation <> 'compliance_erase'
             ORDER BY id"
        ),
    )
}

fn seeded(s: &PostgresStore) -> Notes {
    seeded_with(s, "")
}

fn seeded_with(s: &PostgresStore, part: &str) -> Notes {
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

fn erase(s: &PostgresStore, notes: &Notes) {
    s.erase_subject(&spec(&notes.bank, &notes.subject, &unique("req")))
        .expect("erase");
}

#[test]
fn postgres_erasure_leaves_no_note_about_the_subjects_records_in_any_table() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let s = schema.open();
    let notes = seeded(&s);
    schema
        .execute(&rows_about_no_stored_record(&notes))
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

/// The purge waits for a locked table between its reads, and a record and its
/// note are committed while it waits.
#[test]
fn postgres_note_purge_keeps_the_note_of_a_record_committed_while_it_runs() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let (s, writer) = (schema.open(), schema.open());
    let [bank, item, gone, kept] = ["bank", "item", "gone", "kept"].map(unique);
    let note = |about: &str, text: &str| {
        let detail = json!({ "note": text });
        writer
            .record_audit_event(&bank, "validate_attest", Some(about), "agent", &detail)
            .expect("note");
    };
    note("no-record", &gone);
    let mut holder = crate::pg_tls::connect(schema.url()).expect("holder");
    let mut held = holder.transaction().expect("begin");
    held.batch_execute("LOCK TABLE assoc_edges IN ACCESS EXCLUSIVE MODE")
        .expect("lock");
    let session = session_of(&mut held);
    std::thread::scope(|scope| {
        let purge = scope.spawn(|| {
            s.with_client(|client| {
                let mut tx = client.transaction().am("begin")?;
                purge_bank_notes(&mut tx, &bank, &BankNotes::default())?;
                tx.commit().am("commit")
            })
        });
        let mut observer = connect();
        let blocked = "SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))";
        let deadline = Instant::now() + Duration::from_secs(30);
        while observer
            .query(blocked, &[&session])
            .expect("waiters")
            .is_empty()
        {
            assert!(
                !purge.is_finished() && Instant::now() < deadline,
                "the purge waits for the lock"
            );
        }
        writer
            .create_memory_item(&memory_item(&bank, &item, "holder"), "agent")
            .expect("record");
        note(&item, &kept);
        held.commit().expect("release");
        purge.join().expect("thread").expect("purge");
    });
    assert_eq!(tables_holding(&s, &gone), [""; 0]);
    assert_eq!(tables_holding(&s, &kept), ["audit_events"]);
}

#[test]
fn postgres_erasure_takes_the_ids_of_lost_records_out_of_the_conflicts() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    crate::conflict_id_fixtures::an_erasure_takes_the_ids_of_lost_records(&schema.open());
}

#[test]
fn postgres_erasure_takes_the_key_of_an_empty_persona_row() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    crate::conflict_id_fixtures::an_erasure_takes_the_key_of_an_empty_persona_row(&schema.open());
}

#[test]
fn postgres_repeated_erasure_clears_the_notes_an_earlier_one_left() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let s = schema.open();
    let notes = seeded(&s);
    erase(&s, &notes);
    schema
        .execute(&rows_about_no_stored_record(&notes))
        .expect("rows about no stored record");
    assert_eq!(tables_holding(&s, &notes.erased), ["audit_events"]);
    erase(&s, &notes);
    assert_eq!(tables_holding(&s, &notes.erased), [""; 0]);
    assert_eq!(tables_holding(&s, &notes.kept), NOTE_TABLES);
}

#[test]
fn postgres_detail_that_is_not_an_object_becomes_a_marker() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let s = schema.open();
    let notes = seeded(&s);
    schema
        .execute(&rows_without_an_object(&notes))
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
fn postgres_erasure_is_complete_whatever_the_ids_and_notes_hold() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let s = schema.open();
    for part in special_parts() {
        let notes = seeded_with(&s, &part);
        assert_eq!(tables_holding(&s, &notes.erased), NOTE_TABLES, "{part:?}");
        s.erase_subject(&spec(&notes.bank, &notes.subject, &unique("req")))
            .unwrap_or_else(|err| panic!("{part:?}: {err:?}"));
        assert_eq!(tables_holding(&s, &notes.erased), [""; 0], "{part:?}");
        assert_eq!(tables_holding(&s, &notes.kept), NOTE_TABLES, "{part:?}");
    }
}

#[test]
fn postgres_audit_table_refuses_the_rewrite_with_any_other_change() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let s = schema.open();
    let notes = seeded(&s);
    s.record_audit_event(
        &notes.bank,
        "graph_link",
        Some("other\u{1f}id"),
        "agent",
        &serde_json::json!({}),
    )
    .expect("another id with a separator");
    let rewrite = "UPDATE audit_events SET detail_json = audit_detail_without_notes(detail_json)";
    let edges = "WHERE item_id LIKE 'expl%'";
    for change in [
        "item_id = NULL",
        "item_id = 'expl'",
        "item_id = item_id || 'other'",
        "item_id = 'expl' || chr(31) || 'other'",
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
        let err = schema.execute(&sql).expect_err(change);
        assert!(err.message.contains("append-only"), "{change}: {err:?}");
    }
    let err = schema
        .execute(&format!(
            "{rewrite}, item_id = 'other' WHERE item_id LIKE 'other%'"
        ))
        .expect_err("a cut of another id");
    assert!(err.message.contains("append-only"), "{err:?}");
    schema
        .execute(&format!("{rewrite} {edges}"))
        .expect("the rewrite alone");
}

#[test]
fn postgres_audit_check_uses_only_built_in_functions() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let s = schema.open();
    seeded(&s);
    let name = strings(&s, "SELECT current_schema()::text").remove(0);
    let err = schema
        .execute(&format!(
            "CREATE FUNCTION {name}.jsonb_typeof(jsonb) RETURNS text
             LANGUAGE sql AS $$ SELECT 'array'::text $$;
             SET search_path = {name}, pg_catalog;
             UPDATE audit_events SET detail_json = '{{\"erased\": true}}'
             WHERE item_id LIKE 'expl%'"
        ))
        .expect_err("a function of the caller's schema");
    assert!(err.message.contains("append-only"), "{err:?}");
}

#[test]
fn postgres_audit_rewrite_works_whatever_the_callers_search_path() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let s = schema.open();
    let notes = seeded(&s);
    let name = strings(&s, "SELECT current_schema()::text").remove(0);
    schema
        .execute(&format!(
            "SET search_path = pg_catalog;
             UPDATE {name}.audit_events
             SET detail_json = {name}.audit_detail_without_notes(detail_json)
             WHERE bank_id = '{}'",
            notes.bank
        ))
        .expect("rewrite");
}

#[test]
fn postgres_audit_table_refuses_every_other_change() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let s = schema.open();
    seeded(&s);
    for sql in [
        "UPDATE audit_events SET detail_json = '{}'",
        "UPDATE audit_events SET detail_json =
             jsonb_set(detail_json::jsonb, '{reason}', '\"other\"', false)::text",
        "UPDATE audit_events SET item_id = NULL",
        "UPDATE audit_events SET item_id = 'expl'",
        "UPDATE audit_events SET category = 'other'",
        "UPDATE audit_events SET actor = 'other'",
        "UPDATE audit_events SET operation = 'other'",
        "UPDATE audit_events SET bank_id = 'other'",
        "UPDATE audit_events SET id = id || 'other'",
        "UPDATE audit_events SET created_at = 'other'",
        "DELETE FROM audit_events",
    ] {
        let err = schema.execute(sql).expect_err(sql);
        assert!(err.message.contains("append-only"), "{sql}: {err:?}");
    }
}

#[test]
fn postgres_opening_an_earlier_database_lets_its_notes_be_erased() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let kms = local_kms();
    let s = PostgresStore::open(schema.url(), kms.clone()).expect("store");
    let notes = seeded(&s);
    schema
        .execute(
            "CREATE OR REPLACE FUNCTION audit_events_immutable() RETURNS trigger
             LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION 'audit_events is append-only: % rejected', TG_OP; END; $$;
             UPDATE schema_settings SET value = '1' WHERE key = 'postgres_bootstrap_version';",
        )
        .expect("earlier trigger");
    let refused = s
        .erase_subject(&spec(&notes.bank, &notes.subject, &unique("req")))
        .expect_err("the earlier trigger refuses");
    assert!(refused.message.contains("restart this node"), "{refused:?}");
    drop(s);
    schema
        .execute("DROP FUNCTION audit_detail_without_notes(text)")
        .expect("no helper in an earlier database");

    let s = PostgresStore::open(schema.url(), kms).expect("reopen");
    erase(&s, &notes);
    assert_eq!(tables_holding(&s, &notes.erased), [""; 0]);
}
