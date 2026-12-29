// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for keeping what an erasure or a discard removed out
//! of the stored MemTree, whose rows hold text built from the items of a bank.
//!
//! A process keeps its own tree in memory, and a row does not tell which items its
//! summary was built from. So every erasure raises a count of its bank, as every
//! stored change of a tree and every discard does, a tree remembers the count it
//! last matched, and the store takes a row only from a tree that has seen every
//! change.
//!
//! ## Owns
//! - The count of erasures of a bank, and the read of the erased items of a tree
//! - The node write that compares the count, for SQLite and Postgres
//! - The clearing of the stored MemTree of a bank by an erasure or a discard
//! - The pass the first open runs once over the nodes an earlier release stored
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
use crate::memtree_bank::{open_gists, sealed_nodes};
use crate::memtree_model::MemTreeNodeRecord;
use crate::migrate::{IntoAmError, now_iso};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::subject_slot::begin_subject_write;
use clio_types::AmError;
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeSet;

#[path = "memtree_discarded.rs"]
pub(crate) mod memtree_discarded;
use memtree_discarded::removed_items;

/// What a tree in memory has to know of the erasures of its bank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemTreeErasures {
    /// How many changes the bank records: erasures, discards and stored tree
    /// changes. A tree passes it to
    /// [`MemTreeErasureStore::commit_memtree_rows`].
    pub count: i64,
    /// The items asked for that a tree must not hold: an erasure cleared their
    /// content, or they are discarded.
    pub erased_items: Vec<String>,
}

/// The erasures and the stored tree of a bank, for a tree that holds text of its
/// items in memory.
pub trait MemTreeErasureStore {
    /// The count of `bank_id`, and which of `item_ids` are erased or discarded.
    /// An item without a row is neither. The count is never newer than the items.
    ///
    /// # Errors
    /// Storage failures.
    fn memtree_erasures(
        &self,
        bank_id: &str,
        item_ids: &[String],
    ) -> Result<MemTreeErasures, AmError>;

    /// The count of `bank_id`, and every stored node of the bank. The count is
    /// never newer than the nodes.
    ///
    /// # Errors
    /// Storage failures.
    fn memtree_rows(&self, bank_id: &str) -> Result<(i64, Vec<MemTreeNodeRecord>), AmError>;

    /// Up to `limit` items of `bank_id` with an id after `after` that no stored
    /// node names, in id order. An erased item and a discarded one are not among
    /// them, nor a closed one that was built from a discarded item.
    ///
    /// # Errors
    /// Storage failures.
    fn memtree_unplaced(
        &self,
        bank_id: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<String>, AmError>;

    /// Store `nodes`, all of `bank_id`, and raise the count of the bank, unless it
    /// records another count than `seen`. All nodes are stored or none. Returns
    /// whether they were.
    ///
    /// # Errors
    /// Validation or storage failures.
    fn commit_memtree_rows(
        &self,
        bank_id: &str,
        nodes: &[MemTreeNodeRecord],
        seen: i64,
    ) -> Result<bool, AmError>;
}

/// The count of the bank whose key is `$1`.
const COUNT: &str = "SELECT CAST(value AS BIGINT) FROM schema_settings WHERE key = $1";

/// Raise the count of the bank whose key is `$1`.
pub(crate) const RAISE: &str = "INSERT INTO schema_settings (key, value, created_at)
    VALUES ($1, '1', '1970-01-01T00:00:00Z')
    ON CONFLICT (key) DO UPDATE SET
      value = CAST(CAST(schema_settings.value AS BIGINT) + 1 AS TEXT)";

/// Clear every summary of the bank `$1`: any of them can hold text of any item.
const CLEAR_SUMMARIES: &str = "UPDATE memtree_nodes
    SET dirty = 1, summary_gist = NULL, generation = generation + 1
    WHERE bank_id = $1 AND item_id IS NULL AND summary_gist IS NOT NULL";

/// The banks that store a node.
const NODE_BANKS: &str = "SELECT DISTINCT bank_id FROM memtree_nodes";

/// The setting that says whether the nodes of earlier releases are cleared:
/// `pending` or `done`. A backup of an earlier release has no such row, so the
/// first open after its restore clears the restored ones. The number goes up when
/// the nodes must be cleared once more.
const EARLIER_CLEARED: &str = "earlier_memtree_summaries_cleared_2";

/// Write the value `$2` of the setting `$1` at the time `$3`, unless it has one.
pub(crate) const START_CLEARING: &str =
    "INSERT INTO schema_settings (key, value, created_at, updated_at)
    VALUES ($1, $2, $3, $3) ON CONFLICT (key) DO NOTHING";

/// Turn the setting `$1` from pending to done at the time `$2`.
pub(crate) const END_CLEARING: &str = "UPDATE schema_settings SET value = 'done', updated_at = $2
    WHERE key = $1 AND value = 'pending'";

pub(crate) fn count_key(bank_id: &str) -> String {
    format!("memtree_erasures:{bank_id}")
}

/// The items of the bank `$1` that `among` selects and an erasure cleared: the key of
/// the subject is destroyed, or the content is purged. The key row of the bank and
/// subject decides before the shared one.
pub(crate) fn erased_items(among: &str) -> String {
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

/// Delete the leaves of the bank `$1` whose item is erased or has no row.
fn delete_dead_leaves() -> String {
    let erased = erased_items("IN (SELECT item_id FROM memtree_nodes WHERE bank_id = $1)");
    format!(
        "DELETE FROM memtree_nodes WHERE bank_id = $1 AND item_id IS NOT NULL
           AND (item_id IN ({erased}) OR NOT EXISTS (
             SELECT 1 FROM items WHERE items.bank_id = $1 AND items.id = memtree_nodes.item_id))"
    )
}

pub(crate) fn count_sqlite(conn: &rusqlite::Connection, bank_id: &str) -> Result<i64, AmError> {
    let count = conn
        .query_row(COUNT, [count_key(bank_id)], |row| row.get(0))
        .optional()
        .am("memtree erasure count")?;
    Ok(count.unwrap_or(0))
}

pub(crate) fn count_postgres(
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
                .prepare(&removed_items("IN (SELECT value FROM json_each($2))"))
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

    fn memtree_rows(&self, bank_id: &str) -> Result<(i64, Vec<MemTreeNodeRecord>), AmError> {
        let (count, mut nodes) =
            self.with_conn(|conn| crate::memtree_bank::rows_sqlite(conn, bank_id))?;
        open_gists(self.kms().as_ref(), &mut nodes)?;
        Ok((count, nodes))
    }

    fn memtree_unplaced(
        &self,
        bank_id: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<String>, AmError> {
        self.with_conn(|conn| {
            crate::memtree_bank::memtree_unplaced::unplaced_sqlite(conn, bank_id, after, limit)
        })
    }

    fn commit_memtree_rows(
        &self,
        bank_id: &str,
        nodes: &[MemTreeNodeRecord],
        seen: i64,
    ) -> Result<bool, AmError> {
        let nodes = sealed_nodes(self.kms().as_ref(), nodes)?;
        self.with_conn(|conn| crate::memtree_bank::commit_sqlite(conn, bank_id, &nodes, seen))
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
                .query(&removed_items("= ANY($2)"), &[&bank_id, &item_ids])
                .am("memtree erased items")?;
            Ok(MemTreeErasures {
                count,
                erased_items: rows.iter().map(|row| row.get(0)).collect(),
            })
        })
    }

    fn memtree_rows(&self, bank_id: &str) -> Result<(i64, Vec<MemTreeNodeRecord>), AmError> {
        let (count, mut nodes) =
            self.with_client(|client| crate::memtree_bank::rows_postgres(client, bank_id))?;
        open_gists(self.kms().as_ref(), &mut nodes)?;
        Ok((count, nodes))
    }

    fn memtree_unplaced(
        &self,
        bank_id: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<String>, AmError> {
        self.with_client(|client| {
            crate::memtree_bank::memtree_unplaced::unplaced_postgres(client, bank_id, after, limit)
        })
    }

    fn commit_memtree_rows(
        &self,
        bank_id: &str,
        nodes: &[MemTreeNodeRecord],
        seen: i64,
    ) -> Result<bool, AmError> {
        let nodes = sealed_nodes(self.kms().as_ref(), nodes)?;
        self.with_client(|client| {
            crate::memtree_bank::commit_postgres(client, bank_id, &nodes, seen)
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

/// Record an erasure or a discard in `bank_id`, delete the leaves of `item_ids`,
/// and clear every summary of the bank. Returns the rows deleted and cleared.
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

/// Clear the MemTree an earlier release stored, once for each database: every
/// summary, the way an erasure clears those of its bank, and each leaf whose item
/// is erased or has no row.
///
/// A process that holds the tree of a bank builds the cleared summaries again. So
/// does one that starts later, after it reads the stored nodes back.
///
/// # Errors
/// Storage failures.
pub(crate) fn clear_earlier_sqlite(tx: &rusqlite::Transaction<'_>) -> Result<(), AmError> {
    let first = tx
        .execute(START_CLEARING, [EARLIER_CLEARED, "done", &now_iso()])
        .am("earlier memtree setting")?;
    if first == 0 {
        return Ok(());
    }
    let banks: Vec<String> = tx
        .prepare(NODE_BANKS)
        .and_then(|mut rows| rows.query_map([], |row| row.get(0))?.collect())
        .am("earlier memtree banks")?;
    for bank in &banks {
        purge_sqlite(tx, bank, std::iter::empty())?;
        tx.execute(&delete_dead_leaves(), [bank])
            .am("earlier memtree leaves")?;
    }
    Ok(())
}

/// The Postgres twin of [`clear_earlier_sqlite`]. Each bank commits alone, so the
/// pass holds one bank lock at a time. The setting is pending until the last bank is
/// done, so a pass that stops between two banks starts again at the next open. A
/// restore replaces the settings too: when one commits during the pass, no pending
/// row is left to turn to done, and the next open clears the restored nodes.
///
/// # Errors
/// Storage failures.
pub(crate) fn clear_earlier_postgres(client: &mut postgres::Client) -> Result<(), AmError> {
    let done = client
        .query_opt(
            "SELECT 1 FROM schema_settings WHERE key = $1 AND value = 'done'",
            &[&EARLIER_CLEARED],
        )
        .am("earlier memtree setting read")?;
    if done.is_some() {
        return Ok(());
    }
    client
        .execute(START_CLEARING, &[&EARLIER_CLEARED, &"pending", &now_iso()])
        .am("earlier memtree setting pending")?;
    let banks = client.query(NODE_BANKS, &[]).am("earlier memtree banks")?;
    for row in &banks {
        let bank: &str = row.get(0);
        let mut tx = client.transaction().am("earlier memtree begin")?;
        lock_unit_writes(&mut tx, &BTreeSet::from([bank]))?;
        purge_postgres(&mut tx, bank, &[])?;
        tx.execute(&delete_dead_leaves(), &[&bank])
            .am("earlier memtree leaves")?;
        tx.commit().am("earlier memtree commit")?;
    }
    client
        .execute(END_CLEARING, &[&EARLIER_CLEARED, &now_iso()])
        .am("earlier memtree setting done")?;
    Ok(())
}

#[cfg(test)]
#[path = "memtree_erasures_tests.rs"]
mod memtree_erasures_tests;
