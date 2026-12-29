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
//! - Taking out such a leaf, not stored yet, when the tree is read again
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

/// How many times a pass searches while other changes of the bank come between.
const BACKFILL_ATTEMPTS: usize = 4;

impl MemTreeMaint {
    /// Attach a leaf for each of the next stored items of the bank that have none,
    /// when the stored tree was read and not every item was looked at since.
    /// Returns the ids of the nodes to store.
    fn attach_unplaced(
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
        let mut task_ids = store.item_task_ids(bank_id, &item_ids)?;
        let mut leaves = Vec::with_capacity(item_ids.len());
        for item_id in &item_ids {
            match store.get_memory_item(bank_id, item_id) {
                Ok(item) => leaves.extend(item.map(|item| leaf_of(item, task_ids.remove(item_id)))),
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

    /// Store a leaf for each of the next stored items of the bank that have none.
    /// A change of the bank can come between the search and the store, and it can
    /// be a discard: the tree is then read again, which takes the leaves out, and
    /// the search runs again, a bounded number of times. A later pass takes what
    /// is left.
    pub(super) fn store_unplaced(&self, store: &dyn Store, bank_id: &str) -> Result<(), AmError> {
        for _ in 0..BACKFILL_ATTEMPTS {
            let added = self.attach_unplaced(store, bank_id)?;
            if added.is_empty() || !self.try_store_rows(store, bank_id, added)? {
                break;
            }
        }
        Ok(())
    }

    /// Take out every leaf the search added that is not stored yet, before the
    /// tree is read again: its item can be discarded by now.
    pub(super) fn detach_backfilled(&self, bank_id: &str) {
        let dirty: Vec<String> = {
            let mut forest = self.forest.lock().expect("forest");
            let tree = forest.tree_mut(bank_id);
            let pending = std::mem::take(&mut tree.backfilled);
            let detach = |item_id: &String| {
                tree.unchecked.remove(item_id);
                tree.detach(item_id)
            };
            pending.iter().flat_map(detach).collect()
        };
        self.enqueue_dirty(bank_id, &dirty);
    }
}

/// The leaf of a stored item, with the fields a write gives it.
fn leaf_of(item: MemoryItem, task_id: Option<String>) -> AttachLeaf {
    AttachLeaf {
        interval_end: item.valid_until.unwrap_or_else(|| item.created_at.clone()),
        interval_start: item.created_at,
        item_id: item.id,
        bank_id: item.bank_id,
        gist: item.gist,
        task_id,
    }
}

#[cfg(test)]
#[path = "memtree_backfill_tests.rs"]
mod memtree_backfill_tests;
