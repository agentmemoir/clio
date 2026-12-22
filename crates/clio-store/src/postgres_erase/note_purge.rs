// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for blanking, on Postgres, the free text callers
//! wrote about the records an erasure destroyed.
//!
//! ## Owns
//! - The discard reason and hygiene flag note of erased and derived items
//! - The free-text detail keys of their audit and hygiene-log rows
//! - The relationship text inside their explicit edge ids, in audit and sync
//!   conflict rows
//!
//! ## Does not own
//! - Which rows describe an erased record (`erase_notes`)
//! - Which detail keys are free text, and the audit trigger that permits only
//!   this rewrite (`sql/002_vectors_postgres.sql`)
//! - SQLite parity (see `sqlite_erase_notes`)
//!
//! ## Boundary
//!
//! Changes to the Postgres note rewrite should normally require changes here.

use crate::erase_notes::{BankNotes, ERASED_NOTE, name_trigger_remedy, notes_by_bank};
use crate::erase_sync_copies::{KIND_ASSOC, SyncErasure};
use crate::migrate::IntoAmError;
use clio_types::AmError;
use postgres::Transaction;

/// Blank every free-text note about the erased records. Rows, operation names,
/// and times stay.
pub(crate) fn purge_notes(tx: &mut Transaction<'_>, erasure: &SyncErasure) -> Result<(), AmError> {
    for (bank, notes) in notes_by_bank(erasure) {
        // Every erased row is updated, noted or not: a discard or flag still in
        // flight holds its item row and takes no subject lock, so this waits
        // for it and then sees both its column and its audit row.
        for item_id in &notes.items {
            tx.execute(
                "UPDATE items SET
                   discard_reason = CASE WHEN discard_reason IS NOT NULL THEN $3::text END,
                   hygiene_flag = CASE WHEN hygiene_flag IS NOT NULL THEN $3::text END
                 WHERE bank_id = $1 AND id = $2",
                &[&bank, item_id, &ERASED_NOTE],
            )
            .am("erase item notes")?;
        }
        for table in ["audit_events", "hygiene_audit_logs"] {
            purge_details(tx, table, bank, &notes)?;
        }
        purge_conflict_ids(tx, bank, &notes)?;
    }
    Ok(())
}

fn purge_details(
    tx: &mut Transaction<'_>,
    table: &str,
    bank: &str,
    notes: &BankNotes<'_>,
) -> Result<(), AmError> {
    let rows = tx
        .query(
            &format!("SELECT id, item_id, detail_json FROM {table} WHERE bank_id = $1"),
            &[&bank],
        )
        .am("erase notes query")?;
    let update = format!(
        "UPDATE {table} SET item_id = $2, detail_json = audit_detail_without_notes(detail_json)
         WHERE id = $1"
    );
    for row in &rows {
        let (id, item_id, detail): (&str, Option<&str>, &str) =
            (row.get(0), row.get(1), row.get(2));
        if notes.describes(bank, item_id, detail) {
            let item_id = item_id.map(|id| notes.bare_edge_id(bank, id).unwrap_or(id));
            tx.execute(&update, &[&id, &item_id])
                .am("erase notes update")
                .map_err(name_trigger_remedy)?;
        }
    }
    Ok(())
}

/// A sync conflict names a contested edge by its id, which carries the
/// relationship text.
fn purge_conflict_ids(
    tx: &mut Transaction<'_>,
    bank: &str,
    notes: &BankNotes<'_>,
) -> Result<(), AmError> {
    let rows = tx
        .query(
            "SELECT DISTINCT entity_id FROM sync_conflicts
             WHERE bank_id = $1 AND entity_kind = $2",
            &[&bank, &KIND_ASSOC],
        )
        .am("erase conflict query")?;
    for row in &rows {
        let id: &str = row.get(0);
        if let Some(bare) = notes.bare_edge_id(bank, id) {
            tx.execute(
                "UPDATE sync_conflicts SET entity_id = $4, winner_mutation_id = 'local:' || $4
                 WHERE bank_id = $1 AND entity_kind = $2 AND entity_id = $3",
                &[&bank, &KIND_ASSOC, &id, &bare],
            )
            .am("erase conflict update")?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "note_purge_tests.rs"]
mod note_purge_tests;
