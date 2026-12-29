// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the read that names the data subjects of one
//! bank and counts the items each one holds.
//!
//! ## Owns
//! - `SubjectItemStore` and its SQLite and Postgres reads
//! - `SubjectItemCount`, one subject with its item count
//!
//! ## Does not own
//! - The items of one subject (`ComplianceStore::list_subject_items`)
//! - The banks of one subject (`BankScopeStore`)
//! - Who may read the list (`clio-compliance`)
//!
//! ## Boundary
//!
//! Changes to which rows make a bank hold a subject's items should normally
//! require changes here. Changes to the item writes should not.
//!
//! Keep this module focused on the per-subject item counts of one bank.

use crate::erased_subject_rows::SUBJECT_ERASED;
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use clio_types::AmError;

/// One data subject of a bank, with the number of items it holds there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectItemCount {
    /// The data subject. An item stored without one is counted for no subject.
    pub subject_id: String,
    /// The stored items of the subject, discarded and closed ones included.
    pub items: usize,
}

/// Read the data subjects that hold items in one bank.
pub trait SubjectItemStore: Send + Sync {
    /// One page of the subjects with items in `bank_id`, in byte order of the
    /// subject id, and the number of subjects before paging. The rows an erasure
    /// leaves behind name their subject and hold nothing, so they do not count.
    /// An item stored without a subject sits under its own id. When Clio
    /// generated that id (`itm-cli-` or `itm-mcp-`), it is not listed, and
    /// neither are the later revisions under it. Every other subject is listed,
    /// an item id the caller chose included.
    ///
    /// # Errors
    /// Storage failures.
    fn subject_item_counts(
        &self,
        bank_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<SubjectItemCount>, usize), AmError>;
}

/// The items of a bank (`$1`) that hold something of a subject. A subject id is
/// left out only when both hold: Clio generated it, and it names an item of the
/// bank that sits under its own id.
fn held() -> String {
    format!(
        "FROM items WHERE bank_id = $1 AND subject_id IS NOT NULL AND NOT {SUBJECT_ERASED}
         AND NOT (substr(subject_id, 1, 8) IN ('itm-cli-', 'itm-mcp-')
             AND EXISTS (SELECT 1 FROM items own WHERE own.id = items.subject_id
                 AND own.bank_id = items.bank_id AND own.subject_id = own.id))"
    )
}

/// A page bound as SQL takes it; no store holds more rows than `i64::MAX`.
fn bound(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// A row count as SQL returns it, which is never negative.
fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or(0)
}

impl SubjectItemStore for SqliteStore {
    fn subject_item_counts(
        &self,
        bank_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<SubjectItemCount>, usize), AmError> {
        self.with_conn(|conn| {
            let tx = conn.transaction().am("subject items begin")?;
            let total: i64 = tx
                .query_row(
                    &format!("SELECT COUNT(DISTINCT subject_id) {}", held()),
                    [bank_id],
                    |row| row.get(0),
                )
                .am("subject items total")?;
            let rows = tx
                .prepare(&format!(
                    "SELECT subject_id, COUNT(*) {}
                     GROUP BY subject_id ORDER BY subject_id LIMIT $2 OFFSET $3",
                    held()
                ))
                .am("subject items prepare")?
                .query_map(
                    rusqlite::params![bank_id, bound(limit), bound(offset)],
                    |row| {
                        Ok(SubjectItemCount {
                            subject_id: row.get(0)?,
                            items: count(row.get(1)?),
                        })
                    },
                )
                .am("subject items query")?
                .collect::<Result<Vec<_>, _>>()
                .am("subject items rows")?;
            Ok((rows, count(total)))
        })
    }
}

impl SubjectItemStore for PostgresStore {
    fn subject_item_counts(
        &self,
        bank_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<SubjectItemCount>, usize), AmError> {
        self.with_client(|client| {
            let total: i64 = client
                .query_one(
                    &format!("SELECT COUNT(DISTINCT subject_id) {}", held()),
                    &[&bank_id],
                )
                .am("subject items total")?
                .get(0);
            let rows = client
                .query(
                    &format!(
                        "SELECT subject_id, COUNT(*) {}
                         GROUP BY subject_id ORDER BY subject_id COLLATE \"C\" LIMIT $2 OFFSET $3",
                        held()
                    ),
                    &[&bank_id, &bound(limit), &bound(offset)],
                )
                .am("subject items query")?
                .iter()
                .map(|row| SubjectItemCount {
                    subject_id: row.get(0),
                    items: count(row.get(1)),
                })
                .collect();
            Ok((rows, count(total)))
        })
    }
}

#[cfg(test)]
#[path = "subject_items_tests.rs"]
mod subject_items_tests;
