// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for blanking, on SQLite, the free text callers
//! wrote about records, in each bank an erasure works in.
//!
//! ## Owns
//! - The source reference, discard reason and hygiene flag note of erased and
//!   derived items
//! - The read of the records a bank still stores
//! - The free-text detail keys of the audit and hygiene-log rows that do not
//!   keep their text
//! - The relationship text inside the explicit edge ids of those rows and of
//!   sync conflict rows
//! - The ids in sync conflict rows that name a record the bank no longer stores
//!
//! ## Does not own
//! - Which rows keep their text (`erase_notes`)
//! - The audit trigger that permits only this rewrite (`sql/002_vectors_sqlite.sql`)
//! - Postgres parity (see `postgres_erase::note_purge`)
//!
//! ## Boundary
//!
//! Changes to the SQLite note rewrite should normally require changes here and
//! in the audit trigger, which must accept exactly the same rewrite.

use crate::assoc::cut_explicit_id;
use crate::erase_notes::{
    BLANK_LOST_CONFLICTS, BankNotes, ERASED_NOTE, LOST_BELIEF_ROWS, RECORD_IDS, Stored,
    blank_erased_item_notes, erased_item_ids, holds_text, name_trigger_remedy, notes_by_bank,
};
use crate::erase_sync_copies::{CopyBanks, KIND_ASSOC, SyncErasure};
use crate::migrate::IntoAmError;
use crate::sqlite_erase_triples::task_carried;
use clio_types::AmError;
use rusqlite::{Transaction, params};

/// `detail_json` without its free text. The audit trigger compares against the
/// same expression.
const DETAIL_WITHOUT_NOTES: &str = "CASE
    WHEN NOT json_valid(detail_json) THEN '{\"erased\":true}'
    WHEN json_type(detail_json) <> 'object' THEN '{\"erased\":true}'
    ELSE json_replace(detail_json, '$.reason', '[erased]', '$.note', '[erased]',
                      '$.relationship', '[erased]', '$.edge_id', '[erased]') END";

/// `detail_json` of an observation without its free text and its values. The audit
/// trigger compares against the same expression.
pub(crate) fn detail_without_values() -> String {
    format!(
        "json_replace({DETAIL_WITHOUT_NOTES}, '$.observed_value', '[erased]',
           '$.state', '[erased]', '$.trend', '[erased]')"
    )
}

/// Blank the free-text notes in the bank the erasure was asked in and in every
/// bank it destroyed a record in, except on rows that keep their text. Rows,
/// operation names, and times stay.
pub(crate) fn purge_notes(
    tx: &Transaction<'_>,
    erasure: &SyncErasure,
    request_bank: &str,
) -> Result<(), AmError> {
    for (bank, notes) in notes_by_bank(erasure, request_bank) {
        for item_id in &notes.items {
            tx.execute(
                "UPDATE items SET
                   source_ref = CASE WHEN source_ref IS NOT NULL THEN ?3 END,
                   discard_reason = CASE WHEN discard_reason IS NOT NULL THEN ?3 END,
                   hygiene_flag = CASE WHEN hygiene_flag IS NOT NULL THEN ?3 END,
                   task_id = NULL
                 WHERE bank_id = ?1 AND id = ?2",
                params![bank, item_id, ERASED_NOTE],
            )
            .am("erase item notes")?;
        }
        purge_bank_notes(tx, bank, &notes)?;
    }
    Ok(())
}

/// Blank the free-text notes of one bank, except on rows that keep their text. The
/// items an earlier erasure took count as erased, with those `notes` names.
pub(crate) fn purge_bank_notes(
    tx: &Transaction<'_>,
    bank: &str,
    notes: &BankNotes<'_>,
) -> Result<(), AmError> {
    tx.execute(&blank_erased_item_notes(), [bank])
        .am("erase purged item notes")?;
    let stored = stored_records(tx, bank, notes)?;
    for (table, operation) in [("audit_events", "operation"), ("hygiene_audit_logs", "''")] {
        purge_details(tx, (table, operation), bank, notes, &stored)?;
    }
    purge_conflict_ids(tx, bank, notes, &stored)
}

/// Blank the free-text notes about the beliefs that `banks` no longer store. A
/// repeat erasure finds no record that leads it to such a bank.
pub(crate) fn purge_lost_belief_notes(
    tx: &Transaction<'_>,
    banks: &CopyBanks,
) -> Result<(), AmError> {
    let rows: Vec<(String, String, String)> = tx
        .prepare(LOST_BELIEF_ROWS)
        .am("lost belief notes prepare")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .am("lost belief notes query")?
        .collect::<Result<_, _>>()
        .am("lost belief notes rows")?;
    let update =
        format!("UPDATE audit_events SET detail_json = {DETAIL_WITHOUT_NOTES} WHERE id = ?1");
    for (id, bank, detail) in &rows {
        if banks.covers(bank) && holds_text(None, detail) {
            tx.execute(&update, [id])
                .am("lost belief notes update")
                .map_err(name_trigger_remedy)?;
        }
    }
    Ok(())
}

/// The items, beliefs, and links the bank holds after the purge, and the task ids
/// of `notes` that none of its records carries.
fn stored_records(
    tx: &Transaction<'_>,
    bank: &str,
    notes: &BankNotes<'_>,
) -> Result<Stored, AmError> {
    let ids = |query: &str| {
        tx.prepare(query)
            .and_then(|mut rows| rows.query_map([bank], |row| row.get(0))?.collect())
            .am("erase notes records")
    };
    let mut stored = Stored {
        records: ids(RECORD_IDS)?,
        erased: ids(&erased_item_ids())?,
        ..Stored::default()
    };
    let mut links = tx
        .prepare("SELECT id, source_id, target_id FROM assoc_edges WHERE bank_id = ?1")
        .am("erase notes links prepare")?;
    for link in links
        .query_map(params![bank], |r| Ok((r.get(0)?, [r.get(1)?, r.get(2)?])))
        .am("erase notes links query")?
    {
        let (id, ends) = link.am("erase notes links row")?;
        stored.links.insert(id, ends);
    }
    for &task_id in &notes.tasks {
        if !task_carried(tx, bank, task_id)? {
            stored.free_tasks.insert(task_id.to_owned());
        }
    }
    Ok(stored)
}

fn purge_details(
    tx: &Transaction<'_>,
    (table, operation): (&str, &str),
    bank: &str,
    notes: &BankNotes<'_>,
    stored: &Stored,
) -> Result<(), AmError> {
    let mut stmt = tx
        .prepare(&format!(
            "SELECT id, {operation}, item_id, detail_json FROM {table} WHERE bank_id = ?1"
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
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .am("erase notes query")?
        .filter(|row| {
            row.as_ref()
                .map_or(true, |(_, operation, item_id, detail)| {
                    holds_text(item_id.as_deref(), detail)
                        && !notes.keeps(stored, operation, item_id.as_deref(), detail)
                })
        })
        .collect::<Result<Vec<_>, _>>()
        .am("erase notes rows")?;
    for (id, _, item_id, _) in &rows {
        let item_id = item_id
            .as_deref()
            .map(|id| cut_explicit_id(id).unwrap_or(id));
        update
            .execute(params![id, item_id])
            .am("erase notes update")
            .map_err(name_trigger_remedy)?;
    }
    Ok(())
}

/// A sync conflict names a contested edge by its id, which carries the
/// relationship text, and a contested task or failure by the id its caller chose.
fn purge_conflict_ids(
    tx: &Transaction<'_>,
    bank: &str,
    notes: &BankNotes<'_>,
    stored: &Stored,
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
    for id in ids.iter().filter(|id| !notes.keeps_link(stored, id)) {
        if let Some(bare) = cut_explicit_id(id) {
            tx.execute(
                "UPDATE sync_conflicts SET entity_id = ?4, winner_mutation_id = 'local:' || ?4
                 WHERE bank_id = ?1 AND entity_kind = ?2 AND entity_id = ?3",
                params![bank, KIND_ASSOC, id, bare],
            )
            .am("erase conflict update")?;
        }
    }
    tx.execute(BLANK_LOST_CONFLICTS, params![bank])
        .am("erase lost conflicts")?;
    Ok(())
}

#[cfg(test)]
#[path = "sqlite_erase_notes_tests.rs"]
pub(crate) mod sqlite_erase_notes_tests;
