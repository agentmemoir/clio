// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for blanking, on SQLite, the free text callers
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
//! - The audit trigger that permits only this rewrite (`sql/002_vectors_sqlite.sql`)
//! - Postgres parity (see `postgres_erase::note_purge`)
//!
//! ## Boundary
//!
//! Changes to the SQLite note rewrite should normally require changes here and
//! in the audit trigger, which must accept exactly the same rewrite.

use crate::erase_notes::{BankNotes, ERASED_NOTE, name_trigger_remedy, notes_by_bank};
use crate::erase_sync_copies::{KIND_ASSOC, SyncErasure};
use crate::migrate::IntoAmError;
use clio_types::AmError;
use rusqlite::{Transaction, params};

/// `detail_json` without its free text. The audit trigger compares against the
/// same expression.
const DETAIL_WITHOUT_NOTES: &str = "CASE
    WHEN NOT json_valid(detail_json) THEN '{\"erased\":true}'
    WHEN json_type(detail_json) <> 'object' THEN '{\"erased\":true}'
    ELSE json_replace(detail_json, '$.reason', '[erased]', '$.note', '[erased]',
                      '$.relationship', '[erased]', '$.edge_id', '[erased]') END";

/// Blank every free-text note about the erased records. Rows, operation names,
/// and times stay.
pub(crate) fn purge_notes(tx: &Transaction<'_>, erasure: &SyncErasure) -> Result<(), AmError> {
    for (bank, notes) in notes_by_bank(erasure) {
        for item_id in &notes.items {
            tx.execute(
                "UPDATE items SET
                   discard_reason = CASE WHEN discard_reason IS NOT NULL THEN ?3 END,
                   hygiene_flag = CASE WHEN hygiene_flag IS NOT NULL THEN ?3 END
                 WHERE bank_id = ?1 AND id = ?2",
                params![bank, item_id, ERASED_NOTE],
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
    tx: &Transaction<'_>,
    table: &str,
    bank: &str,
    notes: &BankNotes<'_>,
) -> Result<(), AmError> {
    let mut stmt = tx
        .prepare(&format!(
            "SELECT id, item_id, detail_json FROM {table} WHERE bank_id = ?1"
        ))
        .am("erase notes prepare")?;
    let mut update = tx
        .prepare(&format!(
            "UPDATE {table} SET item_id = ?2, detail_json = {DETAIL_WITHOUT_NOTES} WHERE id = ?1"
        ))
        .am("erase notes update prepare")?;
    // Read first, then write: a row changed under an open read of the same
    // table can be visited twice.
    let rows = stmt
        .query_map(params![bank], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .am("erase notes query")?
        .filter(|row| {
            row.as_ref().map_or(true, |(_, item_id, detail)| {
                notes.describes(bank, item_id.as_deref(), detail)
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .am("erase notes rows")?;
    for (id, item_id, _) in &rows {
        let item_id = item_id
            .as_deref()
            .map(|id| notes.bare_edge_id(bank, id).unwrap_or(id));
        update
            .execute(params![id, item_id])
            .am("erase notes update")
            .map_err(name_trigger_remedy)?;
    }
    Ok(())
}

/// A sync conflict names a contested edge by its id, which carries the
/// relationship text.
fn purge_conflict_ids(
    tx: &Transaction<'_>,
    bank: &str,
    notes: &BankNotes<'_>,
) -> Result<(), AmError> {
    let mut stmt = tx
        .prepare(
            "SELECT DISTINCT entity_id FROM sync_conflicts
             WHERE bank_id = ?1 AND entity_kind = ?2",
        )
        .am("erase conflict prepare")?;
    let ids = stmt
        .query_map(params![bank, KIND_ASSOC], |r| r.get::<_, String>(0))
        .am("erase conflict query")?
        .collect::<Result<Vec<_>, _>>()
        .am("erase conflict rows")?;
    for id in &ids {
        if let Some(bare) = notes.bare_edge_id(bank, id) {
            tx.execute(
                "UPDATE sync_conflicts SET entity_id = ?4, winner_mutation_id = 'local:' || ?4
                 WHERE bank_id = ?1 AND entity_kind = ?2 AND entity_id = ?3",
                params![bank, KIND_ASSOC, id, bare],
            )
            .am("erase conflict update")?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "sqlite_erase_notes_tests.rs"]
mod sqlite_erase_notes_tests;
