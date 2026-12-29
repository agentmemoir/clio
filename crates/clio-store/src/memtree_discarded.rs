// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for keeping discarded items out of what the MemTree
//! answers.
//!
//! ## Owns
//! - The row filter that leaves the stored leaf of a discarded item out of a read
//! - The items a tree in memory must not hold: the erased and the discarded ones
//!
//! ## Does not own
//! - Which items are erased (`memtree_erasures`)
//! - Clearing the stored rows when an item is discarded (`sqlite_discard`,
//!   `postgres_discard`)
//!
//! ## Boundary
//!
//! A new read of stored MemTree rows should use the filter here.
//!
//! Keep this module focused on discarded items and MemTree reads.

use crate::memtree_erasures::erased_items;

/// True for a row of `memtree_nodes` that is not the leaf of a discarded item.
pub(crate) const NOT_DISCARDED: &str = "NOT EXISTS (
    SELECT 1 FROM items i WHERE i.id = memtree_nodes.item_id
      AND i.bank_id = memtree_nodes.bank_id AND i.discarded_at IS NOT NULL)";

/// The items of the bank `$1` that `among` selects and a tree must not hold: the
/// erased ones and the discarded ones.
pub(crate) fn removed_items(among: &str) -> String {
    format!(
        "{} UNION SELECT id FROM items
         WHERE bank_id = $1 AND id {among} AND discarded_at IS NOT NULL",
        erased_items(among)
    )
}

#[cfg(test)]
#[path = "memtree_discarded_tests.rs"]
mod memtree_discarded_tests;
