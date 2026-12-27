// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading a Postgres column that a row type
//! cannot take as absent.
//!
//! ## Owns
//! - The corrupt-configuration error a stored NULL in such a column returns
//!
//! ## Does not own
//! - The columns a row type holds as optional, or the queries that read them
//!
//! ## Boundary
//!
//! Changes to how a stored NULL in a required column is reported should
//! normally require changes here. Changes to a query or a row type should not
//! require changes here.
//!
//! Keep this module focused on that one read.

use crate::migrate::IntoAmError;
use clio_types::{AmError, ErrorCode};
use postgres::types::FromSql;

/// The value of column `index` of a `table` row. A stored NULL is reported,
/// where `Row::get` would panic and poison the store's connection lock.
pub(crate) fn required<'a, T: FromSql<'a>>(
    row: &'a postgres::Row,
    index: usize,
    table: &str,
) -> Result<T, AmError> {
    let value: Option<T> = row.try_get(index).am("postgres required column")?;
    value.ok_or_else(|| {
        let column = row.columns()[index].name();
        AmError::new(
            ErrorCode::ConfigCorrupt,
            format!("stored `{table}.{column}` is NULL; repair the stored row"),
        )
    })
}

#[cfg(test)]
#[path = "postgres_required_tests.rs"]
mod postgres_required_tests;
