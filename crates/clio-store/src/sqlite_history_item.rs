// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite read of one correction chain.
//!
//! ## Owns
//! - The chain-pointer and member-row queries, and the erased check of a member
//!
//! ## Does not own
//! - The chain walk and the version shape (see `history_item`)
//! - The `HistoryStore` delegation (see `sqlite_history_read`)
//!
//! ## Boundary
//!
//! Changes to this SQL should normally require changes here. Changes to what
//! a chain is should not.
//!
//! Keep this module focused on the SQLite chain read.

use crate::history_item::{ItemLink, ItemVersion, VersionRow, chain_ids, versions};
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_is_shredded_sqlite;
use clio_types::AmError;
use rusqlite::{Connection, OptionalExtension, params};

impl SqliteStore {
    pub(crate) fn item_versions_impl(
        &self,
        bank_id: &str,
        item_id: &str,
    ) -> Result<Vec<ItemVersion>, AmError> {
        let (rows, links) = self.with_conn(|conn| {
            if member(conn, bank_id, item_id)?.is_none() {
                return Ok((Vec::new(), Vec::new()));
            }
            let links = links(conn, bank_id)?;
            let mut rows = Vec::new();
            for id in chain_ids(item_id, &links) {
                rows.extend(member(conn, bank_id, &id)?);
            }
            Ok((rows, links))
        })?;
        versions(self.kms().as_ref(), rows, &links)
    }
}

/// Every row of the bank that points at another one.
fn links(conn: &Connection, bank_id: &str) -> Result<Vec<ItemLink>, AmError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, corrects_item_id, superseded_by_id FROM items
             WHERE bank_id = ?1
               AND (corrects_item_id IS NOT NULL OR superseded_by_id IS NOT NULL)",
        )
        .am("item chain links prepare")?;
    let rows = stmt
        .query_map(params![bank_id], |r| {
            Ok(ItemLink {
                id: r.get(0)?,
                corrects: r.get(1)?,
                superseded_by: r.get(2)?,
            })
        })
        .am("item chain links query")?;
    rows.collect::<Result<Vec<_>, _>>()
        .am("item chain links row")
}

/// The row of `item_id` in the bank, without content once it is erased.
fn member(conn: &Connection, bank_id: &str, item_id: &str) -> Result<Option<VersionRow>, AmError> {
    let row = conn
        .query_row(
            "SELECT subject_id, content_ciphertext, valid_from, valid_until, tx_from, tx_until,
                    discarded_at IS NOT NULL
             FROM items WHERE id = ?1 AND bank_id = ?2",
            params![item_id, bank_id],
            |r| {
                let subject: Option<String> = r.get(0)?;
                Ok((
                    subject,
                    VersionRow {
                        id: item_id.to_owned(),
                        content: r.get(1)?,
                        valid_from: r.get(2)?,
                        valid_until: r.get(3)?,
                        tx_from: r.get(4)?,
                        tx_until: r.get(5)?,
                        discarded: r.get(6)?,
                    },
                ))
            },
        )
        .optional()
        .am("item chain member")?;
    let Some((subject, mut row)) = row else {
        return Ok(None);
    };
    if let Some(subject) = subject
        && subject_is_shredded_sqlite(conn, bank_id, &subject)?
    {
        row.content = None;
    }
    Ok(Some(row))
}

#[cfg(test)]
#[path = "sqlite_history_item_tests.rs"]
pub(crate) mod sqlite_history_item_tests;
