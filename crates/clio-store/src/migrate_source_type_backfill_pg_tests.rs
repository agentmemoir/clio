// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres cases of the source type lowering:
//! an open lowers a belief item an agent wrote and that is stored as
//! `user_stated`, and keeps a belief item the user wrote.
//!
//! ## Owns
//! - The Postgres cases of the lowering rule, run through a real open
//!
//! ## Does not own
//! - The SQLite cases (`migrate_source_type_backfill_tests`)
//! - The rule itself (`migrate_source_type_backfill`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Every case runs in a private schema (`pg_scoped_schema`) so the shared
//! Compose database is never disturbed, and the schema is dropped on exit.

use crate::embedding_space::embedding_space_pg_space_tests::{base_url, item};
use crate::pg_scoped_schema::ScopedSchema;
use crate::store::Store;

#[test]
fn an_open_lowers_a_belief_an_agent_wrote_and_keeps_a_user_written_one() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    store
        .create_memory_item(&item("agent-belief", "b1"), "agent")
        .unwrap();
    store
        .create_memory_item(&item("user-belief", "b1"), "user")
        .unwrap();
    // The shape an earlier build stored: both beliefs as user_stated.
    schema
        .execute(
            "UPDATE items SET epistemic_kind = 'belief', source_type = 'user_stated'
             WHERE bank_id = 'b1'",
        )
        .unwrap();

    // A later open runs the pass. The row is read with raw SQL because the second
    // open brings its own process-local KMS.
    let _reopened = schema.open();
    assert_eq!(
        schema
            .query_value("SELECT source_type FROM items WHERE id = 'agent-belief'")
            .unwrap(),
        Some("agent_inferred".to_owned())
    );
    assert_eq!(
        schema
            .query_value("SELECT source_type FROM items WHERE id = 'user-belief'")
            .unwrap(),
        Some("user_stated".to_owned())
    );
}

#[test]
fn an_open_lowers_a_trajectory_entry_an_agent_wrote_and_keeps_a_user_written_one() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let _first = schema.open();
    // The shape an earlier build stored: both entries as user_stated.
    schema
        .execute(
            "INSERT INTO beliefs
               (id, bank_id, subject_id, proposition_key, proposition_ciphertext, created_at, updated_at)
             VALUES ('b1', 'b1', 'subject', 'b1', 'cipher', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
             INSERT INTO belief_confidence_entries
               (id, belief_id, as_of, confidence, evidence_ref, source_type, created_at)
             VALUES
               ('e-create', 'b1', '2026-01-01T00:00:00Z', 0.5, 'ref', 'user_stated', '2026-01-01T00:00:01Z'),
               ('e-append', 'b1', '2026-01-02T00:00:00Z', 0.5, 'ref', 'user_stated', '2026-01-02T00:00:00Z'),
               ('e-user', 'b1', '2026-01-03T00:00:00Z', 0.5, 'ref', 'user_stated', '2026-01-03T00:00:00Z');
             INSERT INTO audit_events
               (id, bank_id, operation, item_id, epistemic_kind, actor, detail_json, created_at)
             VALUES
               ('audit-b1-2026-01-01T00:00:01Z', 'b1', 'belief_observe', 'b1', 'belief', 'agent', '{}', '2026-01-01T00:00:01Z'),
               ('audit-b1-e-append', 'b1', 'belief_observe', 'b1', 'belief', 'agent', '{}', '2026-01-02T00:00:00Z'),
               ('audit-b1-e-user', 'b1', 'belief_observe', 'b1', 'belief', 'user', '{}', '2026-01-03T00:00:00Z')",
        )
        .unwrap();

    // A later open runs the pass. The row is read with raw SQL because the second
    // open brings its own process-local KMS.
    let _reopened = schema.open();
    let source = |id: &str| {
        schema
            .query_value(&format!(
                "SELECT source_type FROM belief_confidence_entries WHERE id = '{id}'"
            ))
            .unwrap()
    };
    assert_eq!(source("e-create"), Some("agent_inferred".to_owned()));
    assert_eq!(source("e-append"), Some("agent_inferred".to_owned()));
    assert_eq!(source("e-user"), Some("user_stated".to_owned()));
}
