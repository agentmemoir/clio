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
//! - The items that get none: discarded ones, and ones a later revision closed
//!   that were built from a discarded item
//!
//! ## Does not own
//! - What one item is built from another (`distilled_referrers`)
//! - Which items are erased (`memtree_erasures`)
//! - Refusing to store a leaf whose item was discarded after the search: a discard
//!   raises the count the commit compares (`sqlite_discard`, `postgres_discard`)
//!
//! ## Boundary
//!
//! A new reason for an item to get no leaf should normally require changes here.
//!
//! Keep this module focused on the items a missing leaf may stand for.

use crate::distilled_referrer_rows::{distilled_referrers_postgres, distilled_referrers_sqlite};
use crate::memtree_erasures::erased_items;
use crate::migrate::IntoAmError;
use clio_types::AmError;

/// The discarded items of the bank `$1`.
const DISCARDED: &str = "SELECT id FROM items WHERE bank_id = $1 AND discarded_at IS NOT NULL";

/// The items of the bank `$1` after the id `$2` that no stored node names, in id
/// order and at most `$4`, and whether each is closed. An erased item, a discarded
/// one and a closed one that `excluded` names (`$3`) are not among them. `SQLite`
/// numbers parameters by where they first appear, so the text keeps that order.
fn unplaced(excluded: &str) -> String {
    format!(
        "SELECT o.id, o.tx_until IS NOT NULL FROM items o
         WHERE o.bank_id = $1 AND o.id > $2 AND o.discarded_at IS NULL
           AND NOT (o.tx_until IS NOT NULL AND o.id {excluded})
           AND NOT EXISTS (
             SELECT 1 FROM memtree_nodes n WHERE n.item_id = o.id AND n.bank_id = $1)
           AND NOT EXISTS ({})
         ORDER BY o.id LIMIT $4",
        erased_items("= o.id")
    )
}

/// The items built from a discarded item of `bank_id`, by the rule an erasure
/// follows.
fn quoting_discarded_sqlite(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
) -> Result<Vec<String>, AmError> {
    let discarded: Vec<String> = tx
        .prepare(DISCARDED)
        .am("memtree discarded items prepare")?
        .query_map([bank_id], |row| row.get(0))
        .am("memtree discarded items")?
        .collect::<Result<_, _>>()
        .am("memtree discarded item")?;
    if discarded.is_empty() {
        return Ok(discarded);
    }
    distilled_referrers_sqlite(tx, bank_id, &discarded)
}

/// The Postgres twin of [`quoting_discarded_sqlite`].
fn quoting_discarded_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
) -> Result<Vec<String>, AmError> {
    let rows = tx
        .query(DISCARDED, &[&bank_id])
        .am("memtree discarded items")?;
    let discarded: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
    if discarded.is_empty() {
        return Ok(discarded);
    }
    distilled_referrers_postgres(tx, bank_id, &discarded)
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
    let page = |excluded: &[String]| -> Result<Vec<(String, bool)>, AmError> {
        let excluded = serde_json::to_string(excluded).expect("item ids serialize");
        tx.prepare(&unplaced("IN (SELECT value FROM json_each($3))"))
            .am("memtree unplaced items prepare")?
            .query_map(rusqlite::params![bank_id, after, excluded, limit], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .am("memtree unplaced items")?
            .collect::<Result<_, _>>()
            .am("memtree unplaced item")
    };
    let mut items = page(&[])?;
    // What quotes a discarded item is looked up only when the page holds a closed one.
    if items.iter().any(|(_, closed)| *closed) {
        items = page(&quoting_discarded_sqlite(&tx, bank_id)?)?;
    }
    Ok(items.into_iter().map(|(id, _)| id).collect())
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
    let sql = unplaced("= ANY($3)");
    let mut excluded: Vec<String> = Vec::new();
    let mut items = tx
        .query(&sql, &[&bank_id, &after, &excluded, &limit])
        .am("memtree unplaced items")?;
    if items.iter().any(|row| row.get::<_, bool>(1)) {
        excluded = quoting_discarded_postgres(&mut tx, bank_id)?;
        items = tx
            .query(&sql, &[&bank_id, &after, &excluded, &limit])
            .am("memtree unplaced items")?;
    }
    Ok(items.iter().map(|row| row.get(0)).collect())
}

#[cfg(test)]
#[path = "memtree_unplaced_tests.rs"]
mod memtree_unplaced_tests;
