// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the read that lists the open dead letters of
//! some banks without their content.
//!
//! ## Owns
//! - `DeadLetterPageStore` and its SQLite and Postgres reads
//! - `OpenDeadLetter`, the four facts a listing gives about one row
//!
//! ## Does not own
//! - Writing, reopening, or acknowledging a row (`sync_store`)
//! - The full row with its envelope (`SyncStore::dead_letter_list`)
//! - Who may read the list (`clio-mcp`)
//!
//! ## Boundary
//!
//! Changes to what a listing says about a row, or to its order, should normally
//! require changes here. Changes to the row writes should not.
//!
//! Keep this module focused on the content-free dead-letter listing.

use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::sync_store_rows::DeadLetterStatus;
use clio_types::AmError;

/// One open dead letter as a listing shows it. It has no envelope, detail, or
/// error text, and the reads never select them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OpenDeadLetter {
    /// Stable idempotency key of the quarantined mutation.
    pub sync_mutation_id: String,
    /// Bank isolation key.
    pub bank_id: String,
    /// Stable reject reason.
    pub reason_code: String,
    /// First-seen timestamp (ISO-8601 UTC text).
    pub first_seen: String,
}

/// List the open dead letters of some banks.
pub trait DeadLetterPageStore: Send + Sync {
    /// One page of the open rows of `banks`, oldest first, and the number of
    /// open rows before paging. Rows first seen at the same time follow the
    /// byte order of bank and mutation id, so pages never overlap.
    ///
    /// # Errors
    /// Storage failures.
    fn dead_letter_open_page(
        &self,
        banks: &[String],
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<OpenDeadLetter>, usize), AmError>;
}

/// A page bound as SQL takes it; no store holds more rows than `i64::MAX`.
fn bound(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// A row count as SQL returns it, which is never negative.
fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or(0)
}

impl DeadLetterPageStore for SqliteStore {
    fn dead_letter_open_page(
        &self,
        banks: &[String],
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<OpenDeadLetter>, usize), AmError> {
        let banks = serde_json::Value::from(banks).to_string();
        let open = DeadLetterStatus::Open.as_str();
        let held = "FROM sync_dead_letter \
                    WHERE bank_id IN (SELECT value FROM json_each($1)) AND status = $2";
        self.with_conn(|conn| {
            let tx = conn.transaction().am("sync dlq page begin")?;
            let total: i64 = tx
                .query_row(
                    &format!("SELECT COUNT(*) {held}"),
                    rusqlite::params![banks, open],
                    |row| row.get(0),
                )
                .am("sync dlq page total")?;
            let rows = tx
                .prepare(&format!(
                    "SELECT sync_mutation_id, bank_id, reason_code, first_seen {held} \
                     ORDER BY first_seen, bank_id, sync_mutation_id LIMIT $3 OFFSET $4"
                ))
                .am("sync dlq page prepare")?
                .query_map(
                    rusqlite::params![banks, open, bound(limit), bound(offset)],
                    |row| {
                        Ok(OpenDeadLetter {
                            sync_mutation_id: row.get(0)?,
                            bank_id: row.get(1)?,
                            reason_code: row.get(2)?,
                            first_seen: row.get(3)?,
                        })
                    },
                )
                .am("sync dlq page query")?
                .collect::<Result<Vec<_>, _>>()
                .am("sync dlq page rows")?;
            Ok((rows, count(total)))
        })
    }
}

impl DeadLetterPageStore for PostgresStore {
    fn dead_letter_open_page(
        &self,
        banks: &[String],
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<OpenDeadLetter>, usize), AmError> {
        let open = DeadLetterStatus::Open.as_str();
        let held = "FROM sync_dead_letter WHERE bank_id = ANY($1) AND status = $2";
        self.with_client(|client| {
            let total: i64 = client
                .query_one(&format!("SELECT COUNT(*) {held}"), &[&banks, &open])
                .am("sync dlq page total")?
                .get(0);
            let rows = client
                .query(
                    &format!(
                        "SELECT sync_mutation_id, bank_id, reason_code, first_seen {held} \
                         ORDER BY first_seen COLLATE \"C\", bank_id COLLATE \"C\", \
                                  sync_mutation_id COLLATE \"C\" LIMIT $3 OFFSET $4"
                    ),
                    &[&banks, &open, &bound(limit), &bound(offset)],
                )
                .am("sync dlq page query")?
                .iter()
                .map(|row| OpenDeadLetter {
                    sync_mutation_id: row.get(0),
                    bank_id: row.get(1),
                    reason_code: row.get(2),
                    first_seen: row.get(3),
                })
                .collect();
            Ok((rows, count(total)))
        })
    }
}

#[cfg(test)]
#[path = "dead_letter_page_tests.rs"]
mod dead_letter_page_tests;
