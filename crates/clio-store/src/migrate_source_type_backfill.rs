// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for lowering the source type of belief rows that
//! an earlier build stored as `user_stated` although an agent wrote them, on
//! both storage backends.
//!
//! ## Owns
//! - `lower_sqlite` / `lower_postgres`: the per-backend rewrite pass
//! - `LOWER_SQL`: the rule deciding which belief items move
//! - `LOWER_TRAJECTORY_SQL`: the rule deciding which belief trajectory entries move
//!
//! ## Does not own
//! - The server rule that sets the source type of a new write (`clio_types`
//!   `source_policy`)
//! - When the pass runs (each backend's open path) or its transaction boundary
//!
//! ## Boundary
//!
//! Changes to which stored rows count as agent-written belong here. Changes to
//! the source type a new write records do not.
//!
//! A row moves only when its audit log holds a write by an actor other than
//! `user`. A row with no such audit event keeps its stored value. The pass is
//! idempotent: a moved row no longer matches either rule.
//!
//! A trajectory entry is matched to its audit event by id. An append audit row
//! is `audit-<belief>-<entry id>`; the audit row of a creation is
//! `audit-<belief>-<entry created_at>`.

use crate::migrate::IntoAmError;
use clio_types::AmError;

/// Lowers `user_stated` to `agent_inferred` on belief items with an audit event
/// for an item write whose actor is not `user`.
const LOWER_SQL: &str = "UPDATE items
SET source_type = 'agent_inferred'
WHERE epistemic_kind = 'belief'
  AND source_type = 'user_stated'
  AND EXISTS (
    SELECT 1
    FROM audit_events AS audit
    WHERE audit.item_id = items.id
      AND audit.actor <> 'user'
      AND audit.operation IN ('create_memory_item', 'update_memory_item', 'correct', 'triple_add')
  )";

/// Lowers `user_stated` to `agent_inferred` on belief trajectory entries that a
/// belief observation by an actor other than `user` wrote.
const LOWER_TRAJECTORY_SQL: &str = "UPDATE belief_confidence_entries
SET source_type = 'agent_inferred'
WHERE source_type = 'user_stated'
  AND EXISTS (
    SELECT 1
    FROM audit_events AS audit
    WHERE audit.item_id = belief_confidence_entries.belief_id
      AND audit.operation = 'belief_observe'
      AND audit.actor <> 'user'
      AND (audit.id = 'audit-' || belief_confidence_entries.belief_id || '-' || belief_confidence_entries.id
        OR audit.id = 'audit-' || belief_confidence_entries.belief_id || '-' || belief_confidence_entries.created_at)
  )";

/// Runs the pass on a SQLite connection and returns how many rows moved.
pub(crate) fn lower_sqlite(conn: &rusqlite::Connection) -> Result<usize, AmError> {
    let items = conn.execute(LOWER_SQL, []).am("source type backfill")?;
    let entries = conn
        .execute(LOWER_TRAJECTORY_SQL, [])
        .am("source type backfill")?;
    Ok(items + entries)
}

/// Runs the pass on a Postgres client and returns how many rows moved.
pub(crate) fn lower_postgres(client: &mut postgres::Client) -> Result<u64, AmError> {
    let items = client.execute(LOWER_SQL, &[]).am("source type backfill")?;
    let entries = client
        .execute(LOWER_TRAJECTORY_SQL, &[])
        .am("source type backfill")?;
    Ok(items + entries)
}

#[cfg(test)]
#[path = "migrate_source_type_backfill_tests.rs"]
mod migrate_source_type_backfill_tests;

#[cfg(test)]
#[path = "migrate_source_type_backfill_pg_tests.rs"]
mod migrate_source_type_backfill_pg_tests;
