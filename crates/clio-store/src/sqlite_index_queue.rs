// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite `index_pending` queue SQL.
//!
//! ## Owns
//! - Enqueue, due reads, finish and fail for `index_pending` rows
//! - The row version (`updated_at`), which every write to a row raises
//!
//! ## Does not own
//! - The queue contract (`index_store`)
//! - Lexical and dense search SQL (`sqlite_index`)
//! - Retry policy and scheduling (see the `clio-index` crate)
//!
//! ## Boundary
//!
//! Changes to SQLite queue SQL should normally require changes here.
//! Changes to index content or search should not require changes here.
//!
//! Keep this module focused on SQLite queue SQL.

use crate::migrate::{IntoAmError, now_iso};
use crate::model::IndexJob;
use clio_types::AmError;
use rusqlite::{Connection, Row, params};

/// Queue one item, or mark its queued row as holding newer content.
///
/// Write paths call this inside the item's transaction, so the job row commits
/// atomically with the leaf and index work can never be silently lost. Returns
/// `true` when the row is new.
pub(crate) fn enqueue(conn: &Connection, bank_id: &str, item_id: &str) -> Result<bool, AmError> {
    // A new row has equal times, and the update below always makes them differ.
    conn.query_row(
        "INSERT INTO index_pending (bank_id, item_id, queued_at, updated_at)
         VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT (bank_id, item_id) DO UPDATE
         SET updated_at = CAST(MAX(CAST(excluded.updated_at AS INTEGER),
                                   CAST(updated_at AS INTEGER) + 1) AS TEXT),
             attempts = 0, last_error = NULL, last_attempt_at = NULL
         RETURNING queued_at = updated_at",
        params![bank_id, item_id, now_iso()],
        |r| r.get(0),
    )
    .am("index enqueue")
}

/// Due jobs, oldest first.
pub(crate) fn pending(
    conn: &Connection,
    limit: usize,
    backoff_cutoff_ms: Option<&str>,
    max_attempts: u32,
) -> Result<Vec<IndexJob>, AmError> {
    let mut stmt = conn
        .prepare(
            "SELECT bank_id, item_id, attempts, last_error, updated_at
             FROM index_pending
             WHERE (?1 IS NULL OR last_attempt_at IS NULL OR last_attempt_at < ?1)
               AND attempts < ?2
             ORDER BY queued_at
             LIMIT ?3",
        )
        .am("pending prepare")?;
    stmt.query_map(
        params![backoff_cutoff_ms, i64::from(max_attempts), limit as i64],
        job,
    )
    .am("pending rows")?
    .map(|row| row.am("pending row"))
    .collect()
}

/// The due job of one item, if it is still queued.
pub(crate) fn pending_item(
    conn: &Connection,
    bank_id: &str,
    item_id: &str,
    backoff_cutoff_ms: Option<&str>,
    max_attempts: u32,
) -> Result<Option<IndexJob>, AmError> {
    let mut stmt = conn
        .prepare(
            "SELECT bank_id, item_id, attempts, last_error, updated_at
             FROM index_pending
             WHERE bank_id = ?1 AND item_id = ?2
               AND (?3 IS NULL OR last_attempt_at IS NULL OR last_attempt_at < ?3)
               AND attempts < ?4",
        )
        .am("pending job prepare")?;
    stmt.query_map(
        params![bank_id, item_id, backoff_cutoff_ms, i64::from(max_attempts)],
        job,
    )
    .am("pending job rows")?
    .next()
    .transpose()
    .am("pending job row")
}

/// Remove the row unless it changed since `job` was read.
pub(crate) fn finish(conn: &Connection, job: &IndexJob) -> Result<bool, AmError> {
    let removed = conn
        .execute(
            "DELETE FROM index_pending
             WHERE bank_id = ?1 AND item_id = ?2 AND updated_at = ?3",
            params![job.bank_id, job.item_id, job.version],
        )
        .am("index finish")?;
    Ok(removed > 0)
}

/// Record one failed attempt unless the row changed since `job` was read.
pub(crate) fn fail(conn: &Connection, job: &IndexJob, error: &str) -> Result<bool, AmError> {
    let charged = conn
        .execute(
            "UPDATE index_pending
             SET attempts = attempts + 1, last_error = ?4, last_attempt_at = ?5,
                 updated_at = CAST(MAX(CAST(?5 AS INTEGER),
                                       CAST(updated_at AS INTEGER) + 1) AS TEXT)
             WHERE bank_id = ?1 AND item_id = ?2 AND updated_at = ?3",
            params![job.bank_id, job.item_id, job.version, error, now_iso()],
        )
        .am("index fail")?;
    Ok(charged > 0)
}

fn job(row: &Row<'_>) -> rusqlite::Result<IndexJob> {
    Ok(IndexJob {
        bank_id: row.get(0)?,
        item_id: row.get(1)?,
        attempts: u32::try_from(row.get::<_, i64>(2)?.max(0)).unwrap_or(0),
        last_error: row.get(3)?,
        version: row.get(4)?,
    })
}

#[cfg(test)]
mod tests {
    use crate::dek::LocalDevKms;
    use crate::index_queue_tests::run_queue_version_suite;
    use crate::migrate::IntoAmError;
    use crate::sqlite::SqliteStore;
    use std::sync::Arc;

    #[test]
    fn sqlite_queue_version_contract() {
        let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
        run_queue_version_suite(&store, &|sql| {
            store
                .with_conn(|conn| conn.execute_batch(sql).am("set times"))
                .unwrap();
        });
    }
}
