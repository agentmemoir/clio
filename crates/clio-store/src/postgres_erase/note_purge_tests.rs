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

use crate::compliance_store::ComplianceStore;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_notes_fixtures::{
    NOTE_TABLES, Notes, rows_without_an_object, seed_notes, seed_separator_id,
};
use crate::erase_test_support::{local_kms, spec, unique};
use crate::migrate::IntoAmError;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;

fn strings(s: &PostgresStore, sql: &str) -> Vec<String> {
    s.with_client(|client| {
        let rows = client.query(sql, &[]).am("test query")?;
        Ok(rows.iter().map(|row| row.get(0)).collect())
    })
    .expect(sql)
}

/// Every table with a row that holds `text` in any column.
fn tables_holding(s: &PostgresStore, text: &str) -> Vec<String> {
    strings(
        s,
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'
         ORDER BY table_name",
    )
    .into_iter()
    .filter(|table| {
        let sql = format!(
            "SELECT 'hit' FROM \"{table}\" t
             WHERE strpos(row_to_json(t)::text, '{text}') > 0 LIMIT 1"
        );
        !strings(s, &sql).is_empty()
    })
    .collect()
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
    let notes = seed_notes(s);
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
    assert_eq!(tables_holding(&s, &notes.erased), NOTE_TABLES);
    assert_eq!(tables_holding(&s, &notes.kept), NOTE_TABLES);
    let before = events(&s, &notes.bank);

    erase(&s, &notes);

    assert_eq!(tables_holding(&s, &notes.erased), [""; 0]);
    assert_eq!(tables_holding(&s, &notes.kept), NOTE_TABLES);
    assert_eq!(events(&s, &notes.bank), before);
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
fn postgres_an_item_id_with_a_separator_does_not_stop_an_erasure() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let s = schema.open();
    let (bank, subject) = seed_separator_id(&s);
    s.erase_subject(&spec(&bank, &subject, &unique("req")))
        .expect("erase");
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
