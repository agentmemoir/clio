// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the source type lowering tests: a belief
//! item an agent wrote and that is stored as `user_stated` is lowered, a belief
//! item the user wrote keeps `user_stated`, and a row with no audit evidence
//! keeps its stored value. A second pass changes nothing.
//!
//! ## Owns
//! - The SQLite cases of the lowering rule
//!
//! ## Does not own
//! - The Postgres cases (`postgres_migrate_source_type_tests`)
//! - The rule itself (`migrate_source_type_backfill`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::lower_sqlite;
use crate::LocalDevKms;
use crate::SqliteStore;
use std::sync::Arc;

/// A fresh in-memory store with the schema bootstrapped.
fn store() -> SqliteStore {
    SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("open in-memory store")
}

/// One belief item row stored as `user_stated`, the value an earlier build kept
/// whatever the writing actor was.
fn insert_belief(store: &SqliteStore, id: &str) {
    store
        .conn
        .lock()
        .expect("store lock")
        .execute(
            "INSERT INTO items
               (id, bank_id, kind, category, epistemic_kind, source_type, valid_from, tx_from, created_at, updated_at)
             VALUES (?1, 'bank', 'semantic', 'schema', 'belief', 'user_stated',
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            rusqlite::params![id],
        )
        .expect("insert belief item");
}

/// One audit event for an item write by `actor`.
fn audit_write(store: &SqliteStore, id: &str, actor: &str) {
    store
        .conn
        .lock()
        .expect("store lock")
        .execute(
            "INSERT INTO audit_events
               (id, bank_id, operation, item_id, actor, detail_json, created_at)
             VALUES (?1, 'bank', 'create_memory_item', ?2, ?3, '{}', '2026-01-01T00:00:00Z')",
            rusqlite::params![format!("audit-{id}"), id, actor],
        )
        .expect("insert audit event");
}

/// The stored source type of one item row.
fn source_type(store: &SqliteStore, id: &str) -> Option<String> {
    store
        .conn
        .lock()
        .expect("store lock")
        .query_row("SELECT source_type FROM items WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("read source type")
}

#[test]
fn a_belief_an_agent_wrote_is_lowered_and_a_user_written_one_is_kept() {
    let store = store();
    insert_belief(&store, "by-agent");
    audit_write(&store, "by-agent", "agent");
    insert_belief(&store, "by-user");
    audit_write(&store, "by-user", "user");

    let moved = lower_sqlite(&store.conn.lock().expect("store lock")).expect("lower");

    assert_eq!(moved, 1);
    assert_eq!(
        source_type(&store, "by-agent").as_deref(),
        Some("agent_inferred")
    );
    assert_eq!(
        source_type(&store, "by-user").as_deref(),
        Some("user_stated")
    );
}

#[test]
fn a_belief_with_no_audit_evidence_keeps_its_stored_source_type() {
    let store = store();
    insert_belief(&store, "no-audit");

    let moved = lower_sqlite(&store.conn.lock().expect("store lock")).expect("lower");

    assert_eq!(moved, 0);
    assert_eq!(
        source_type(&store, "no-audit").as_deref(),
        Some("user_stated")
    );
}

#[test]
fn a_second_pass_changes_nothing() {
    let store = store();
    insert_belief(&store, "by-agent");
    audit_write(&store, "by-agent", "agent");
    let conn = store.conn.lock().expect("store lock");
    lower_sqlite(&conn).expect("first pass");

    let moved = lower_sqlite(&conn).expect("second pass");

    assert_eq!(moved, 0);
}

/// One belief row, the parent that a trajectory entry points at.
fn insert_belief_row(store: &SqliteStore, id: &str) {
    store
        .conn
        .lock()
        .expect("store lock")
        .execute(
            "INSERT INTO beliefs
               (id, bank_id, subject_id, proposition_key, proposition_ciphertext, created_at, updated_at)
             VALUES (?1, 'bank', 'subject', ?1, 'cipher', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            rusqlite::params![id],
        )
        .expect("insert belief row");
}

/// One trajectory entry stored with the given source type.
fn insert_trajectory_entry(
    store: &SqliteStore,
    belief_id: &str,
    entry_id: &str,
    created_at: &str,
    source_type: &str,
) {
    store
        .conn
        .lock()
        .expect("store lock")
        .execute(
            "INSERT INTO belief_confidence_entries
               (id, belief_id, as_of, confidence, evidence_ref, source_type, created_at)
             VALUES (?1, ?2, '2026-01-01T00:00:00Z', 0.5, 'ref', ?3, ?4)",
            rusqlite::params![entry_id, belief_id, source_type, created_at],
        )
        .expect("insert trajectory entry");
}

/// One belief observation audit row by `actor`.
fn belief_observe_audit(
    store: &SqliteStore,
    audit_id: &str,
    belief_id: &str,
    actor: &str,
    at: &str,
) {
    store
        .conn
        .lock()
        .expect("store lock")
        .execute(
            "INSERT INTO audit_events
               (id, bank_id, operation, item_id, epistemic_kind, actor, detail_json, created_at)
             VALUES (?1, 'bank', 'belief_observe', ?2, 'belief', ?3, '{}', ?4)",
            rusqlite::params![audit_id, belief_id, actor, at],
        )
        .expect("insert belief audit");
}

/// The stored source type of one trajectory entry.
fn entry_source_type(store: &SqliteStore, id: &str) -> Option<String> {
    store
        .conn
        .lock()
        .expect("store lock")
        .query_row(
            "SELECT source_type FROM belief_confidence_entries WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("read entry source type")
}

#[test]
fn a_created_trajectory_entry_an_agent_wrote_is_lowered_and_a_user_written_append_is_kept() {
    let store = store();
    insert_belief_row(&store, "b1");
    // A creation: its audit id carries the entry's created_at.
    insert_trajectory_entry(
        &store,
        "b1",
        "e-create",
        "2026-01-01T00:00:01Z",
        "user_stated",
    );
    belief_observe_audit(
        &store,
        "audit-b1-2026-01-01T00:00:01Z",
        "b1",
        "agent",
        "2026-01-01T00:00:01Z",
    );
    // An append by the user: its audit id carries the entry id.
    insert_trajectory_entry(
        &store,
        "b1",
        "e-user",
        "2026-01-02T00:00:00Z",
        "user_stated",
    );
    belief_observe_audit(
        &store,
        "audit-b1-e-user",
        "b1",
        "user",
        "2026-01-02T00:00:00Z",
    );

    let conn = store.conn.lock().expect("store lock");
    let moved = lower_sqlite(&conn).expect("lower");
    let second = lower_sqlite(&conn).expect("second pass");
    drop(conn);

    assert_eq!(moved, 1);
    assert_eq!(second, 0);
    assert_eq!(
        entry_source_type(&store, "e-create").as_deref(),
        Some("agent_inferred")
    );
    assert_eq!(
        entry_source_type(&store, "e-user").as_deref(),
        Some("user_stated")
    );
}

#[test]
fn an_appended_trajectory_entry_an_agent_wrote_is_lowered() {
    let store = store();
    insert_belief_row(&store, "b1");
    insert_trajectory_entry(
        &store,
        "b1",
        "e-append",
        "2026-01-02T00:00:00Z",
        "user_stated",
    );
    belief_observe_audit(
        &store,
        "audit-b1-e-append",
        "b1",
        "agent",
        "2026-01-02T00:00:00Z",
    );

    let moved = lower_sqlite(&store.conn.lock().expect("store lock")).expect("lower");

    assert_eq!(moved, 1);
    assert_eq!(
        entry_source_type(&store, "e-append").as_deref(),
        Some("agent_inferred")
    );
}

#[test]
fn a_trajectory_entry_with_no_audit_evidence_keeps_its_stored_source_type() {
    let store = store();
    insert_belief_row(&store, "b1");
    insert_trajectory_entry(
        &store,
        "b1",
        "no-audit",
        "2026-01-01T00:00:00Z",
        "user_stated",
    );

    let moved = lower_sqlite(&store.conn.lock().expect("store lock")).expect("lower");

    assert_eq!(moved, 0);
    assert_eq!(
        entry_source_type(&store, "no-audit").as_deref(),
        Some("user_stated")
    );
}
