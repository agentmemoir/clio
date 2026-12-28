// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for whether a sync conflict keeps the id of the record it
//! is about: a persona key, or the id of a task or a failure, is text a caller chose.
//! The transaction that stores the conflict decides it.
//!
//! ## Owns
//! - `recheck_conflict_sqlite` / `recheck_conflict_postgres`
//!
//! ## Does not own
//! - Which conflicts an erasure takes the id out of (`erase_notes`)
//! - The lock that orders the write with an erasure (`late_copy`)
//!
//! ## Boundary
//!
//! Changes to when a stored conflict keeps its record id should normally require
//! changes here. Changes to conflict resolution should not.
//!
//! Keep this module focused on conflicts and the erasures that take them.

use crate::copy_owner::RECORDS_ERASURE;
use crate::erase_notes::{BLANK_LOST_CONFLICTS, BLANK_PERSONA_CONFLICTS};
use crate::late_copy::PERSONA_ERASED;
use crate::migrate::IntoAmError;
use crate::sync_store::SyncConflictRow;
use clio_types::AmError;

/// The statements that take the record id out of the conflict `$2` of bank `$1` when an
/// erasure can have destroyed that record: a persona key, or the id of a task or a
/// failure the bank does not store. A conflict names no subject.
fn blank_conflict() -> [String; 2] {
    [
        format!("{BLANK_PERSONA_CONFLICTS} AND loser_mutation_id = $2 AND ({PERSONA_ERASED})"),
        format!("{BLANK_LOST_CONFLICTS} AND loser_mutation_id = $2 AND ({RECORDS_ERASURE})"),
    ]
}

/// Decide over the record id of the conflict `tx` just stored.
///
/// # Errors
/// Storage failures.
pub(crate) fn recheck_conflict_sqlite(
    tx: &rusqlite::Transaction<'_>,
    row: &SyncConflictRow,
) -> Result<(), AmError> {
    for sql in blank_conflict() {
        tx.execute(&sql, [&row.bank_id, &row.loser_mutation_id])
            .am("late sync conflict blank")?;
    }
    Ok(())
}

/// The Postgres twin of [`recheck_conflict_sqlite`], for a caller that called
/// [`lock_unnamed_copies`](crate::late_copy::lock_unnamed_copies) before it stored the conflict.
///
/// # Errors
/// Storage failures.
pub(crate) fn recheck_conflict_postgres(
    tx: &mut postgres::Transaction<'_>,
    row: &SyncConflictRow,
) -> Result<(), AmError> {
    for sql in blank_conflict() {
        tx.execute(&sql, &[&row.bank_id, &row.loser_mutation_id])
            .am("late sync conflict blank")?;
    }
    Ok(())
}
