// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres side of the stored sync copies'
//! owner: finding the local records an owner is resolved from, listing the
//! copies that name none, and recording what was found.
//!
//! ## Owns
//! - The Postgres statements behind [`CopyOwnerStore`]
//!
//! ## Does not own
//! - The owner's shape and the blanking statements (`copy_owner`)
//! - Which copies an erasure blanks (`postgres_erase::triple_purge`)
//!
//! ## Boundary
//!
//! Changes to how an owner is looked up or written on Postgres should normally
//! require changes here. Changes to what an owner is should not.
//!
//! Keep this module focused on the Postgres copy-owner statements.

use crate::copy_owner::{
    BLANK_JOURNAL, CopyOwner, CopyOwnerStore, CopySet, CopyTable, OwnedCopy, READ_ROW,
    RECORDS_ERASURE,
};
use crate::late_copy::{Erased, LateCopy, erased_postgres, lock_copies};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_sync_rows::{limit_i64, read_dlq_row, read_journal_row};
use crate::sync_store::{
    DLQ_COLS, JOURNAL_COLS, JournalAppendOutcome, SyncDeadLetterRow, SyncJournalRow,
};
use crate::triple_cipher::object_matches;
use clio_types::AmError;

impl CopyOwnerStore for PostgresStore {
    fn triple_carriers(
        &self,
        bank_id: &str,
        subject: &str,
        predicate: &str,
        object: Option<&str>,
    ) -> Result<Vec<String>, AmError> {
        self.with_client(|client| {
            let rows = client
                .query(
                    "SELECT id, item_id, object_ciphertext FROM triples
                     WHERE bank_id = $1 AND subject = $2 AND predicate = $3 ORDER BY id",
                    &[&bank_id, &subject, &predicate],
                )
                .am("triple carriers query")?;
            let mut carriers = Vec::new();
            for row in rows {
                let (id, item): (String, String) = (row.get(0), row.get(1));
                let cipher: Option<String> = row.get(2);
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
        self.with_client(|client| {
            Ok(client
                .query(
                    "SELECT DISTINCT subject_id FROM items
                     WHERE bank_id = $1 AND id = ANY($2) AND subject_id <> '' ORDER BY 1",
                    &[&bank_id, &item_ids],
                )
                .am("item subject read")?
                .iter()
                .map(|row| row.get(0))
                .collect())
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
        crate::postgres_sync_records::journal_append_pg(self, row, true)
    }

    fn dead_letter_open_unnamed(&self, row: &SyncDeadLetterRow) -> Result<(), AmError> {
        crate::postgres_sync::state::dead_letter_open_pg(self, row, true)
    }

    fn records_erasure(&self) -> Result<bool, AmError> {
        self.with_client(|client| {
            Ok(client
                .query_one(RECORDS_ERASURE, &[])
                .am("erasure record read")?
                .get(0))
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
        self.with_client(|client| {
            client
                .execute(
                    &format!("{BLANK_JOURNAL} {READ_ROW}"),
                    &[&row.bank_id, &row.sync_mutation_id, &row.content_sealed],
                )
                .am("erased journal row blank")
                .map(|_| ())
        })
    }
}

/// The Postgres twin of `sqlite_copy_owner::record`. An erasure holds its locks until its
/// purge commits, so an erasure that did not see an owner written here is seen here. The
/// locks of all copies are taken first and in one order, which keeps two of these
/// transactions from deadlocking.
fn record(
    store: &PostgresStore,
    table: CopyTable,
    set: CopySet,
    copies: &[OwnedCopy],
) -> Result<(), AmError> {
    let kms = store.kms().as_ref();
    let row = "WHERE bank_id = $1 AND sync_mutation_id = $2";
    let still = table.holds(set);
    store.with_client(|client| {
        let mut tx = client.transaction().am("copy owner begin")?;
        let mut late = Vec::with_capacity(copies.len());
        for copy in copies {
            let envelope: Option<String> = match table {
                CopyTable::Journal => None,
                CopyTable::DeadLetter => tx
                    .query_opt(
                        &format!("SELECT envelope_json FROM sync_dead_letter {row}"),
                        &[&copy.bank_id, &copy.sync_mutation_id],
                    )
                    .am("copy owner envelope read")?
                    .map(|row| row.get(0)),
            };
            late.push(LateCopy::stored(table, copy, envelope.as_deref()));
        }
        lock_copies(&mut tx, &late)?;
        for (copy, late) in copies.iter().zip(&late) {
            if erased_postgres(&mut tx, kms, late)? == Erased::No {
                tx.execute(
                    &format!("{} $3 {row} AND {still}", table.set_owner()),
                    &[
                        &copy.bank_id,
                        &copy.sync_mutation_id,
                        &copy.owner.encode(kms)?,
                    ],
                )
            } else {
                tx.execute(
                    &format!("{} {row} AND {still}", table.blank()),
                    &[&copy.bank_id, &copy.sync_mutation_id],
                )
            }
            .am("copy owner write")?;
        }
        tx.commit().am("copy owner commit")
    })
}

/// Blank one copy while it is in `set`.
fn blank(
    store: &PostgresStore,
    table: CopyTable,
    set: CopySet,
    bank_id: &str,
    sync_mutation_id: &str,
) -> Result<(), AmError> {
    let sql = format!(
        "{} WHERE bank_id = $1 AND sync_mutation_id = $2 AND {}",
        table.blank(),
        table.holds(set)
    );
    store.with_client(|client| {
        client
            .execute(&sql, &[&bank_id, &sync_mutation_id])
            .am("sync copy blank")
            .map(|_| ())
    })
}

/// One page of the rows `sql` selects, after the `(bank_id, sync_mutation_id)`
/// position.
fn copies<T>(
    store: &PostgresStore,
    sql: &str,
    (bank_id, mutation_id): (&str, &str),
    limit: usize,
    read: fn(&postgres::Row) -> T,
) -> Result<Vec<T>, AmError> {
    store.with_client(|client| {
        Ok(client
            .query(
                &format!(
                    "{sql} AND (bank_id, sync_mutation_id) > ($1, $2)
                     ORDER BY bank_id, sync_mutation_id LIMIT $3"
                ),
                &[&bank_id, &mutation_id, &limit_i64(limit)],
            )
            .am("unowned copies query")?
            .iter()
            .map(read)
            .collect())
    })
}

#[cfg(test)]
#[path = "postgres_copy_owner_tests.rs"]
mod postgres_copy_owner_tests;
