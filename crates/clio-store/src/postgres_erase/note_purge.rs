// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for blanking, on Postgres, the free text callers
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
//! - Which detail keys are free text, and the audit trigger that permits only
//!   this rewrite (`sql/002_vectors_postgres.sql`)
//! - SQLite parity (see `sqlite_erase_notes`)
//!
//! ## Boundary
//!
//! Changes to the Postgres note rewrite should normally require changes here.

use crate::assoc::cut_explicit_id;
use crate::erase_notes::{
    BLANK_LOST_CONFLICTS, BankNotes, ERASED_NOTE, LOST_BELIEF_ROWS, RECORD_IDS, Stored,
    blank_erased_item_notes, erased_item_ids, holds_text, name_trigger_remedy, notes_by_bank,
};
use crate::erase_sync_copies::{CopyBanks, KIND_ASSOC, SyncErasure};
use crate::migrate::IntoAmError;
use crate::postgres_erase::triple_purge::task_carried;
use clio_types::AmError;
use postgres::{Row, Transaction};

/// Blank the free-text notes in the bank the erasure was asked in and in every
/// bank it destroyed a record in, except on rows that keep their text. Rows,
/// operation names, and times stay.
pub(crate) fn purge_notes(
    tx: &mut Transaction<'_>,
    erasure: &SyncErasure,
    request_bank: &str,
) -> Result<(), AmError> {
    for (bank, notes) in notes_by_bank(erasure, request_bank) {
        // Every erased row is updated, noted or not. A write about an item of the
        // erased subject has its subject lock and is over by now, but one about a
        // derived item has the lock of another subject. It holds its item row, so
        // this waits for it and then sees both its column and its audit row.
        for item_id in &notes.items {
            tx.execute(
                "UPDATE items SET
                   source_ref = CASE WHEN source_ref IS NOT NULL THEN $3::text END,
                   discard_reason = CASE WHEN discard_reason IS NOT NULL THEN $3::text END,
                   hygiene_flag = CASE WHEN hygiene_flag IS NOT NULL THEN $3::text END,
                   task_id = NULL
                 WHERE bank_id = $1 AND id = $2",
                &[&bank, item_id, &ERASED_NOTE],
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
    tx: &mut Transaction<'_>,
    bank: &str,
    notes: &BankNotes<'_>,
) -> Result<(), AmError> {
    tx.execute(&blank_erased_item_notes(), &[&bank])
        .am("erase purged item notes")?;
    // The rows to rewrite are read before the records that keep their text. The
    // second read then sees the record of each row committed with it or after it,
    // and so does the read that says which task ids still name an erased record.
    let audit = detail_rows(tx, ("audit_events", "operation"), bank)?;
    let hygiene = detail_rows(tx, ("hygiene_audit_logs", "''"), bank)?;
    let conflicts = conflict_rows(tx, bank)?;
    let stored = stored_records(tx, bank, notes)?;
    purge_details(tx, "audit_events", &audit, notes, &stored)?;
    purge_details(tx, "hygiene_audit_logs", &hygiene, notes, &stored)?;
    purge_conflict_ids(tx, bank, &conflicts, notes, &stored)
}

/// Blank the free-text notes about the beliefs that `banks` no longer store. A
/// repeat erasure finds no record that leads it to such a bank.
pub(crate) fn purge_lost_belief_notes(
    tx: &mut Transaction<'_>,
    banks: &CopyBanks,
) -> Result<(), AmError> {
    let rows = tx
        .query(LOST_BELIEF_ROWS, &[])
        .am("lost belief notes query")?;
    for row in &rows {
        let (id, bank, detail): (&str, &str, &str) = (row.get(0), row.get(1), row.get(2));
        if banks.covers(bank) && holds_text(None, detail) {
            tx.execute(
                "UPDATE audit_events SET detail_json = audit_detail_without_notes(detail_json)
                 WHERE id = $1",
                &[&id],
            )
            .am("lost belief notes update")
            .map_err(name_trigger_remedy)?;
        }
    }
    Ok(())
}

/// The items, beliefs, and links the bank holds after the purge, and the task ids
/// of `notes` that none of its records carries.
fn stored_records(
    tx: &mut Transaction<'_>,
    bank: &str,
    notes: &BankNotes<'_>,
) -> Result<Stored, AmError> {
    let mut ids = |query: &str| -> Result<_, AmError> {
        let rows = tx.query(query, &[&bank]).am("erase notes records")?;
        Ok(rows.iter().map(|row| row.get(0)).collect())
    };
    let mut stored = Stored {
        records: ids(RECORD_IDS)?,
        erased: ids(&erased_item_ids())?,
        ..Stored::default()
    };
    let links = tx
        .query(
            "SELECT id, source_id, target_id FROM assoc_edges WHERE bank_id = $1",
            &[&bank],
        )
        .am("erase notes links query")?;
    stored.links.extend(
        links
            .iter()
            .map(|row| (row.get(0), [row.get(1), row.get(2)])),
    );
    for &task_id in &notes.tasks {
        if !task_carried(tx, bank, task_id)? {
            stored.free_tasks.insert(task_id.to_owned());
        }
    }
    Ok(stored)
}

/// Id, operation, record id, and detail of the rows of one bank in `table`.
fn detail_rows(
    tx: &mut Transaction<'_>,
    (table, operation): (&str, &str),
    bank: &str,
) -> Result<Vec<Row>, AmError> {
    tx.query(
        &format!(
            "SELECT id, {operation}::text, item_id, detail_json FROM {table}
             WHERE bank_id = $1"
        ),
        &[&bank],
    )
    .am("erase notes query")
}

fn purge_details(
    tx: &mut Transaction<'_>,
    table: &str,
    rows: &[Row],
    notes: &BankNotes<'_>,
    stored: &Stored,
) -> Result<(), AmError> {
    let update = format!(
        "UPDATE {table} SET item_id = $2, detail_json = audit_detail_without_notes(detail_json)
         WHERE id = $1"
    );
    for row in rows {
        let (id, operation, item_id, detail): (&str, &str, Option<&str>, &str) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        if holds_text(item_id, detail) && !notes.keeps(stored, operation, item_id, detail) {
            let item_id = item_id.map(|id| cut_explicit_id(id).unwrap_or(id));
            tx.execute(&update, &[&id, &item_id])
                .am("erase notes update")
                .map_err(name_trigger_remedy)?;
        }
    }
    Ok(())
}

/// The edge ids the sync conflicts of one bank name.
fn conflict_rows(tx: &mut Transaction<'_>, bank: &str) -> Result<Vec<Row>, AmError> {
    tx.query(
        "SELECT DISTINCT entity_id FROM sync_conflicts
         WHERE bank_id = $1 AND entity_kind = $2",
        &[&bank, &KIND_ASSOC],
    )
    .am("erase conflict query")
}

/// A sync conflict names a contested edge by its id, which carries the
/// relationship text, and a contested task or failure by the id its caller chose.
fn purge_conflict_ids(
    tx: &mut Transaction<'_>,
    bank: &str,
    rows: &[Row],
    notes: &BankNotes<'_>,
    stored: &Stored,
) -> Result<(), AmError> {
    for row in rows {
        let id: &str = row.get(0);
        if let Some(bare) = cut_explicit_id(id).filter(|_| !notes.keeps_link(stored, id)) {
            tx.execute(
                "UPDATE sync_conflicts SET entity_id = $4, winner_mutation_id = 'local:' || $4
                 WHERE bank_id = $1 AND entity_kind = $2 AND entity_id = $3",
                &[&bank, &KIND_ASSOC, &id, &bare],
            )
            .am("erase conflict update")?;
        }
    }
    tx.execute(BLANK_LOST_CONFLICTS, &[&bank])
        .am("erase lost conflicts")?;
    Ok(())
}

#[cfg(test)]
#[path = "note_purge_tests.rs"]
pub(crate) mod note_purge_tests;
