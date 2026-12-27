// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the statement the window compiler emits.
//!
//! ## Owns
//! - SQL text and parameter order for both placeholder styles
//!
//! ## Does not own
//! - Which rows the statement returns (the backend window tests)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::compile_window;
use clio_types::TimeAxis;

const START: &str = "2024-03-01T00:00:00Z";
const END: &str = "2024-04-01T00:00:00Z";
const AS_OF: &str = "2024-03-15T00:00:00Z";

#[test]
fn compiler_emits_expected_sql_for_both_placeholders() {
    let compiled =
        compile_window("bank-a", TimeAxis::Valid, START, END, 7, None, '?').expect("compile");
    assert_eq!(
        compiled.sql,
        "SELECT id FROM items WHERE bank_id = ?1 AND items.discarded_at IS NULL AND \
         items.archived_at IS NULL AND items.tx_until IS NULL AND valid_from < ?2 AND \
         (valid_until IS NULL OR valid_until > ?3) ORDER BY valid_from DESC, id ASC LIMIT ?4"
    );
    assert_eq!(compiled.params, ["bank-a", END, START]);

    let compiled =
        compile_window("bank-a", TimeAxis::Transaction, START, END, 7, None, '$').expect("compile");
    assert_eq!(
        compiled.sql,
        "SELECT id FROM items WHERE bank_id = $1 AND items.discarded_at IS NULL AND \
         items.archived_at IS NULL AND items.tx_until IS NULL AND tx_from < $2 AND \
         (tx_until IS NULL OR tx_until > $3) ORDER BY tx_from DESC, id ASC LIMIT $4"
    );
    assert_eq!(compiled.params, ["bank-a", END, START]);
}

/// The instant replaces the current-belief clause and moves the limit on.
#[test]
fn compiler_binds_as_of_before_the_limit() {
    let compiled = compile_window("bank-a", TimeAxis::Valid, START, END, 7, Some(AS_OF), '?')
        .expect("compile");
    assert_eq!(
        compiled.sql,
        "SELECT id FROM items WHERE bank_id = ?1 AND items.discarded_at IS NULL AND \
         items.archived_at IS NULL AND items.valid_from <= ?4 AND (items.valid_until IS NULL \
         OR ?4 < items.valid_until) AND valid_from < ?2 AND (valid_until IS NULL OR \
         valid_until > ?3) ORDER BY valid_from DESC, id ASC LIMIT ?5"
    );
    assert_eq!(compiled.params, ["bank-a", END, START, AS_OF]);

    let compiled = compile_window(
        "bank-a",
        TimeAxis::Transaction,
        START,
        END,
        7,
        Some(AS_OF),
        '$',
    )
    .expect("compile");
    assert!(
        compiled.sql.contains(
            "items.tx_from <= $4::text COLLATE \"C\" AND (items.tx_until IS NULL OR \
             $4::text COLLATE \"C\" < items.tx_until)"
        ),
        "{}",
        compiled.sql
    );
    assert!(compiled.sql.ends_with("LIMIT $5"), "{}", compiled.sql);
}
