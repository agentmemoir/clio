// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for keeping what an erasure cleared out of the stored
//! MemTree, whose rows hold text built from the items of a bank.
//!
//! A process keeps its own tree in memory, and a row does not tell which items its
//! summary was built from. So every erasure raises a count of its bank, a tree
//! remembers the count its text was last checked against, and the store takes a row
//! only from a tree that has seen every erasure.
//!
//! ## Owns
//! - The count of erasures of a bank, and the read of the erased items of a tree
//! - The node write that compares the count, for SQLite and Postgres
//! - The clearing of the stored MemTree of a bank by an erasure
//! - The pass an open runs once over the summaries an earlier release stored
//!
//! ## Does not own
//! - The row SQL (`sqlite_memtree`, `postgres_memtree`)
//! - Dropping the erased items from a tree in memory (the MemTree engine)
//!
//! ## Boundary
//!
//! Changes to when a MemTree row may be stored should normally require changes here.
//!
//! Keep this module focused on MemTree rows and erasures.

use crate::distilled_source_guard::{lock_unit_writes, share_unit_writes};
use crate::memtree_model::MemTreeNodeRecord;
use crate::migrate::{IntoAmError, now_iso};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::subject_slot::begin_subject_write;
use clio_types::AmError;
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeSet;

/// What a tree in memory has to know of the erasures of its bank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemTreeErasures {
    /// How many erasures the bank records. A tree passes it to
    /// [`crate::Store::upsert_memtree_node`].
    pub count: i64,
    /// The items asked for whose content an erasure cleared.
    pub erased_items: Vec<String>,
}

/// The erasures of a bank, for a tree that holds text of its items in memory.
pub trait MemTreeErasureStore {
    /// The count of erasures of `bank_id`, and which of `item_ids` are erased. An
    /// item without a row is not. The count is never newer than the items.
    ///
    /// # Errors
    /// Storage failures.
    fn memtree_erasures(
        &self,
        bank_id: &str,
        item_ids: &[String],
    ) -> Result<MemTreeErasures, AmError>;
}

/// The count of the bank whose key is `$1`.
const COUNT: &str = "SELECT CAST(value AS BIGINT) FROM schema_settings WHERE key = $1";

/// Raise the count of the bank whose key is `$1`.
const RAISE: &str = "INSERT INTO schema_settings (key, value, created_at)
    VALUES ($1, '1', '1970-01-01T00:00:00Z')
    ON CONFLICT (key) DO UPDATE SET
      value = CAST(CAST(schema_settings.value AS BIGINT) + 1 AS TEXT)";

/// Clear every summary of the bank `$1`: any of them can hold text of any item.
const CLEAR_SUMMARIES: &str = "UPDATE memtree_nodes
    SET dirty = 1, summary_gist = NULL, generation = generation + 1
    WHERE bank_id = $1 AND item_id IS NULL AND summary_gist IS NOT NULL";

/// The banks that store a summary.
const SUMMARY_BANKS: &str = "SELECT DISTINCT bank_id FROM memtree_nodes
    WHERE item_id IS NULL AND summary_gist IS NOT NULL";

/// The setting that says the summaries of earlier releases are cleared. A backup
/// of an earlier release has no such row, so the first open after its restore
/// clears the restored ones.
const EARLIER_CLEARED: &str = "earlier_memtree_summaries_cleared";

/// Write the setting `$1` at the time `$2`, unless it is there.
const MARK_CLEARED: &str = "INSERT INTO schema_settings (key, value, created_at, updated_at)
    VALUES ($1, '1', $2, $2) ON CONFLICT (key) DO NOTHING";

fn count_key(bank_id: &str) -> String {
    format!("memtree_erasures:{bank_id}")
}

/// The items of the bank `$1` that `among` selects and an erasure cleared: the key of
/// the subject is destroyed, or the content is purged. The key row of the bank and
/// subject decides before the shared one.
fn erased_items(among: &str) -> String {
    format!(
        "SELECT i.id FROM items i
         LEFT JOIN subject_bank_keys own
           ON own.bank_id = i.bank_id AND own.subject_id = i.subject_id
         LEFT JOIN subject_keys shared ON shared.subject_id = i.subject_id
         WHERE i.bank_id = $1 AND i.id {among}
           AND (COALESCE(i.content_ciphertext, '') = ''
             OR CASE WHEN own.subject_id IS NULL THEN shared.shredded_at
                     ELSE own.shredded_at END IS NOT NULL)"
    )
}

fn count_sqlite(conn: &rusqlite::Connection, bank_id: &str) -> Result<i64, AmError> {
    let count = conn
        .query_row(COUNT, [count_key(bank_id)], |row| row.get(0))
        .optional()
        .am("memtree erasure count")?;
    Ok(count.unwrap_or(0))
}

fn count_postgres(
    client: &mut impl postgres::GenericClient,
    bank_id: &str,
) -> Result<i64, AmError> {
    let row = client
        .query_opt(COUNT, &[&count_key(bank_id)])
        .am("memtree erasure count")?;
    Ok(row.map_or(0, |row| row.get(0)))
}

impl MemTreeErasureStore for SqliteStore {
    fn memtree_erasures(
        &self,
        bank_id: &str,
        item_ids: &[String],
    ) -> Result<MemTreeErasures, AmError> {
        let ids = serde_json::to_string(item_ids).expect("item ids serialize");
        self.with_conn(|conn| {
            let count = count_sqlite(conn, bank_id)?;
            let erased_items = conn
                .prepare(&erased_items("IN (SELECT value FROM json_each($2))"))
                .am("memtree erased items prepare")?
                .query_map([bank_id, &ids], |row| row.get(0))
                .am("memtree erased items")?
                .collect::<Result<_, _>>()
                .am("memtree erased item")?;
            Ok(MemTreeErasures {
                count,
                erased_items,
            })
        })
    }
}

impl MemTreeErasureStore for PostgresStore {
    fn memtree_erasures(
        &self,
        bank_id: &str,
        item_ids: &[String],
    ) -> Result<MemTreeErasures, AmError> {
        self.with_client(|client| {
            let count = count_postgres(client, bank_id)?;
            let rows = client
                .query(&erased_items("= ANY($2)"), &[&bank_id, &item_ids])
                .am("memtree erased items")?;
            Ok(MemTreeErasures {
                count,
                erased_items: rows.iter().map(|row| row.get(0)).collect(),
            })
        })
    }
}

/// Store `node`, unless its bank records another count of erasures than `seen`.
/// Returns whether the node was stored.
///
/// # Errors
/// Validation or storage failures.
pub(crate) fn upsert_sqlite(
    conn: &mut rusqlite::Connection,
    node: &MemTreeNodeRecord,
    seen: i64,
) -> Result<bool, AmError> {
    // The write lock is held from the start, so no erasure comes between.
    let tx = begin_subject_write(conn, "memtree upsert begin")?;
    if count_sqlite(&tx, &node.bank_id)? != seen {
        return Ok(false);
    }
    crate::sqlite_memtree::upsert(&tx, node)?;
    tx.commit().am("memtree upsert commit")?;
    Ok(true)
}

/// The Postgres twin of [`upsert_sqlite`].
///
/// # Errors
/// Validation or storage failures.
pub(crate) fn upsert_postgres(
    client: &mut impl postgres::GenericClient,
    node: &MemTreeNodeRecord,
    seen: i64,
) -> Result<bool, AmError> {
    let mut tx = client.transaction().am("memtree upsert begin")?;
    share_unit_writes(&mut tx, &node.bank_id)?;
    if count_postgres(&mut tx, &node.bank_id)? != seen {
        return Ok(false);
    }
    crate::postgres_memtree::upsert(&mut tx, node)?;
    tx.commit().am("memtree upsert commit")?;
    Ok(true)
}

/// Record an erasure of `bank_id`, delete the leaves of `item_ids`, and clear every
/// summary of the bank. Returns the rows deleted and cleared.
///
/// # Errors
/// Storage failures.
pub(crate) fn purge_sqlite<'a>(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    item_ids: impl Iterator<Item = &'a String>,
) -> Result<usize, AmError> {
    tx.execute(RAISE, [count_key(bank_id)])
        .am("erase memtree count")?;
    let mut purged = 0;
    for item_id in item_ids {
        purged += tx
            .execute(
                "DELETE FROM memtree_nodes WHERE bank_id = ?1 AND item_id = ?2",
                params![bank_id, item_id],
            )
            .am("erase memtree leaves")?;
    }
    purged += tx
        .execute(CLEAR_SUMMARIES, [bank_id])
        .am("erase memtree summaries")?;
    Ok(purged)
}

/// The Postgres twin of [`purge_sqlite`]. The erasure holds the lock that
/// [`upsert_postgres`] shares.
///
/// # Errors
/// Storage failures.
pub(crate) fn purge_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_ids: &[&String],
) -> Result<usize, AmError> {
    tx.execute(RAISE, &[&count_key(bank_id)])
        .am("erase memtree count")?;
    let leaves = tx
        .execute(
            "DELETE FROM memtree_nodes WHERE bank_id = $1 AND item_id = ANY($2)",
            &[&bank_id, &item_ids],
        )
        .am("erase memtree leaves")?;
    let summaries = tx
        .execute(CLEAR_SUMMARIES, &[&bank_id])
        .am("erase memtree summaries")?;
    Ok(usize::try_from(leaves + summaries).unwrap_or(usize::MAX))
}

/// Clear every summary an earlier release stored, once for each database, the way
/// an erasure clears those of its bank. The nodes are left dirty, to be rebuilt.
///
/// # Errors
/// Storage failures.
pub(crate) fn clear_earlier_sqlite(tx: &rusqlite::Transaction<'_>) -> Result<(), AmError> {
    let first = tx
        .execute(MARK_CLEARED, [EARLIER_CLEARED, &now_iso()])
        .am("earlier memtree summaries setting")?;
    if first == 0 {
        return Ok(());
    }
    let banks: Vec<String> = tx
        .prepare(SUMMARY_BANKS)
        .and_then(|mut rows| rows.query_map([], |row| row.get(0))?.collect())
        .am("earlier memtree summaries banks")?;
    for bank in &banks {
        purge_sqlite(tx, bank, std::iter::empty())?;
    }
    Ok(())
}

/// The Postgres twin of [`clear_earlier_sqlite`]. Each bank commits alone, so the
/// pass holds one bank lock at a time. The setting comes last: a pass that stops
/// between two banks starts again at the next open.
///
/// # Errors
/// Storage failures.
pub(crate) fn clear_earlier_postgres(client: &mut postgres::Client) -> Result<(), AmError> {
    let done = client
        .query_opt(
            "SELECT 1 FROM schema_settings WHERE key = $1",
            &[&EARLIER_CLEARED],
        )
        .am("earlier memtree summaries setting read")?;
    if done.is_some() {
        return Ok(());
    }
    let banks = client
        .query(SUMMARY_BANKS, &[])
        .am("earlier memtree summaries banks")?;
    for row in &banks {
        let bank: &str = row.get(0);
        let mut tx = client.transaction().am("earlier memtree summaries begin")?;
        lock_unit_writes(&mut tx, &BTreeSet::from([bank]))?;
        purge_postgres(&mut tx, bank, &[])?;
        tx.commit().am("earlier memtree summaries commit")?;
    }
    client
        .execute(MARK_CLEARED, &[&EARLIER_CLEARED, &now_iso()])
        .am("earlier memtree summaries setting")?;
    Ok(())
}

#[cfg(test)]
#[path = "memtree_erasures_tests.rs"]
mod memtree_erasures_tests;
