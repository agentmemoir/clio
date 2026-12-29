// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for durable subject-request record persistence:
//! one row per request on both backends, saved and read back as a
//! consumer-serialized record, with the immutable scope and kind checked
//! inside the write transaction.
//!
//! ## Owns
//! - `DurableRequestStore`, the save/load contract, and `DurableRequestRow`
//! - The per-backend SQL for the insert-or-refuse save and the restart reads
//! - The conditional-write contract, with SQL in `durable_requests_cas.rs`
//!
//! ## Does not own
//! - The `durable_requests` DDL text (`sql/003_local_compliance_slots.sql`,
//!   loaded through `migrate`)
//! - The request vocabulary and its decoding: `kind`, `state`, `scope`, and
//!   `record` are the consumer's canonical serializations, stored verbatim
//! - The request state machine, restart reconciliation, and any auto-completion
//!
//! ## Boundary
//!
//! Changes to which columns the store writes or reads should normally require
//! changes here. Changes to how a request's state moves should not require
//! changes here.
//!
//! Keep this module focused on the durable request persistence contract.

use crate::durable_requests_converge::{converge_pg, converge_sqlite};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_required::required;
use crate::sqlite::SqliteStore;
use clio_types::{AmError, ErrorCode};
use rusqlite::OptionalExtension;

#[path = "durable_requests_cas.rs"]
mod durable_requests_cas;

/// One durable request row, as saved and read back.
///
/// clio-store holds the record without decoding it: the consumer serializes
/// the request into `record` (and its scope into `scope`) in one canonical
/// form, and the store persists and compares those values verbatim. `kind`,
/// `state`, and `deadline` are normalized columns for query and restart use.
/// The two times are columns only, so `record` keeps the shape a released
/// binary reads and writes back. Every other field the consumer needs — per-path state with its saved
/// attempt and action ids, actions, peers, exception — lives inside `record`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableRequestRow {
    /// The durable request id; unique across all stored requests.
    pub request_id: String,
    /// The request kind, fixed when the request is opened.
    pub kind: String,
    /// The current request state, including the final outcome.
    pub state: String,
    /// The canonical scope serialization; fixed when the request is opened.
    pub scope: String,
    /// The operator-supplied deadline, once recorded.
    pub deadline: Option<String>,
    /// The canonical record serialization.
    pub record: String,
    /// When the request was opened; absent for a request of an earlier release.
    pub opened_at: Option<String>,
    /// When the request reached its final outcome; absent until then.
    pub finished_at: Option<String>,
}

/// Persistence contract for durable subject requests.
///
/// Implementations MUST check the stored scope and kind inside the write
/// transaction, so a reused id bound to a different scope or kind is refused
/// without mutating anything, even when two writers race. A restart reads
/// rows back verbatim: nothing is auto-completed or auto-cancelled.
pub trait DurableRequestStore: Send + Sync {
    /// Save one request record.
    ///
    /// The first save for a `request_id` inserts the row. A re-save of the
    /// identical row is a no-op, so a retried write after a restart cannot
    /// double-apply. A re-save with the same scope and kind updates the row;
    /// one with a different scope or kind is refused and changes nothing.
    ///
    /// # Errors
    /// Blank required fields, a reused id bound to a different scope or kind,
    /// or storage failures.
    fn save(&self, row: &DurableRequestRow) -> Result<(), AmError>;

    /// Atomically save only if the stored row still matches `expected`.
    ///
    /// `None` inserts only when the id is absent. `Some` compares every column
    /// before replacing the row. A missing or changed row returns `false`
    /// without mutation. The replacement must keep the expected id, kind, and
    /// scope. Callers must not acknowledge a write that returned `false`.
    ///
    /// # Errors
    /// Invalid fields, changed identity, or storage failures.
    fn compare_and_save(
        &self,
        expected: Option<&DurableRequestRow>,
        row: &DurableRequestRow,
    ) -> Result<bool, AmError>;

    /// The stored row for `request_id`, if any.
    ///
    /// # Errors
    /// Storage failures.
    fn load(&self, request_id: &str) -> Result<Option<DurableRequestRow>, AmError>;

    /// Every stored row, ordered by request id — the restart read.
    ///
    /// # Errors
    /// Storage failures.
    fn load_all(&self) -> Result<Vec<DurableRequestRow>, AmError>;
}

/// Refuse a row that is missing a required field.
fn validate_row(row: &DurableRequestRow) -> Result<(), AmError> {
    for (name, value) in [
        ("request_id", &row.request_id),
        ("kind", &row.kind),
        ("state", &row.state),
        ("scope", &row.scope),
        ("record", &row.record),
    ] {
        if value.trim().is_empty() {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                format!("durable request {name} is required"),
            ));
        }
    }
    if row
        .deadline
        .as_deref()
        .is_some_and(|deadline| deadline.trim().is_empty())
    {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "durable request deadline cannot be blank",
        ));
    }
    Ok(())
}

/// Refuse a re-save that binds a stored id to a different scope or kind.
fn identity_conflict(request_id: &str) -> AmError {
    AmError::new(
        ErrorCode::InvalidArgument,
        format!("durable request `{request_id}` is already stored with a different scope or kind"),
    )
}

/// The row an insert must have left behind; losing it is a storage defect.
fn lost_row() -> AmError {
    AmError::new(
        ErrorCode::Internal,
        "durable request insert left no row behind",
    )
}

const SQLITE_COLUMNS: &str = "request_id, kind, state, scope, deadline, record, \
     opened_at, finished_at FROM durable_requests";

fn sqlite_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DurableRequestRow> {
    Ok(DurableRequestRow {
        request_id: row.get(0)?,
        kind: row.get(1)?,
        state: row.get(2)?,
        scope: row.get(3)?,
        deadline: row.get(4)?,
        record: row.get(5)?,
        opened_at: row.get(6)?,
        finished_at: row.get(7)?,
    })
}

fn sqlite_read(
    conn: &rusqlite::Connection,
    request_id: &str,
) -> Result<Option<DurableRequestRow>, AmError> {
    let sql = format!("SELECT {SQLITE_COLUMNS} WHERE request_id = ?1");
    conn.query_row(&sql, rusqlite::params![request_id], sqlite_row)
        .optional()
        .am("durable request read")
}

impl DurableRequestStore for SqliteStore {
    fn compare_and_save(
        &self,
        expected: Option<&DurableRequestRow>,
        row: &DurableRequestRow,
    ) -> Result<bool, AmError> {
        durable_requests_cas::save_sqlite(self, expected, row)
    }

    fn save(&self, row: &DurableRequestRow) -> Result<(), AmError> {
        validate_row(row)?;
        self.with_conn(|conn| {
            converge_sqlite(conn)?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .am("durable request begin")?;
            tx.execute(
                "INSERT INTO durable_requests
                    (request_id, kind, state, scope, deadline, record, opened_at, finished_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (request_id) DO NOTHING",
                rusqlite::params![
                    row.request_id,
                    row.kind,
                    row.state,
                    row.scope,
                    row.deadline,
                    row.record,
                    row.opened_at,
                    row.finished_at
                ],
            )
            .am("durable request insert")?;
            let stored = sqlite_read(&tx, &row.request_id)?.ok_or_else(lost_row)?;
            if stored != *row {
                if stored.scope != row.scope || stored.kind != row.kind {
                    return Err(identity_conflict(&row.request_id));
                }
                tx.execute(
                    "UPDATE durable_requests
                     SET kind = ?1, state = ?2, deadline = ?3, record = ?4,
                         opened_at = ?5, finished_at = ?6
                     WHERE request_id = ?7",
                    rusqlite::params![
                        row.kind,
                        row.state,
                        row.deadline,
                        row.record,
                        row.opened_at,
                        row.finished_at,
                        row.request_id
                    ],
                )
                .am("durable request update")?;
            }
            tx.commit().am("durable request commit")
        })
    }

    fn load(&self, request_id: &str) -> Result<Option<DurableRequestRow>, AmError> {
        self.with_conn(|conn| {
            converge_sqlite(conn)?;
            sqlite_read(conn, request_id)
        })
    }

    fn load_all(&self) -> Result<Vec<DurableRequestRow>, AmError> {
        self.with_conn(|conn| {
            converge_sqlite(conn)?;
            let sql = format!("SELECT {SQLITE_COLUMNS} ORDER BY request_id");
            let mut stmt = conn.prepare(&sql).am("durable request list prepare")?;
            let rows = stmt
                .query_map([], sqlite_row)
                .am("durable request list rows")?;
            rows.collect::<Result<Vec<_>, _>>()
                .am("durable request list rows")
        })
    }
}

impl DurableRequestStore for PostgresStore {
    fn compare_and_save(
        &self,
        expected: Option<&DurableRequestRow>,
        row: &DurableRequestRow,
    ) -> Result<bool, AmError> {
        durable_requests_cas::save_pg(self, expected, row)
    }

    fn save(&self, row: &DurableRequestRow) -> Result<(), AmError> {
        validate_row(row)?;
        self.with_client(|client| {
            converge_pg(client)?;
            let mut tx = client.transaction().am("durable request begin")?;
            tx.execute(
                "INSERT INTO durable_requests
                    (request_id, kind, state, scope, deadline, record, opened_at, finished_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                 ON CONFLICT (request_id) DO NOTHING",
                &[
                    &row.request_id,
                    &row.kind,
                    &row.state,
                    &row.scope,
                    &row.deadline,
                    &row.record,
                    &row.opened_at,
                    &row.finished_at,
                ],
            )
            .am("durable request insert")?;
            let stored = tx
                .query_opt(
                    "SELECT request_id, kind, state, scope, deadline, record,
                         opened_at, finished_at
                     FROM durable_requests WHERE request_id = $1",
                    &[&row.request_id],
                )
                .am("durable request read")?
                .map(|row| pg_row(&row))
                .transpose()?
                .ok_or_else(lost_row)?;
            if stored != *row {
                if stored.scope != row.scope || stored.kind != row.kind {
                    return Err(identity_conflict(&row.request_id));
                }
                tx.execute(
                    "UPDATE durable_requests
                     SET kind = $1, state = $2, deadline = $3, record = $4,
                         opened_at = $5, finished_at = $6
                     WHERE request_id = $7",
                    &[
                        &row.kind,
                        &row.state,
                        &row.deadline,
                        &row.record,
                        &row.opened_at,
                        &row.finished_at,
                        &row.request_id,
                    ],
                )
                .am("durable request update")?;
            }
            tx.commit().am("durable request commit")
        })
    }

    fn load(&self, request_id: &str) -> Result<Option<DurableRequestRow>, AmError> {
        self.with_client(|client| {
            converge_pg(client)?;
            client
                .query_opt(
                    "SELECT request_id, kind, state, scope, deadline, record,
                         opened_at, finished_at
                     FROM durable_requests WHERE request_id = $1",
                    &[&request_id],
                )
                .am("durable request read")?
                .map(|row| pg_row(&row))
                .transpose()
        })
    }

    fn load_all(&self) -> Result<Vec<DurableRequestRow>, AmError> {
        self.with_client(|client| {
            converge_pg(client)?;
            let rows = client
                .query(
                    "SELECT request_id, kind, state, scope, deadline, record,
                         opened_at, finished_at
                     FROM durable_requests ORDER BY request_id",
                    &[],
                )
                .am("durable request list rows")?;
            rows.iter().map(pg_row).collect()
        })
    }
}

fn pg_row(row: &postgres::Row) -> Result<DurableRequestRow, AmError> {
    const TABLE: &str = "durable_requests";
    Ok(DurableRequestRow {
        request_id: required(row, 0, TABLE)?,
        kind: required(row, 1, TABLE)?,
        state: required(row, 2, TABLE)?,
        scope: required(row, 3, TABLE)?,
        deadline: row.get(4),
        record: required(row, 5, TABLE)?,
        opened_at: row.get(6),
        finished_at: row.get(7),
    })
}

#[cfg(test)]
#[path = "durable_requests_tests.rs"]
mod durable_requests_tests;

#[cfg(test)]
#[path = "durable_requests_pg_tests.rs"]
mod durable_requests_pg_tests;
