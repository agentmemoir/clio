// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for giving a leaf to a stored item that has none in
//! the tree of its bank, such as one whose process ended before the leaf was stored.
//!
//! ## Owns
//! - When missing leaves are looked for, and how many a pass takes
//! - The leaf a stored item gets
//! - Taking out such a leaf, not stored yet, whose item may get none by now
//!
//! ## Does not own
//! - Which items the store names as lacking a leaf (`clio-store`)
//! - Storing the rows, and the erasure check (`memtree_hook`)
//!
//! ## Boundary
//!
//! Changes to how a missing leaf is added should normally require changes here.
//!
//! Keep this module focused on the items the tree lacks.

use crate::memtree::AttachLeaf;
use crate::memtree_maint::MemTreeMaint;
use clio_store::{Store, is_unreadable_content};
use clio_types::{AmError, MemoryItem};
use std::collections::HashSet;

/// How many items one pass looks at, so a write stays short on a large bank.
pub(super) const BACKFILL_BATCH: usize = 64;

impl MemTreeMaint {
    /// Attach a leaf for each of the next stored items of the bank that have none,
    /// when the stored tree was read and not every item was looked at since.
    /// Returns the ids of the nodes to store.
    pub(super) fn attach_unplaced(
        &self,
        store: &dyn Store,
        bank_id: &str,
    ) -> Result<HashSet<String>, AmError> {
        let after = {
            let forest = self.forest.lock().expect("forest");
            let tree = forest.tree(bank_id);
            tree.and_then(|tree| tree.unplaced_after.clone())
        };
        let Some(after) = after else {
            return Ok(HashSet::new());
        };
        let item_ids = store.memtree_unplaced(bank_id, &after, BACKFILL_BATCH)?;
        let mut leaves = Vec::with_capacity(item_ids.len());
        for item_id in &item_ids {
            match store.get_memory_item(bank_id, item_id) {
                Ok(item) => leaves.extend(item.map(leaf_of)),
                // Content that does not open has no text for a leaf, and an
                // erasure can have taken it since the search.
                Err(error) if is_unreadable_content(&error) => {}
                Err(error) => return Err(error),
            }
        }
        let mut added = Vec::new();
        let mut dirty = HashSet::new();
        {
            let mut forest = self.forest.lock().expect("forest");
            let tree = forest.tree_mut(bank_id);
            let more = item_ids.len() == BACKFILL_BATCH;
            tree.unplaced_after = item_ids.last().filter(|_| more).cloned();
            for leaf in leaves {
                let item_id = leaf.item_id.clone();
                // An attach of this process can have placed the item already.
                if let Ok((leaf_id, ancestors)) = tree.attach_leaf(leaf) {
                    tree.backfilled.insert(item_id);
                    added.push(leaf_id);
                    dirty.extend(ancestors);
                }
            }
        }
        if added.is_empty() {
            return Ok(HashSet::new());
        }
        let (halves, moved) = self.take_split(bank_id);
        dirty.extend(halves);
        let dirty: Vec<String> = dirty.into_iter().collect();
        self.enqueue_dirty(bank_id, &dirty);
        // A moved node needs its new parent stored, not a new summary.
        Ok(dirty.into_iter().chain(moved).chain(added).collect())
    }

    /// Take out each backfilled leaf not stored yet whose item may get none now,
    /// as a discard since the search leaves it. Returns whether one was.
    pub(super) fn drop_ineligible(
        &self,
        store: &dyn Store,
        bank_id: &str,
    ) -> Result<bool, AmError> {
        let pending: Vec<String> = {
            let forest = self.forest.lock().expect("forest");
            let tree = forest.tree(bank_id);
            tree.map_or_else(Vec::new, |tree| tree.backfilled.iter().cloned().collect())
        };
        if pending.is_empty() {
            return Ok(false);
        }
        let gone = store.memtree_ineligible(bank_id, &pending)?;
        if gone.is_empty() {
            return Ok(false);
        }
        self.detach_erased(bank_id, &gone);
        let mut forest = self.forest.lock().expect("forest");
        let tree = forest.tree_mut(bank_id);
        for item_id in &gone {
            tree.backfilled.remove(item_id);
            tree.unchecked.remove(item_id);
        }
        Ok(true)
    }
}

/// The leaf of a stored item, with the fields a write gives it.
fn leaf_of(item: MemoryItem) -> AttachLeaf {
    AttachLeaf {
        interval_end: item.valid_until.unwrap_or_else(|| item.created_at.clone()),
        interval_start: item.created_at,
        item_id: item.id,
        bank_id: item.bank_id,
        gist: item.gist,
        task_id: None,
    }
}

#[cfg(test)]
#[path = "memtree_backfill_tests.rs"]
mod memtree_backfill_tests;
