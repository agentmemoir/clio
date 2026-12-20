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
