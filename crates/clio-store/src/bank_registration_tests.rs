// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that trigger coverage matches the legacy bank backfill and
//! the tables of the schema.
//!
//! ## Owns
//! - The trigger-table/backfill-list contract
//! - The trigger-table/schema contract
//!
//! ## Does not own
//! - Backend trigger behavior, covered by store and MCP tests
//!
//! ## Boundary
//!
//! Tests here break when a bank-scoped table is missing from either list.

use super::BANK_SCOPED_TABLES;
use crate::migrate::{IntoAmError, SQL_CORE};

#[test]
fn every_bank_trigger_table_is_in_the_legacy_backfill() {
    for table in BANK_SCOPED_TABLES {
        assert!(
            SQL_CORE.contains(&format!("SELECT bank_id FROM {table}")),
            "legacy bank backfill omits {table}"
        );
    }
}

#[test]
fn every_table_with_a_bank_id_is_a_bank_trigger_table() {
    let kms = std::sync::Arc::new(crate::dek::LocalDevKms::new());
    let store = crate::sqlite::SqliteStore::open_in_memory(kms).expect("open");
    let unlisted: Vec<String> = store
        .with_conn(|conn| crate::sqlite_snapshot::user_tables(conn))
        .expect("read the tables")
        .into_iter()
        .filter(|table| !BANK_SCOPED_TABLES.contains(&table.as_str()))
        // The search indexes are virtual tables, which take no trigger. Their
        // rows copy the bank of an item.
        .filter(|table| !["item_embeddings", "items_fts"].contains(&table.as_str()))
        .filter(|table| {
            store
                .with_conn(|conn| {
                    conn.column_exists(None, table.as_str(), "bank_id")
                        .am("read columns")
                })
                .expect("read the columns")
        })
        .collect();
    assert_eq!(unlisted, Vec::<String>::new());
}
