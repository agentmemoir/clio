// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite side of the stored sync copies'
//! owner: finding the local records an owner is resolved from, listing the
//! copies that name none, and recording what was found.
//!
//! ## Owns
//! - The SQLite statements behind [`CopyOwnerStore`]
//!
//! ## Does not own
//! - The owner's shape and the blanking statements (`copy_owner`)
//! - Which copies an erasure blanks (`sqlite_erase_triples`)
//!
//! ## Boundary
//!
//! Changes to how an owner is looked up or written on SQLite should normally
//! require changes here. Changes to what an owner is should not.
//!
//! Keep this module focused on the SQLite copy-owner statements.

use crate::copy_owner::{
    BLANK_JOURNAL, CopyOwner, CopyOwnerStore, CopySet, CopyTable, OwnedCopy, READ_ROW,
    RECORDS_ERASURE,
};
use crate::late_copy::{Erased, LateCopy, erased_sqlite};
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::sqlite_sync_rows::{read_dlq_row, read_journal_row};
use crate::subject_slot::begin_subject_write;
use crate::sync_store::{
    DLQ_COLS, JOURNAL_COLS, JournalAppendOutcome, SyncDeadLetterRow, SyncJournalRow,
};
use crate::triple_cipher::object_matches;
use clio_types::AmError;
use rusqlite::{OptionalExtension, Row, params};

impl CopyOwnerStore for SqliteStore {
    fn triple_carriers(
        &self,
        bank_id: &str,
        subject: &str,
        predicate: &str,
        object: Option<&str>,
    ) -> Result<Vec<String>, AmError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, item_id, object_ciphertext FROM triples
                     WHERE bank_id = ?1 AND subject = ?2 AND predicate = ?3 ORDER BY id",
                )
                .am("triple carriers prepare")?;
            let mut rows = stmt
                .query(params![bank_id, subject, predicate])
                .am("triple carriers query")?;
            let mut carriers = Vec::new();
            while let Some(row) = rows.next().am("triple carriers row")? {
                let id: String = row.get(0).am("triple carriers id")?;
                let item: String = row.get(1).am("triple carriers item")?;
                let cipher: Option<String> = row.get(2).am("triple carriers object")?;
                match object_matches(self.kms().as_ref(), &id, cipher.as_deref(), object) {
                    Ok(true) if !carriers.contains(&item) => carriers.push(item),
                    Err(err) if !crate::is_unreadable_content(&err) => return Err(err),
                    _ => {}
                }
            }
            Ok(carriers)
        })
    }

    fn item_subjects(&self, bank_id: &str, item_ids: &[String]) -> Result<Vec<String>, AmError> {
        self.with_conn(|conn| {
            let mut subjects = Vec::new();
            for item_id in item_ids {
                let subject: Option<String> = conn
                    .query_row(
                        "SELECT subject_id FROM items
                         WHERE bank_id = ?1 AND id = ?2 AND subject_id <> ''",
                        params![bank_id, item_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .am("item subject read")?;
                subjects.extend(subject.filter(|found| !subjects.contains(found)));
            }
            Ok(subjects)
        })
    }

    fn journal_copies(
        &self,
        set: CopySet,
        after: (&str, &str),
        limit: usize,
        client_sealed: bool,
    ) -> Result<Vec<SyncJournalRow>, AmError> {
        let sql = format!(
            "SELECT {JOURNAL_COLS} FROM sync_mutations WHERE encrypted <= {} AND {}",
            i32::from(client_sealed),
            CopyTable::Journal.holds(set)
        );
        copies(self, &sql, after, limit, read_journal_row)
    }

    fn dead_letter_copies(
        &self,
        set: CopySet,
        after: (&str, &str),
        limit: usize,
    ) -> Result<Vec<SyncDeadLetterRow>, AmError> {
        let sql = format!(
            "SELECT {DLQ_COLS} FROM sync_dead_letter WHERE {}",
            CopyTable::DeadLetter.holds(set)
        );
        copies(self, &sql, after, limit, read_dlq_row)
    }

    fn record_copy_owners(&self, table: CopyTable, copies: &[OwnedCopy]) -> Result<(), AmError> {
        record(self, table, CopySet::NoOwner, copies)
    }

    fn journal_append_unnamed(
        &self,
        row: &SyncJournalRow,
    ) -> Result<JournalAppendOutcome, AmError> {
        crate::sync_records::journal_append_sqlite(self, row, true)
    }

    fn dead_letter_open_unnamed(&self, row: &SyncDeadLetterRow) -> Result<(), AmError> {
        crate::sqlite_sync::state::dead_letter_open_sqlite(self, row, true)
    }

    fn records_erasure(&self) -> Result<bool, AmError> {
        self.with_conn(|conn| {
            conn.query_row(RECORDS_ERASURE, [], |row| row.get(0))
                .am("erasure record read")
        })
    }

    fn blank_unowned_copy(
        &self,
        table: CopyTable,
        bank_id: &str,
        sync_mutation_id: &str,
    ) -> Result<(), AmError> {
        blank(self, table, CopySet::NoOwner, bank_id, sync_mutation_id)
    }

    fn settle_belief_copy(
        &self,
        table: CopyTable,
        bank_id: &str,
        sync_mutation_id: &str,
        owner: Option<&CopyOwner>,
    ) -> Result<(), AmError> {
        let set = CopySet::BeliefSubject;
        match owner {
            Some(owner) => record(
                self,
                table,
                set,
                &[OwnedCopy::new(bank_id, sync_mutation_id, owner.clone())],
            ),
            None => blank(self, table, set, bank_id, sync_mutation_id),
        }
    }

    fn blank_erased_row(&self, row: &SyncJournalRow) -> Result<(), AmError> {
        self.with_conn(|conn| {
            conn.execute(
                &format!("{BLANK_JOURNAL} {READ_ROW}"),
                params![row.bank_id, row.sync_mutation_id, row.content_sealed],
            )
            .am("erased journal row blank")
            .map(|_| ())
        })
    }
}

/// Record the owner of each of `copies` that is still in `set`, or blank the copy when
/// the store records an erasure that takes it.
fn record(
    store: &SqliteStore,
    table: CopyTable,
    set: CopySet,
    copies: &[OwnedCopy],
) -> Result<(), AmError> {
    let kms = store.kms().as_ref();
    let row = "WHERE bank_id = ?1 AND sync_mutation_id = ?2";
    let still = table.holds(set);
    store.with_conn(|conn| {
        let tx = begin_subject_write(conn, "copy owner begin")?;
        for copy in copies {
            let envelope: Option<String> = match table {
                CopyTable::Journal => None,
                CopyTable::DeadLetter => tx
                    .query_row(
                        &format!("SELECT envelope_json FROM sync_dead_letter {row}"),
                        [&copy.bank_id, &copy.sync_mutation_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .am("copy owner envelope read")?,
            };
            let late = LateCopy::stored(table, copy, envelope.as_deref());
            if erased_sqlite(&tx, kms, &late)? == Erased::No {
                tx.execute(
                    &format!("{} ?3 {row} AND {still}", table.set_owner()),
                    params![copy.bank_id, copy.sync_mutation_id, copy.owner.encode(kms)?],
                )
            } else {
                tx.execute(
                    &format!("{} {row} AND {still}", table.blank()),
                    [&copy.bank_id, &copy.sync_mutation_id],
                )
            }
            .am("copy owner write")?;
        }
        tx.commit().am("copy owner commit")
    })
}

/// Blank one copy while it is in `set`.
fn blank(
    store: &SqliteStore,
    table: CopyTable,
    set: CopySet,
    bank_id: &str,
    sync_mutation_id: &str,
) -> Result<(), AmError> {
    let sql = format!(
        "{} WHERE bank_id = ?1 AND sync_mutation_id = ?2 AND {}",
        table.blank(),
        table.holds(set)
    );
    store.with_conn(|conn| {
        conn.execute(&sql, params![bank_id, sync_mutation_id])
            .am("sync copy blank")
            .map(|_| ())
    })
}

/// One page of the rows `sql` selects, after the `(bank_id, sync_mutation_id)`
/// position.
fn copies<T>(
    store: &SqliteStore,
    sql: &str,
    (bank_id, mutation_id): (&str, &str),
    limit: usize,
    read: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, AmError> {
    store.with_conn(|conn| {
        conn.prepare(&format!(
            "{sql} AND (bank_id, sync_mutation_id) > (?1, ?2)
             ORDER BY bank_id, sync_mutation_id LIMIT ?3"
        ))
        .am("unowned copies prepare")?
        .query_map(
            params![
                bank_id,
                mutation_id,
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            read,
        )
        .am("unowned copies query")?
        .collect::<Result<_, _>>()
        .am("unowned copies row")
    })
}

#[cfg(test)]
#[path = "sqlite_copy_owner_tests.rs"]
mod sqlite_copy_owner_tests;
