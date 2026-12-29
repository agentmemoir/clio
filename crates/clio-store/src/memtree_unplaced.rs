// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for which stored items may get a leaf the tree of
//! their bank lacks.
//!
//! ## Owns
//! - The items a search for missing leaves names
//! - The items that get none: discarded ones, ones that hold text of a discarded
//!   item, and closed ones that were built from one
//!
//! ## Does not own
//! - Which items hold text of a discarded one (`memtree_discarded`)
//! - Which items are erased (`memtree_erasures`)
//! - Refusing to store a leaf whose item was discarded after the search: a discard
//!   raises the count the commit compares (`sqlite_discard`, `postgres_discard`)
//!
//! ## Boundary
//!
//! A new reason for an item to get no leaf should normally require changes here.
//!
//! Keep this module focused on the items a missing leaf may stand for.

use crate::memtree_erasures::erased_items;
use crate::memtree_erasures::memtree_discarded::{
    BuiltFromDiscarded, built_among_postgres, built_among_sqlite,
};
use crate::migrate::IntoAmError;
use clio_types::AmError;

/// The items of the bank `$1` after the id `$2` that no stored node names, in id
/// order and at most `$5`. An erased item, a discarded one, one that `quoting`
/// names (`$3`) and a closed one that `built` names (`$4`) are not among them.
/// `SQLite` numbers parameters by where they first appear, so the text keeps that
/// order.
fn unplaced(quoting: &str, built: &str) -> String {
    format!(
        "SELECT o.id FROM items o
         WHERE o.bank_id = $1 AND o.id > $2 AND o.discarded_at IS NULL
           AND NOT (o.id {quoting})
           AND NOT (o.tx_until IS NOT NULL AND o.id {built})
           AND NOT EXISTS (
             SELECT 1 FROM memtree_nodes n WHERE n.item_id = o.id AND n.bank_id = $1)
           AND NOT EXISTS ({})
         ORDER BY o.id LIMIT $5",
        erased_items("= o.id")
    )
}

/// The next items of `bank_id` after `after` that may get a missing leaf.
///
/// # Errors
/// Storage failures.
pub(crate) fn unplaced_sqlite(
    conn: &mut rusqlite::Connection,
    bank_id: &str,
    after: &str,
    limit: usize,
) -> Result<Vec<String>, AmError> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let tx = conn.transaction().am("memtree unplaced begin")?;
    let sql = unplaced(
        "IN (SELECT value FROM json_each($3))",
        "IN (SELECT value FROM json_each($4))",
    );
    let page = |without: &BuiltFromDiscarded| -> Result<Vec<String>, AmError> {
        let list = |ids: &[String]| serde_json::to_string(ids).expect("item ids serialize");
        let (quoting, all) = (list(&without.quoting), list(&without.all));
        tx.prepare(&sql)
            .am("memtree unplaced items prepare")?
            .query_map(
                rusqlite::params![bank_id, after, quoting, all, limit],
                |row| row.get(0),
            )
            .am("memtree unplaced items")?
            .collect::<Result<_, _>>()
            .am("memtree unplaced item")
    };
    let items = page(&BuiltFromDiscarded::default())?;
    let built = built_among_sqlite(&tx, bank_id, &items)?;
    if built.all.is_empty() {
        return Ok(items);
    }
    page(&built)
}

/// The Postgres twin of [`unplaced_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn unplaced_postgres(
    client: &mut postgres::Client,
    bank_id: &str,
    after: &str,
    limit: usize,
) -> Result<Vec<String>, AmError> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut tx = client.transaction().am("memtree unplaced begin")?;
    let sql = unplaced("= ANY($3)", "= ANY($4)");
    let page = |tx: &mut postgres::Transaction<'_>,
                without: &BuiltFromDiscarded|
     -> Result<Vec<String>, AmError> {
        let (quoting, all) = (&without.quoting, &without.all);
        let rows = tx
            .query(&sql, &[&bank_id, &after, quoting, all, &limit])
            .am("memtree unplaced items")?;
        Ok(rows.iter().map(|row| row.get(0)).collect())
    };
    let items = page(&mut tx, &BuiltFromDiscarded::default())?;
    let built = built_among_postgres(&mut tx, bank_id, &items)?;
    if built.all.is_empty() {
        return Ok(items);
    }
    page(&mut tx, &built)
}

#[cfg(test)]
#[path = "memtree_unplaced_tests.rs"]
pub(crate) mod memtree_unplaced_tests;
