// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which tables take no row from a
//! connection without the mark of this release, on both backends.
//!
//! ## Owns
//! - The refusal of an insert and of an update on every gated table
//! - The `SQLite` triggers of an open: all of them or none
//! - The list of the tables without the gate
//!
//! ## Does not own
//! - The binary of an older release on a store (`bank_key_slots`)
//!
//! ## Boundary
//!
//! Tests here break when a new table is neither gated nor listed.
//!
//! Test-only. Never compiled into production builds.

use super::{REFUSAL, mark_sqlite, tables};
use crate::pg_scoped_schema::ScopedSchema;

/// The tables an older release can still write. They hold settings, bank names,
/// and the records of requests, events and copies, and no subject content.
const WITHOUT_GATE: [&str; 12] = [
    "archive_experiments",
    "banks",
    "copy_inventory",
    "durable_requests",
    "erasure_adapters",
    "export_destinations",
    "local_erasure_journal",
    "local_events",
    "peer_actions",
    "restore_guards",
    "schema_settings",
    "subject_family_links",
];

#[test]
fn sqlite_takes_no_row_from_a_connection_without_the_mark() {
    let dir = std::env::temp_dir().join(format!(
        "clio-store-gate-{}",
        crate::test_unique::unique("sqlite")
    ));
    let kms = crate::erase_test_support::local_kms();
    let store = crate::sqlite::SqliteStore::open(&dir, kms).unwrap();
    let conn = rusqlite::Connection::open(&dir).unwrap();
    for table in tables() {
        let column: String = conn
            .query_row(
                "SELECT name FROM pragma_table_info(?1) LIMIT 1",
                [table],
                |row| row.get(0),
            )
            .unwrap();
        for sql in [
            format!("INSERT INTO {table} DEFAULT VALUES"),
            format!("UPDATE {table} SET {column} = {column}"),
        ] {
            let refused = conn.prepare(&sql).unwrap_err().to_string();
            assert!(refused.contains(REFUSAL), "{sql}: {refused}");
        }
    }
    let key = "INSERT INTO subject_keys (subject_id, dek_ref, created_at) VALUES ('s', 'r', 't')";
    mark_sqlite(&conn).unwrap();
    conn.execute_batch(key).unwrap();

    let mut open: Vec<String> = store
        .with_conn(|conn| crate::sqlite_snapshot::user_tables(conn))
        .unwrap()
        .into_iter()
        // The search indexes are virtual tables, which take no trigger.
        .filter(|table| !table.starts_with("items_fts") && !table.starts_with("item_embeddings"))
        .filter(|table| !tables().any(|gated| gated == table))
        .collect();
    open.sort();
    assert_eq!(open, WITHOUT_GATE);
    drop((store, conn));
    let _ = std::fs::remove_file(&dir);
}

#[test]
fn sqlite_gets_every_trigger_or_none() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    let all: Vec<&str> = tables().collect();
    let (last, others) = all.split_last().unwrap();
    for table in others {
        conn.execute_batch(&format!("CREATE TABLE {table} (bank_id TEXT)"))
            .unwrap();
    }
    let triggers = |conn: &rusqlite::Connection| -> usize {
        let sql = "SELECT count(*) FROM sqlite_master WHERE type = 'trigger'";
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    };

    let missing = crate::sqlite::install_triggers(&mut conn).unwrap_err();
    assert!(missing.message.contains(last), "{missing:?}");
    assert_eq!(triggers(&conn), 0);

    conn.execute_batch(&format!("CREATE TABLE {last} (id TEXT)"))
        .unwrap();
    crate::sqlite::install_triggers(&mut conn).unwrap();
    let banks = crate::bank_registration::BANK_SCOPED_TABLES.len();
    assert_eq!(triggers(&conn), banks + 2 * all.len());
}

#[test]
fn postgres_takes_no_row_from_a_connection_without_the_mark() {
    let Some(url) = crate::pg_skip::pg_url_or_skip("the store gate test") else {
        return;
    };
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&url);
    drop(schema.open());
    for table in tables() {
        let insert = format!("INSERT INTO {table} DEFAULT VALUES");
        let refused = schema
            .execute(&format!("RESET clio.store_format; {insert}"))
            .unwrap_err();
        assert!(refused.message.contains(REFUSAL), "{table}: {refused:?}");
        let events = schema
            .query_value(&format!(
                "SELECT count(*)::text FROM information_schema.triggers
                 WHERE trigger_schema = current_schema()
                   AND trigger_name = 'clio_store_gate_{table}'
                   AND event_manipulation IN ('INSERT', 'UPDATE')"
            ))
            .unwrap();
        assert_eq!(events.as_deref(), Some("2"), "{table}");
    }
    schema
        .execute(
            "INSERT INTO subject_keys (subject_id, dek_ref, created_at) VALUES ('s', 'r', 't')",
        )
        .unwrap();
}

#[test]
fn postgres_gets_every_trigger_of_an_open_or_none() {
    let Some(url) = crate::pg_skip::pg_url_or_skip("the store gate test") else {
        return;
    };
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&url);
    let mut client = crate::pg_tls::connect(schema.url()).unwrap();
    // The scoped path also holds `public`, whose tables would stand in for the
    // one this test leaves out.
    client
        .batch_execute("SELECT set_config('search_path', current_schema(), false)")
        .unwrap();
    let all: Vec<&str> = tables().collect();
    let (last, others) = all.split_last().unwrap();
    for table in others {
        client
            .batch_execute(&format!("CREATE TABLE {table} (bank_id TEXT)"))
            .unwrap();
    }
    let triggers = |client: &mut postgres::Client| -> usize {
        let sql = "SELECT count(*)::bigint FROM information_schema.triggers
                   WHERE trigger_schema = current_schema()
                     AND (trigger_name LIKE 'clio_store_gate_%'
                          OR trigger_name LIKE 'clio_register_bank_%')";
        let count: i64 = client.query_one(sql, &[]).unwrap().get(0);
        usize::try_from(count).unwrap()
    };

    let missing = crate::postgres_bootstrap::install_triggers(&mut client).unwrap_err();
    assert!(missing.message.contains(last), "{missing:?}");
    assert_eq!(triggers(&mut client), 0);

    client
        .batch_execute(&format!("CREATE TABLE {last} (bank_id TEXT)"))
        .unwrap();
    crate::postgres_bootstrap::install_triggers(&mut client).unwrap();
    let banks = crate::bank_registration::BANK_SCOPED_TABLES.len();
    assert_eq!(triggers(&mut client), banks + 2 * all.len());
}
