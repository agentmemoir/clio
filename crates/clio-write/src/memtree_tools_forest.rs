// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a read may answer from the tree in memory,
//! given the erasures the store records.
//!
//! ## Owns
//! - Dropping the leaves of erased and discarded items from the candidates of a read
//! - Telling whether the tree is behind the erasures of its bank, and answering an
//!   internal node of such a tree without its summary
//!
//! ## Does not own
//! - The read handlers and their merge with the stored rows (`memtree_tools`)
//! - Detaching erased leaves from the tree, which a write does (`memtree_hook`)
//!
//! ## Boundary
//!
//! A read that answers from the tree in memory should take its nodes from here.
//!
//! Keep this module focused on checking in-memory nodes against erasures.

use crate::memtree::{BankMemTree, MemTreeNode};
use crate::memtree_maint::SharedMemForest;
use clio_store::Store;
use clio_types::AmError;

/// The nodes `select` picks from the tree of `bank_id`, without the leaf of an
/// erased or discarded item, and whether the tree is behind the erasures of the
/// bank.
///
/// Another process can run an erasure, which this tree learns of only at its next
/// write. So each read asks the store. A tree that was never checked is current
/// while the bank records no erasure.
pub(super) fn candidates(
    store: &dyn Store,
    forest: &SharedMemForest,
    bank_id: &str,
    select: impl FnOnce(&BankMemTree) -> Vec<MemTreeNode>,
) -> Result<(Vec<MemTreeNode>, bool), AmError> {
    let (mut nodes, placed, seen) = {
        let forest = forest.lock().expect("forest");
        let Some(tree) = forest.tree(bank_id) else {
            return Ok((Vec::new(), false));
        };
        let nodes = select(tree);
        if nodes.is_empty() {
            return Ok((nodes, false));
        }
        // A summary can hold text of any placed item, so every one is asked for.
        let placed: Vec<String> = tree.placement.keys().cloned().collect();
        (nodes, placed, tree.seen_erasures)
    };
    let erasures = store.memtree_erasures(bank_id, &placed)?;
    nodes.retain(|node| {
        let item = node.item_id.as_ref();
        item.is_none_or(|id| !erasures.erased_items.contains(id))
    });
    let behind = !erasures.erased_items.is_empty() || seen.unwrap_or(0) != erasures.count;
    Ok((nodes, behind))
}

/// Take the summary off an internal node of a tree that is behind, and mark the
/// node dirty for the next refresh wave. A leaf that is left holds only the text of its own item.
pub(super) fn withhold_summary(forest: &SharedMemForest, node: &mut MemTreeNode) {
    if node.is_leaf() {
        return;
    }
    node.summary_gist = None;
    node.dirty = true;
    let mut forest = forest.lock().expect("forest");
    let tree = forest.tree_mut(&node.bank_id);
    if let Some(held) = tree.node_mut(&node.id)
        && !held.dirty
    {
        held.dirty = true;
        held.generation = held.generation.saturating_add(1);
        tree.unqueued.insert(node.id.clone());
    }
}

#[cfg(test)]
#[path = "memtree_tools_forest_tests.rs"]
mod memtree_tools_forest_tests;

#[cfg(test)]
#[path = "memtree_tools_units_tests.rs"]
mod memtree_tools_units_tests;
