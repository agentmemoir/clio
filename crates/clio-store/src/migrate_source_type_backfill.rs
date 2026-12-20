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
//! - `ITEMS`: the rule deciding which belief items move
//! - `TRAJECTORY`: the rule deciding which belief trajectory entries move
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
//! idempotent: a moved row no longer matches either rule. On Postgres a rule
//! writes only when a row matches it, so a read-only open with nothing to
//! lower succeeds.
//!
//! A trajectory entry is matched to its audit event by id. An append audit row
//! is `audit-<belief>-<entry id>`; the audit row of a creation is
//! `audit-<belief>-<entry created_at>`.

use crate::migrate::IntoAmError;
use clio_types::AmError;

/// One lowering rule: the table and the condition a row must meet to move.
struct Rule {
    table: &'static str,
    condition: &'static str,
}

impl Rule {
    fn update(&self) -> String {
        format!(
            "UPDATE {} SET source_type = 'agent_inferred' WHERE {}",
            self.table, self.condition
        )
    }

    fn pending(&self) -> String {
        format!(
            "SELECT EXISTS (SELECT 1 FROM {} WHERE {})",
            self.table, self.condition
        )
    }
}

/// Lowers `user_stated` to `agent_inferred` on belief items with an audit event
/// for an item write whose actor is not `user`.
const ITEMS: Rule = Rule {
    table: "items",
    condition: "epistemic_kind = 'belief'
  AND source_type = 'user_stated'
  AND EXISTS (
    SELECT 1
    FROM audit_events AS audit
    WHERE audit.item_id = items.id
      AND audit.actor <> 'user'
      AND audit.operation IN ('create_memory_item', 'update_memory_item', 'correct', 'triple_add')
  )",
};

/// Lowers `user_stated` to `agent_inferred` on belief trajectory entries that a
/// belief observation by an actor other than `user` wrote.
const TRAJECTORY: Rule = Rule {
    table: "belief_confidence_entries",
    condition: "source_type = 'user_stated'
  AND EXISTS (
    SELECT 1
    FROM audit_events AS audit
    WHERE audit.item_id = belief_confidence_entries.belief_id
      AND audit.operation = 'belief_observe'
      AND audit.actor <> 'user'
      AND (audit.id = 'audit-' || belief_confidence_entries.belief_id || '-' || belief_confidence_entries.id
        OR audit.id = 'audit-' || belief_confidence_entries.belief_id || '-' || belief_confidence_entries.created_at)
  )",
};

/// Runs the pass on a SQLite connection and returns how many rows moved.
pub(crate) fn lower_sqlite(conn: &rusqlite::Connection) -> Result<usize, AmError> {
    let mut moved = 0;
    for rule in [ITEMS, TRAJECTORY] {
        moved += conn
            .execute(&rule.update(), [])
            .am("source type backfill")?;
    }
    Ok(moved)
}

/// Runs the pass on a Postgres client and returns how many rows moved. A rule
/// with no matching row runs only its read.
pub(crate) fn lower_postgres(client: &mut postgres::Client) -> Result<u64, AmError> {
    let mut moved = 0;
    for rule in [ITEMS, TRAJECTORY] {
        let pending: bool = client
            .query_one(&rule.pending(), &[])
            .am("source type backfill")?
            .get(0);
        if pending {
            moved += client
                .execute(&rule.update(), &[])
                .am("source type backfill")?;
        }
    }
    Ok(moved)
}

#[cfg(test)]
#[path = "migrate_source_type_backfill_tests.rs"]
mod migrate_source_type_backfill_tests;

#[cfg(test)]
#[path = "migrate_source_type_backfill_pg_tests.rs"]
mod migrate_source_type_backfill_pg_tests;
