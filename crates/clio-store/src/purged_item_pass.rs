// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the pass that the first open runs once over a database:
//! it clears what an erasure clears of the items that are purged already.
//!
//! A task or failure record of an erased item is deleted. A sync copy this server can
//! open is judged by every item its payload names, as a copy that arrives now is. The
//! recorded owner of every other copy is marked as partial, so the next pass that has
//! the sync key reads the payload and adds the items it names.
//!
//! In each bank an erasure worked in, the notes go through the purge an erasure runs.
//! In a store that records an erasure, so do the push watermarks and the notes about
//! beliefs that are gone. A store without an erasure keeps all of them.
//!
//! ## Owns
//! - The setting that says whether the pass ran, and the order of its steps
//! - Which records and which stored copies the pass reads
//! - Which banks an erasure worked in
//!
//! ## Does not own
//! - When an erased item or subject takes a copy (`late_copy`)
//! - Finding the owner of a copy (the sync crate)
//! - The stored MemTree (`memtree_erasures`)
//! - Which notes keep their text (`erase_notes`), and the purge of the notes and the
//!   watermarks (`sqlite_erase_notes`, `sqlite_erase_triples`, `postgres_erase`)
//!
//! ## Boundary
//!
//! Changes to what the first open clears of a purged item should normally require
//! changes here. Changes to what an erasure clears should not.
//!
//! Keep this module focused on the pass of the first open.

use crate::copy_owner::{BLANK_JOURNAL, CopyTable, RECORDS_ERASURE};
use crate::dek::{CiphertextEnvelope, DekProvider, composite_row_id};
use crate::distilled_source_guard::lock_unit_writes;
use crate::erase_notes::{BankNotes, erased_item_ids};
use crate::erase_sync_copies::{CopyBanks, ERASED_SYNC_PAYLOAD, named_items};
use crate::journal_seal::{BATCH, JOURNAL_FIELD};
use crate::late_copy::{LateCopy, lock_copies, recheck_postgres, recheck_sqlite};
use crate::memtree_erasures::{END_CLEARING, START_CLEARING, erased_items};
use crate::migrate::{IntoAmError, now_iso};
use crate::postgres_erase::{note_purge, triple_purge};
use crate::sync_store::{DLQ_COLS, JOURNAL_COLS, SyncJournalRow};
use crate::{postgres_copy_owner, postgres_sync_rows, sqlite_copy_owner, sqlite_sync_rows};
use crate::{sqlite_erase_notes, sqlite_erase_triples};
use clio_types::AmError;
use serde_json::Value;
use std::collections::BTreeSet;
use zeroize::Zeroizing;

/// The setting that says whether the pass ran: `pending` or `done`. A backup of an
/// earlier release has no such row, so the first open after its restore runs the pass.
const COMPLETED: &str = "purged_items_cleared";

/// The banks with a row the pass can change.
const BANKS: &str = "SELECT bank_id FROM task_records UNION SELECT bank_id FROM failure_records
    UNION SELECT bank_id FROM sync_mutations UNION SELECT bank_id FROM sync_dead_letter
    UNION SELECT bank_id FROM items UNION SELECT bank_id FROM hygiene_audit_logs
    UNION SELECT bank_id FROM sync_conflicts
    UNION SELECT bank_id FROM audit_events WHERE bank_id IS NOT NULL";

/// Whether an erasure worked in the bank `$1`: it was asked for there, it destroyed a
/// key of the bank, or it took an item. A bank without one keeps each note.
fn worked_in_bank() -> String {
    format!(
        "SELECT EXISTS (SELECT 1 FROM compliance_tombstones WHERE bank_id = $1)
           OR EXISTS (SELECT 1 FROM subject_bank_keys
             WHERE bank_id = $1 AND shredded_at IS NOT NULL)
           OR EXISTS ({})",
        erased_item_ids()
    )
}

/// The statements for the bank `$1`: delete the records of erased items, blank the ids
/// of the journal rows that are empty already, and mark the recorded owners that a
/// payload can add an item to. The kinds left out record every item they name.
fn bank_statements() -> [String; 5] {
    let delete = |table: &str| {
        let erased = erased_items(&format!(
            "IN (SELECT item_id FROM {table} WHERE bank_id = $1)"
        ));
        format!("DELETE FROM {table} WHERE bank_id = $1 AND item_id IN ({erased})")
    };
    let mark = |table: CopyTable, kinds: &str| {
        format!(
            r#"{} '{{"partial":true,' || substr(copy_owner, 2)
               WHERE bank_id = $1 AND copy_owner LIKE '{{"subjects":%'{kinds}"#,
            table.set_owner()
        )
    };
    [
        delete("task_records"),
        delete("failure_records"),
        format!("{BLANK_JOURNAL} WHERE bank_id = $1 AND content_sealed = '{ERASED_SYNC_PAYLOAD}'"),
        mark(
            CopyTable::Journal,
            " AND entity_kind IN ('item', 'task', 'failure', 'triple')",
        ),
        mark(CopyTable::DeadLetter, ""),
    ]
}

/// The journal rows that hold content, name items, and are in a bank with a purged one.
fn journal_rows() -> String {
    format!(
        r#"SELECT {JOURNAL_COLS} FROM sync_mutations
           WHERE content_sealed <> '{{"erased":true}}'
             AND entity_kind IN ('item', 'task', 'failure', 'assoc_edge')
             AND bank_id IN (SELECT bank_id FROM items WHERE content_ciphertext IS NULL)"#
    )
}

/// The dead letters that hold content.
fn dead_letters() -> String {
    format!(
        r#"SELECT {DLQ_COLS} FROM sync_dead_letter
           WHERE envelope_json NOT IN ('{{"erased":true}}', '{{"refused":true}}')"#
    )
}

/// One journal row with the items its payload names. A payload this server did not seal,
/// or whose key is gone, adds none.
///
/// # Errors
/// A key store that cannot be read.
fn journal_copy<'a>(
    row: &'a SyncJournalRow,
    kms: &dyn DekProvider,
) -> Result<LateCopy<'a>, AmError> {
    let copy = LateCopy::journal(row, false, kms)?;
    let sealed = row.content_sealed.as_deref().unwrap_or_default();
    let Ok(envelope) = CiphertextEnvelope::from_storage_string(sealed) else {
        return Ok(copy);
    };
    let row_id = composite_row_id(&[&row.bank_id, &row.sync_mutation_id]);
    let plain = match kms.decrypt(JOURNAL_FIELD, &row_id, &envelope) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(err) if crate::is_unreadable_content(&err) => return Ok(copy),
        Err(err) => return Err(err),
    };
    let payload = serde_json::from_slice(&plain).unwrap_or(Value::Null);
    Ok(copy.holding(named_items(&row.entity_kind, &row.entity_id, &payload)))
}

/// Run the pass, once for each database. The journal goes first: a dead letter that holds
/// a whole journal row follows that row.
///
/// # Errors
/// Storage failures, or a key store that cannot be read.
pub(crate) fn complete_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
) -> Result<(), AmError> {
    let first = tx
        .execute(START_CLEARING, [COMPLETED, "done", &now_iso()])
        .am("purged items setting")?;
    if first == 0 {
        return Ok(());
    }
    let banks: Vec<String> = tx
        .prepare(BANKS)
        .and_then(|mut rows| rows.query_map([], |row| row.get(0))?.collect())
        .am("purged items banks")?;
    for bank in &banks {
        for statement in bank_statements() {
            tx.execute(&statement, [bank])
                .am("purged items records and owners")?;
        }
        let worked = tx.query_row(&worked_in_bank(), [bank], |row| row.get(0));
        if worked.am("purged items bank read")? {
            sqlite_erase_notes::purge_bank_notes(tx, bank, &BankNotes::default())?;
        }
    }
    let erasure = tx.query_row(RECORDS_ERASURE, [], |row| row.get(0));
    if erasure.am("purged items erasure read")? {
        sqlite_erase_triples::purge_push_watermarks(tx, &CopyBanks::All)?;
        sqlite_erase_notes::purge_lost_belief_notes(tx, &CopyBanks::All)?;
    }
    let mut after = (String::new(), String::new());
    loop {
        let from = (after.0.as_str(), after.1.as_str());
        let read = sqlite_sync_rows::read_journal_row;
        let rows = sqlite_copy_owner::copies(tx, &journal_rows(), from, BATCH, read)?;
        let Some(last) = rows.last() else { break };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        for row in &rows {
            recheck_sqlite(tx, kms, &journal_copy(row, kms)?)?;
        }
    }
    after = (String::new(), String::new());
    loop {
        let from = (after.0.as_str(), after.1.as_str());
        let read = sqlite_sync_rows::read_dlq_row;
        let rows = sqlite_copy_owner::copies(tx, &dead_letters(), from, BATCH, read)?;
        let Some(last) = rows.last() else {
            return Ok(());
        };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        for row in &rows {
            recheck_sqlite(tx, kms, &LateCopy::letter(row, false, kms)?)?;
        }
    }
}

/// The Postgres twin of [`complete_sqlite`]. Each bank and each batch of copies commits
/// alone. The setting is pending until the last one is done, so a pass that stops between
/// two of them starts again at the next open. A restore that replaces the settings during
/// the pass leaves no pending row to turn to done, so the next open runs the pass again.
///
/// # Errors
/// As [`complete_sqlite`].
pub(crate) fn complete_postgres(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
) -> Result<(), AmError> {
    let done = client
        .query_opt(
            "SELECT 1 FROM schema_settings WHERE key = $1 AND value = 'done'",
            &[&COMPLETED],
        )
        .am("purged items setting read")?;
    if done.is_some() {
        return Ok(());
    }
    client
        .execute(START_CLEARING, &[&COMPLETED, &"pending", &now_iso()])
        .am("purged items setting pending")?;
    for row in client.query(BANKS, &[]).am("purged items banks")? {
        let bank: &str = row.get(0);
        let mut tx = client.transaction().am("purged items begin")?;
        lock_unit_writes(&mut tx, &BTreeSet::from([bank]))?;
        for statement in bank_statements() {
            tx.execute(&statement, &[&bank])
                .am("purged items records and owners")?;
        }
        let worked = tx.query_one(&worked_in_bank(), &[&bank]);
        if worked.am("purged items bank read")?.get(0) {
            note_purge::purge_bank_notes(&mut tx, bank, &BankNotes::default())?;
        }
        tx.commit().am("purged items commit")?;
    }
    let mut tx = client.transaction().am("purged items begin")?;
    let erasure = tx.query_one(RECORDS_ERASURE, &[]);
    if erasure.am("purged items erasure read")?.get(0) {
        triple_purge::purge_push_watermarks(&mut tx, &CopyBanks::All)?;
        note_purge::purge_lost_belief_notes(&mut tx, &CopyBanks::All)?;
    }
    tx.commit().am("purged items commit")?;
    let mut after = (String::new(), String::new());
    loop {
        let from = (after.0.as_str(), after.1.as_str());
        let read = postgres_sync_rows::read_journal_row;
        let rows = postgres_copy_owner::copies(client, &journal_rows(), from, BATCH, read)?;
        let Some(last) = rows.last() else { break };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        let copies: Result<Vec<_>, _> = rows.iter().map(|row| journal_copy(row, kms)).collect();
        recheck_batch(client, kms, &copies?)?;
    }
    after = (String::new(), String::new());
    loop {
        let from = (after.0.as_str(), after.1.as_str());
        let read = postgres_sync_rows::read_dlq_row;
        let rows = postgres_copy_owner::copies(client, &dead_letters(), from, BATCH, read)?;
        let Some(last) = rows.last() else { break };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        let letter = |row| LateCopy::letter(row, false, kms);
        let copies: Result<Vec<_>, _> = rows.iter().map(letter).collect();
        recheck_batch(client, kms, &copies?)?;
    }
    client
        .execute(END_CLEARING, &[&COMPLETED, &now_iso()])
        .am("purged items setting done")?;
    Ok(())
}

/// Judge one batch of stored copies in a transaction that locks what they name.
fn recheck_batch(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
    copies: &[LateCopy<'_>],
) -> Result<(), AmError> {
    let mut tx = client.transaction().am("purged item copies begin")?;
    lock_copies(&mut tx, copies)?;
    for copy in copies {
        recheck_postgres(&mut tx, kms, copy)?;
    }
    tx.commit().am("purged item copies commit")
}

#[cfg(test)]
#[path = "purged_item_pass_notes_tests.rs"]
mod purged_item_pass_notes_tests;
#[cfg(test)]
#[path = "purged_item_pass_tests.rs"]
mod purged_item_pass_tests;
