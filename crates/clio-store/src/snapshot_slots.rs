// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for a snapshot whose key store holds a slot of a
//! bank and subject only when the copied rows record it.
//!
//! The rows are copied before the key store, and a first write creates the slot
//! before it commits the row. So the key store can hold a slot no copied row
//! names: the write came between the two copies, or it failed. No copied content
//! is sealed under such a slot, and a restore refuses an archive that carries
//! one, because nothing ties it to a bank and subject.
//!
//! ## Owns
//! - `RecordedSlots`, the slots a copied store records, and their read:
//!   `copied_slots_sqlite` and `copied_slots_postgres`
//! - `keep_recorded_slots`, the key store copy without the other ones
//!
//! ## Does not own
//! - The copy of the rows (`sqlite_snapshot`, `postgres_dump`) and of the key
//!   store (`snapshot_keys`)
//! - The refusal at restore (the CLI)
//!
//! ## Boundary
//!
//! Changes to which key slots a snapshot carries should normally require
//! changes here. Changes to the archive layout should not.
//!
//! Keep this module focused on the slots of one snapshot.

use crate::migrate::IntoAmError;
use crate::postgres_backup_model::quote_ident;
use clio_types::{AmError, names_subject_bank_slot};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::collections::BTreeSet;
use std::path::Path;

/// The key slots the copied rows record. A slot names its subject, so the debug
/// form tells only how many there are.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RecordedSlots(BTreeSet<String>);

impl std::fmt::Debug for RecordedSlots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RecordedSlots({})", self.0.len())
    }
}

/// The table that records the slot of each bank and subject. A store of a
/// release without such slots has none.
const TABLE: &str = "subject_bank_keys";

/// The slots the SQLite store copied to `staged` records.
///
/// # Errors
/// The copy cannot be read.
pub(crate) fn copied_slots_sqlite(staged: &Path) -> Result<RecordedSlots, AmError> {
    let conn = crate::sqlite_path::open_sqlite(staged, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let sql = "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)";
    let present: bool = conn
        .query_row(sql, [TABLE], |row| row.get(0))
        .am("look for the copied key slots")?;
    if !present {
        return Ok(RecordedSlots::default());
    }
    texts(&conn, &format!("SELECT slot FROM {TABLE}")).map(RecordedSlots)
}

/// The slots the store of `schema` records, read in the transaction that dumps
/// its rows. `present` tells whether the store has the table.
///
/// # Errors
/// The rows cannot be read.
pub(crate) fn copied_slots_postgres(
    tx: &mut postgres::Transaction<'_>,
    schema: &str,
    present: impl Fn(&str) -> bool,
) -> Result<RecordedSlots, AmError> {
    if !present(TABLE) {
        return Ok(RecordedSlots::default());
    }
    let sql = format!("SELECT slot FROM {}.{TABLE}", quote_ident(schema));
    let rows = tx
        .query(sql.as_str(), &[])
        .am("read the dumped key slots")?;
    Ok(RecordedSlots(rows.iter().map(|row| row.get(0)).collect()))
}

/// Take every slot of a bank and subject that `recorded` does not hold out of
/// the key store copy at `staged`, and return how many subjects it still holds.
///
/// # Errors
/// The copy cannot be read or written.
pub(crate) fn keep_recorded_slots(staged: &Path, recorded: &RecordedSlots) -> Result<u64, AmError> {
    let conn = crate::sqlite_path::open_sqlite(staged, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // The journal stays in memory, so no key bytes reach a second file.
    conn.execute_batch("PRAGMA journal_mode = MEMORY; PRAGMA secure_delete = ON;")
        .am("prepare the key store copy")?;
    let tag: Option<String> = conn
        .query_row(crate::local_kms_db::BANK_TAG_READ, [], |row| row.get(0))
        .optional()
        .am("read the slot tag of the key store copy")?;
    if let Some(tag) = tag {
        for slot in texts(&conn, "SELECT subject_id FROM slots")? {
            if names_subject_bank_slot(&tag, &slot) && !recorded.0.contains(&slot) {
                conn.execute("DELETE FROM slots WHERE subject_id = ?1", [&slot])
                    .am("leave an unrecorded slot out of the key store copy")?;
            }
        }
    }
    crate::local_kms_db::count_subjects(&conn)
}

/// The one text column that `sql` selects.
pub(crate) fn texts(conn: &Connection, sql: &str) -> Result<BTreeSet<String>, AmError> {
    let mut statement = conn.prepare(sql).am("prepare the slot read")?;
    statement
        .query_map([], |row| row.get(0))
        .am("read the slots")?
        .collect::<Result<_, _>>()
        .am("read a slot")
}

#[cfg(test)]
#[path = "snapshot_slots_tests.rs"]
mod snapshot_slots_tests;
