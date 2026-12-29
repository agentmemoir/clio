// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for giving an item an MCP write stored its
//! `MemTree` leaf, under the task id stored with the item, and publishing it.
//!
//! ## Owns
//! - The leaf attach and publish hand-off of a stored item
//! - The leaf of the carrier item of a task or failure record
//!
//! ## Does not own
//! - The write of the item and of its task id (the write handlers and the store)
//! - How the tree places a leaf (`clio_write::memtree`)
//!
//! ## Boundary
//!
//! Changes to when or how a write path places a leaf should normally require
//! changes here. Changes to argument decoding or result shaping should not
//! require changes here.
//!
//! Keep this module focused on the leaf of a stored item.

use crate::runtime::McpState;
use clio_types::{AmError, ErrorCode, MemoryItem};
use clio_write::MaintenanceSignal;
use clio_write::memtree::AttachLeaf;

/// Attach the admitted leaf (queryable before ancestor refresh) and
/// publish it for immediate reads.
#[inline(never)]
pub(crate) fn attach_leaf(
    state: &McpState,
    item: &MemoryItem,
) -> Result<MaintenanceSignal, AmError> {
    let bank = item.bank_id.clone();
    // The write is committed, so a failed read of the task id leaves the leaf to
    // the maintenance wave, which reads it again, and does not fail the write.
    let ids = state
        .store
        .item_task_ids(&bank, std::slice::from_ref(&item.id));
    if let Ok(mut ids) = ids {
        let attach = AttachLeaf {
            item_id: item.id.clone(),
            bank_id: bank.clone(),
            interval_start: item.created_at.clone(),
            interval_end: item
                .valid_until
                .clone()
                .unwrap_or_else(|| item.created_at.clone()),
            gist: item.gist.clone(),
            task_id: ids.remove(&item.id),
        };
        let mut forest = state
            .forest
            .lock()
            .map_err(|_| AmError::new(ErrorCode::Internal, "memtree forest poisoned"))?;
        let tree = forest.tree_mut(&bank);
        // A tree load can have given the stored item its leaf already.
        if tree.leaf_node_id_for_item(&item.id).is_none() {
            tree.attach_leaf(attach)?;
        }
    }
    state.leaves.publish(item.clone());
    Ok(MaintenanceSignal::leaf_attached(item.id.clone(), bank))
}

/// Give the carrier item of a stored task or failure record its leaf. The record
/// is stored already, so a failure here is recorded on the engine, not returned.
pub(crate) fn attach_record_leaf(state: &McpState, bank_id: &str, item_id: &str) {
    let attached = state
        .store
        .get_memory_item(bank_id, item_id)
        .and_then(|item| {
            let Some(item) = item else { return Ok(()) };
            let signal = attach_leaf(state, &item)?;
            state.dispatch_maintenance(vec![signal]);
            Ok(())
        });
    if let Err(error) = attached {
        state.maint.record_persist_failure(&error);
    }
}

#[cfg(test)]
#[path = "leaf_attach_tests.rs"]
mod leaf_attach_tests;
