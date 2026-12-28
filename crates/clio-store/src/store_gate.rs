// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module refuses the writes of a release from before the per-bank keys.
//! Such a release reads the shared key alone, so it would seal or erase under
//! the wrong one.
//!
//! ## Owns
//! - The mark a connection of this release carries
//! - The triggers that refuse a row from a connection without the mark
//!
//! ## Does not own
//! - The format of the key store (`local_kms_schema`)
//! - The list of the bank-scoped tables (`bank_registration`)
//!
//! ## Boundary
//!
//! A change to which rows an older release may write should normally require
//! changes here.
//!
//! The gate looks at the connection and not at the row, so it holds for every
//! statement on a gated table, an update in place included.

use crate::bank_registration::BANK_SCOPED_TABLES;
use crate::migrate::IntoAmError;
use clio_types::AmError;
use postgres::Client;
use rusqlite::Connection;
use rusqlite::functions::FunctionFlags;
use std::fmt::Write as _;

/// The refusal. On SQLite it is also the name of a function that a connection
/// of this release registers: the triggers call it, and `SQLite` names the
/// missing function in the error of every other connection.
pub const REFUSAL: &str = "a newer Clio release wrote this store; upgrade this Clio to use it";

/// The tables with subject data and without a `bank_id` column.
const OTHER_TABLES: [&str; 2] = ["subject_keys", "belief_confidence_entries"];

/// The tables an older release may not insert into or update.
pub(crate) fn tables() -> impl Iterator<Item = &'static str> {
    BANK_SCOPED_TABLES.iter().copied().chain(OTHER_TABLES)
}

/// The name of the Postgres trigger on `table`.
pub(crate) fn trigger_name(table: &str) -> String {
    format!("clio_store_gate_{table}")
}

/// Mark a connection as one of this release.
///
/// # Errors
/// `SQLite` refuses the function.
pub fn mark_sqlite(conn: &Connection) -> Result<(), AmError> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS;
    conn.create_scalar_function(REFUSAL, 0, flags, |_| Ok(rusqlite::types::Null))
        .am("sqlite store gate mark")
}

/// Mark a connection as one of this release.
pub(crate) fn mark_postgres(client: &mut Client) -> Result<(), AmError> {
    client
        .batch_execute("SET clio.store_format = '3'")
        .am("postgres store gate mark")
}

pub(crate) fn install_sqlite(conn: &Connection) -> Result<(), AmError> {
    let mut sql = String::new();
    for table in tables() {
        for event in ["INSERT", "UPDATE"] {
            let _ = write!(
                sql,
                "CREATE TRIGGER IF NOT EXISTS clio_store_gate_{event}_{table}
                 BEFORE {event} ON {table}
                 BEGIN
                   SELECT \"{REFUSAL}\"();
                 END;\n"
            );
        }
    }
    conn.execute_batch(&sql).am("sqlite store gate triggers")
}

pub(crate) fn install_postgres(client: &mut Client) -> Result<(), AmError> {
    let mut sql = format!(
        "CREATE OR REPLACE FUNCTION clio_store_gate()
         RETURNS trigger
         LANGUAGE plpgsql
         AS $$
         BEGIN
           RAISE EXCEPTION '{REFUSAL}';
         END;
         $$;\n"
    );
    for table in tables() {
        let trigger = trigger_name(table);
        let _ = write!(
            sql,
            "DROP TRIGGER IF EXISTS {trigger} ON {table};
             CREATE TRIGGER {trigger}
             BEFORE INSERT OR UPDATE ON {table}
             FOR EACH ROW
             WHEN (current_setting('clio.store_format', true) IS DISTINCT FROM '3')
             EXECUTE FUNCTION clio_store_gate();\n"
        );
    }
    client
        .batch_execute(&sql)
        .am("postgres store gate triggers")
}

#[cfg(test)]
#[path = "store_gate_tests.rs"]
mod tests;
