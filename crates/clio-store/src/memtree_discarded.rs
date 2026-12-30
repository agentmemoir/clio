// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for keeping the text of discarded items out of what
//! the MemTree answers.
//!
//! ## Owns
//! - The row filter that leaves the stored leaf of a discarded item out of a read
//! - The items that hold text of a discarded one: the units built from it, in every
//!   revision that quotes it, and the corrected copies of those
//! - The items a tree in memory must not hold: the erased ones and both of these
//!
//! ## Does not own
//! - Which items are erased (`memtree_erasures`)
//! - What an item is built from (`distilled_referrers`)
//! - Clearing the stored rows when an item is discarded (`sqlite_discard`,
//!   `postgres_discard`)
//!
//! ## Boundary
//!
//! A new read of stored MemTree rows should use the filters here.
//!
//! Keep this module focused on discarded items and MemTree reads.

use crate::distilled_referrer_rows::{unit_links_postgres, unit_links_sqlite};
use crate::distilled_referrers::UnitLinks;
use crate::distilled_unit::HUB_DISTILL_EDGE_RELATIONSHIP;
use crate::memtree_erasures::erased_items;
use crate::memtree_model::MemTreeNodeRecord;
use crate::migrate::IntoAmError;
use clio_types::AmError;
use rusqlite::params;

/// True for a row of `memtree_nodes` that is not the leaf of a discarded item.
pub(crate) const NOT_DISCARDED: &str = "NOT EXISTS (
    SELECT 1 FROM items i WHERE i.id = memtree_nodes.item_id
      AND i.bank_id = memtree_nodes.bank_id AND i.discarded_at IS NOT NULL)";

/// The discarded items of the bank `$1`.
const DISCARDED: &str = "SELECT id FROM items WHERE bank_id = $1 AND discarded_at IS NOT NULL";

/// The items of the bank `$1` that `among` selects and a tree must not hold: the
/// erased ones and the discarded ones.
pub(crate) fn removed_items(among: &str) -> String {
    format!(
        "{} UNION SELECT id FROM items
         WHERE bank_id = $1 AND id {among} AND discarded_at IS NOT NULL",
        erased_items(among)
    )
}

/// Whether one of the items of the bank `$1` that `among` (`$2`) selects was built
/// from another item, by an edge of the relationship `$3` or otherwise. Most items
/// were not, and for those no read has to load the units of the bank.
fn any_built(among: &str) -> String {
    format!(
        "SELECT EXISTS (SELECT 1 FROM items i WHERE i.bank_id = $1 AND i.id {among}
           AND (i.corrects_item_id IS NOT NULL
             OR EXISTS (SELECT 1 FROM distilled_units u
               WHERE u.bank_id = i.bank_id AND u.item_id = i.id)
             OR EXISTS (SELECT 1 FROM assoc_edges e
               WHERE e.bank_id = i.bank_id AND e.source_id = i.id AND e.relationship = $3)))"
    )
}

/// The items of a bank that were built from its discarded items.
#[derive(Default)]
pub(crate) struct BuiltFromDiscarded {
    /// Those that hold text of one, see [`UnitLinks::quoting`].
    pub(crate) quoting: Vec<String>,
    /// All of them, by the rule an erasure follows, see [`UnitLinks::built_from`].
    pub(crate) all: Vec<String>,
}

impl BuiltFromDiscarded {
    fn new(links: &UnitLinks, discarded: &[String]) -> Self {
        Self {
            quoting: links.quoting(discarded),
            all: links.built_from(discarded),
        }
    }

    /// Whether `node` is the leaf of an item that holds text of a discarded one.
    pub(crate) fn hides(&self, node: &MemTreeNodeRecord) -> bool {
        let item = node.item_id.as_ref();
        item.is_some_and(|id| self.quoting.contains(id))
    }
}

/// The items the leaves among `nodes` stand for.
pub(crate) fn leaf_items(nodes: &[MemTreeNodeRecord]) -> Vec<String> {
    let items = nodes.iter().filter_map(|node| node.item_id.clone());
    items.collect()
}

/// What was built from the discarded items of `bank_id`.
///
/// # Errors
/// Storage failures.
pub(crate) fn built_from_discarded_sqlite(
    conn: &rusqlite::Connection,
    bank_id: &str,
) -> Result<BuiltFromDiscarded, AmError> {
    let discarded: Vec<String> = conn
        .prepare(DISCARDED)
        .am("memtree discarded items prepare")?
        .query_map([bank_id], |row| row.get(0))
        .am("memtree discarded items")?
        .collect::<Result<_, _>>()
        .am("memtree discarded item")?;
    if discarded.is_empty() {
        return Ok(BuiltFromDiscarded::default());
    }
    let links = unit_links_sqlite(conn, bank_id)?;
    Ok(BuiltFromDiscarded::new(&links, &discarded))
}

/// The Postgres twin of [`built_from_discarded_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn built_from_discarded_postgres(
    client: &mut impl postgres::GenericClient,
    bank_id: &str,
) -> Result<BuiltFromDiscarded, AmError> {
    let rows = client
        .query(DISCARDED, &[&bank_id])
        .am("memtree discarded items")?;
    let discarded: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
    if discarded.is_empty() {
        return Ok(BuiltFromDiscarded::default());
    }
    let links = unit_links_postgres(client, bank_id)?;
    Ok(BuiltFromDiscarded::new(&links, &discarded))
}

/// What was built from the discarded items of `bank_id`, or nothing when no item of
/// `item_ids` was built from another one.
///
/// # Errors
/// Storage failures.
pub(crate) fn built_among_sqlite(
    conn: &rusqlite::Connection,
    bank_id: &str,
    item_ids: &[String],
) -> Result<BuiltFromDiscarded, AmError> {
    let ids = serde_json::to_string(item_ids).expect("item ids serialize");
    let any: bool = conn
        .query_row(
            &any_built("IN (SELECT value FROM json_each($2))"),
            params![bank_id, ids, HUB_DISTILL_EDGE_RELATIONSHIP],
            |row| row.get(0),
        )
        .am("memtree built items")?;
    if !any {
        return Ok(BuiltFromDiscarded::default());
    }
    built_from_discarded_sqlite(conn, bank_id)
}

/// The Postgres twin of [`built_among_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn built_among_postgres(
    client: &mut impl postgres::GenericClient,
    bank_id: &str,
    item_ids: &[String],
) -> Result<BuiltFromDiscarded, AmError> {
    let any: bool = client
        .query_one(
            &any_built("= ANY($2)"),
            &[&bank_id, &item_ids, &HUB_DISTILL_EDGE_RELATIONSHIP],
        )
        .am("memtree built items")?
        .get(0);
    if !any {
        return Ok(BuiltFromDiscarded::default());
    }
    built_from_discarded_postgres(client, bank_id)
}

/// The items of `item_ids` that a tree of `bank_id` must not hold.
///
/// # Errors
/// Storage failures.
pub(crate) fn removed_sqlite(
    conn: &rusqlite::Connection,
    bank_id: &str,
    item_ids: &[String],
) -> Result<Vec<String>, AmError> {
    // The walk of a unit's sources asks for the count alone.
    if item_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = serde_json::to_string(item_ids).expect("item ids serialize");
    let removed = conn
        .prepare(&removed_items("IN (SELECT value FROM json_each($2))"))
        .am("memtree erased items prepare")?
        .query_map([bank_id, &ids], |row| row.get(0))
        .am("memtree erased items")?
        .collect::<Result<_, _>>()
        .am("memtree erased item")?;
    let built = built_among_sqlite(conn, bank_id, item_ids)?;
    Ok(with_quoting(removed, built, item_ids))
}

/// The Postgres twin of [`removed_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn removed_postgres(
    client: &mut impl postgres::GenericClient,
    bank_id: &str,
    item_ids: &[String],
) -> Result<Vec<String>, AmError> {
    if item_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = client
        .query(&removed_items("= ANY($2)"), &[&bank_id, &item_ids])
        .am("memtree erased items")?;
    let removed = rows.iter().map(|row| row.get(0)).collect();
    let built = built_among_postgres(client, bank_id, item_ids)?;
    Ok(with_quoting(removed, built, item_ids))
}

fn with_quoting(
    mut removed: Vec<String>,
    built: BuiltFromDiscarded,
    asked: &[String],
) -> Vec<String> {
    for id in built.quoting {
        if asked.contains(&id) && !removed.contains(&id) {
            removed.push(id);
        }
    }
    removed
}

#[cfg(test)]
#[path = "memtree_discarded_tests.rs"]
mod memtree_discarded_tests;

#[cfg(test)]
#[path = "memtree_quoting_tests.rs"]
mod memtree_quoting_tests;
