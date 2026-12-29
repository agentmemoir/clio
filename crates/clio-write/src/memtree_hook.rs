// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for persisting MemTree rows: the leaf-attach hook
//! and the commit of every node a write or a refresh wave changed.
//!
//! ## Owns
//! - `MaintenanceHook` for `MemTreeMaint`: attach the leaf, mark ancestors,
//!   then commit the rows the attach created or changed
//! - The store handle carried by the engine, and the constructor that wires it
//! - The write-time stamp a persisted row carries
//! - Reading the stored tree again when another process changed it or ran an
//!   erasure, before a row of the tree here is stored
//! - The persist-failure record (count and last message) a row write that did
//!   not land leaves on the engine
//!
//! ## Does not own
//! - Attach / split topology or dirty-path refresh (siblings in `memtree_maint`)
//! - The node/row shape conversion (`memtree_record`)
//! - Whether a caller waits for a dispatched signal (`maintenance`)
//!
//! ## Boundary
//!
//! Changes to which nodes get persisted, or when, should normally require
//! changes here.
//! Changes to refresh scheduling or the SQL behind a row should not require
//! changes here.
//!
//! ## Lock order
//!
//! Every persist section takes the persist gate, then the forest mutex only long
//! enough to build its record list, releases the forest mutex, and only then
//! calls the store. That is the one order in which the three are ever taken
//! together: no path takes the gate while it holds the forest mutex, and no path
//! calls the store while it holds the forest mutex. A waiter on the gate
//! therefore waits for a section that already holds the gate ahead of it, never
//! for one that holds the forest and wants the gate, so the wait graph has no
//! cycle. The gate is what keeps two dispatcher threads from interleaving an
//! older snapshot's rows after a newer one's.
//!
//! Keep this module focused on making the in-memory tree durable.

use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::AttachLeaf;
use crate::memtree_maint::{MemTreeMaint, SharedMemForest};
use crate::memtree_record::{node_from_record, record_from_node};
use clio_store::{MemTreeNodeRecord, Store};
use clio_types::{AmError, ErrorCode};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// How often one persist section starts again because the stored tree moved on.
const STORE_ATTEMPTS: usize = 32;

/// Persistence failures the write path hit, kept so a later status read reports
/// them.
#[derive(Debug, Default)]
pub(crate) struct PersistErrors {
    /// How many row writes (or dispatch waits) did not land.
    count: AtomicU64,
    /// The message of the most recent failure.
    last_error: Mutex<Option<String>>,
    /// Serializes each record build with the commit that follows it, so a later
    /// snapshot of the forest can never land before an earlier one.
    gate: Mutex<()>,
}

impl PersistErrors {
    /// Hold every other persist section out until the returned guard drops.
    fn gate(&self) -> MutexGuard<'_, ()> {
        self.gate.lock().expect("persist gate")
    }
}

impl std::fmt::Debug for MemTreeMaint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemTreeMaint")
            .field("durable", &self.store.is_some())
            .field("waves_in_flight", &self.waves_in_flight())
            .finish_non_exhaustive()
    }
}

impl MemTreeMaint {
    /// Build a maintainer that also persists what it attaches and refreshes.
    #[must_use]
    pub fn with_store(
        forest: SharedMemForest,
        leaves: Arc<LeafIndex>,
        store: Arc<dyn Store>,
    ) -> Arc<Self> {
        Self::with_store_handle(forest, leaves, Some(store))
    }

    /// Store the rows of `node_ids` as they stand in the forest now.
    ///
    /// Reads under the forest lock and writes outside it: the stored row is the
    /// node's state at the moment it was read, and no store call runs while the
    /// structural lock is held. The persist gate is held across both halves, so
    /// a wave's snapshot cannot land after a later one's. A store-less engine
    /// does nothing apart from the empty-list short circuit. Returns the first
    /// store error, which the caller records on the engine rather than
    /// discarding.
    pub(crate) fn persist_nodes(&self, bank_id: &str, node_ids: &[String]) -> Result<(), AmError> {
        if node_ids.is_empty() {
            return Ok(());
        }
        self.store_under_gate(bank_id, node_ids.iter().cloned().collect())
    }

    /// Read the stored tree of the bank again when it moved on, and store what
    /// that changes.
    pub(crate) fn sync(&self, bank_id: &str) -> Result<(), AmError> {
        self.store_under_gate(bank_id, HashSet::new())
    }

    fn store_under_gate(&self, bank_id: &str, node_ids: HashSet<String>) -> Result<(), AmError> {
        let Some(store) = self.store.as_deref() else {
            return Ok(());
        };
        let _gate = self.persist_errors.gate();
        self.store_rows(store, bank_id, node_ids)
    }

    /// Store the rows of `node_ids`, and never one with text of an erased item.
    ///
    /// Another process can have stored changes of the tree, or run an erasure,
    /// which this tree is not told of. So the snapshot is checked before it is
    /// stored: the store says what count the bank records and which items placed
    /// since the last check are erased. When the count moved, the tree is read
    /// again. The rows are stored together, and only while the count stays the
    /// one the snapshot was checked against. The caller holds the persist gate.
    ///
    /// A pass that fails leaves the tree marked, and the next one reads it again
    /// and stores what differs from the rows, also while the count stays.
    ///
    /// Stored items without a leaf get one after these rows are stored, and are
    /// stored apart, so a process that ends in between keeps the rows it came for.
    fn store_rows(
        &self,
        store: &dyn Store,
        bank_id: &str,
        node_ids: HashSet<String>,
    ) -> Result<(), AmError> {
        let stored = self
            .try_store_rows(store, bank_id, node_ids)
            .and_then(|_| self.store_unplaced(store, bank_id));
        if stored.is_err() {
            let mut forest = self.forest.lock().expect("forest");
            if forest.tree(bank_id).is_some() {
                forest.tree_mut(bank_id).unstored = true;
            }
        }
        stored
    }

    /// Returns whether the tree of the bank was read again on the way.
    fn try_store_rows(
        &self,
        store: &dyn Store,
        bank_id: &str,
        mut node_ids: HashSet<String>,
    ) -> Result<bool, AmError> {
        let now = now_stamp();
        let mut read_again = false;
        for _ in 0..STORE_ATTEMPTS {
            let (records, seen, asked) = {
                let forest = self.forest.lock().expect("forest");
                let Some(tree) = forest.tree(bank_id) else {
                    return Ok(read_again);
                };
                let records: Vec<MemTreeNodeRecord> = node_ids
                    .iter()
                    .filter_map(|id| tree.get(id))
                    .map(|node| record_from_node(node, &now))
                    .collect();
                let asked: Vec<String> = tree.unchecked.iter().cloned().collect();
                let seen = tree.seen_erasures.filter(|_| !tree.unstored);
                (records, seen, asked)
            };
            let erasures = store.memtree_erasures(bank_id, &asked)?;
            if seen != Some(erasures.count) {
                node_ids = self.reload(store, bank_id)?;
                read_again = true;
                continue;
            }
            self.detach_erased(bank_id, &erasures.erased_items);
            {
                let mut forest = self.forest.lock().expect("forest");
                let tree = forest.tree_mut(bank_id);
                for item_id in &asked {
                    tree.unchecked.remove(item_id);
                }
            }
            if !erasures.erased_items.is_empty() {
                continue;
            }
            if records.is_empty() {
                return Ok(read_again);
            }
            if store.commit_memtree_rows(bank_id, &records, erasures.count)? {
                let mut forest = self.forest.lock().expect("forest");
                let tree = forest.tree_mut(bank_id);
                tree.seen_erasures = Some(erasures.count + 1);
                for item_id in records.iter().filter_map(|record| record.item_id.as_ref()) {
                    tree.backfilled.remove(item_id);
                }
                return Ok(read_again);
            }
        }
        Err(AmError::new(
            ErrorCode::StorageBusy,
            "memtree rows were not stored: other changes of the bank kept coming between",
        ))
    }

    /// Read the tree of the bank again from its stored rows, and place again the
    /// leaves not stored yet, apart from those the search for missing leaves
    /// added: the search runs again for them. Returns the ids of the nodes to
    /// store.
    fn reload(&self, store: &dyn Store, bank_id: &str) -> Result<HashSet<String>, AmError> {
        let (count, rows) = store.memtree_rows(bank_id)?;
        self.detach_backfilled(bank_id);
        let asked: Vec<String> = {
            let forest = self.forest.lock().expect("forest");
            let placed = forest.tree(bank_id).map(|tree| tree.placement.keys());
            let stored = rows.iter().filter_map(|row| row.item_id.as_ref());
            placed
                .into_iter()
                .flatten()
                .chain(stored)
                .cloned()
                .collect()
        };
        let erased = store.memtree_erasures(bank_id, &asked)?.erased_items;
        self.detach_erased(bank_id, &erased);
        let stored = rows
            .into_iter()
            .filter(|row| row.item_id.as_ref().is_none_or(|id| !erased.contains(id)))
            .map(node_from_record)
            .collect();
        let (changed, dirty) = {
            let mut forest = self.forest.lock().expect("forest");
            let tree = forest.tree_mut(bank_id);
            for item_id in &asked {
                tree.unchecked.remove(item_id);
            }
            let changed = tree.restore(stored)?;
            tree.seen_erasures = Some(count);
            tree.unplaced_after = Some(String::new());
            (changed, tree.dirty_node_ids())
        };
        self.enqueue_dirty(bank_id, &dirty);
        Ok(changed)
    }

    /// Upsert the leaf an attach placed plus every row in `changed`.
    ///
    /// The caller passes the ancestors the attach dirtied and what every split
    /// not yet stored dirtied or re-parented; those with the leaf are the whole
    /// change set. A node that only gained a child keeps its own stored row
    /// correct by the child's row being in the set, so no node's children are
    /// persisted merely because it has children. The set is therefore the leaf's
    /// depth plus what those splits moved, not the width of the bank. Anything
    /// outside the set kept its row's columns, and a stale row for a node no
    /// longer reachable is unreachable for a reader too.
    fn persist_attach(
        &self,
        bank_id: &str,
        leaf_id: &str,
        changed: &[String],
    ) -> Result<(), AmError> {
        let Some(store) = self.store.as_deref() else {
            return Ok(());
        };
        let _gate = self.persist_errors.gate();
        let node_ids = {
            let forest = self.forest.lock().expect("forest");
            let Some(tree) = forest.tree(bank_id) else {
                return Ok(());
            };
            let mut ids = HashSet::from([leaf_id.to_owned()]);
            ids.extend(changed.iter().cloned());
            ids.extend(tree.ancestors_of(leaf_id));
            ids
        };
        self.store_rows(store, bank_id, node_ids)
    }

    /// Place the leaf of `signal`, or find it where a write path placed it before.
    /// Returns its node id and the ids of its dirty ancestors, or `None` when the
    /// item is not published, its leaf is gone, or its task id could not be read.
    fn place_leaf(&self, signal: &MaintenanceSignal) -> Option<(String, Vec<String>)> {
        let item = self.leaves.get(&signal.bank_id, &signal.item_id)?;
        let placed = self
            .forest
            .lock()
            .expect("forest")
            .tree(&signal.bank_id)
            .is_some_and(|tree| tree.leaf_node_id_for_item(&signal.item_id).is_some());
        // Read outside the forest lock, and only for a leaf still to place.
        let task_id = match self.store.as_deref().filter(|_| !placed) {
            Some(store) => {
                let ids = std::slice::from_ref(&signal.item_id);
                match store.item_task_ids(&signal.bank_id, ids) {
                    Ok(mut ids) => ids.remove(&signal.item_id),
                    // A leaf placed without its id would keep none. The search for
                    // items without a leaf places it later.
                    Err(error) => {
                        self.record_persist_failure(&error);
                        let mut forest = self.forest.lock().expect("forest");
                        forest.tree_mut(&signal.bank_id).unplaced_after = Some(String::new());
                        return None;
                    }
                }
            }
            None => None,
        };
        let attach = AttachLeaf {
            item_id: signal.item_id.clone(),
            bank_id: signal.bank_id.clone(),
            interval_start: item.created_at.clone(),
            interval_end: item.created_at,
            gist: item.gist,
            task_id,
        };
        let mut forest = self.forest.lock().expect("forest");
        let tree = forest.tree_mut(&signal.bank_id);
        if let Ok(attached) = tree.attach_leaf(attach) {
            return Some(attached);
        }
        // A write path that places the leaf itself and dispatches the signal
        // afterwards gets here with the leaf already placed. That is not a reason
        // to persist nothing: the node the first attach created is exactly the one
        // this signal reports, so the rows are taken from the tree as it stands.
        let leaf_id = tree.leaf_node_id_for_item(&signal.item_id)?.to_owned();
        let ancestors = tree.ancestors_of(&leaf_id);
        Some((leaf_id, ancestors))
    }

    /// Take the halves of every split, and the nodes a split moved, that no
    /// signal reported yet.
    fn take_split(&self, bank_id: &str) -> (HashSet<String>, Vec<String>) {
        let mut forest = self.forest.lock().expect("forest");
        if forest.tree(bank_id).is_none() {
            return (HashSet::new(), Vec::new());
        }
        let tree = forest.tree_mut(bank_id);
        let halves = std::mem::take(&mut tree.split);
        (halves, std::mem::take(&mut tree.reparented))
    }

    /// Record a row write, or a dispatch wait, that did not land.
    ///
    /// The item write has already been answered when this runs, so the
    /// degradation is disclosed instead of rolling the write back: the process
    /// log names it now, and the engine keeps a count and the message for a
    /// later `maintenance status`. Without this the process exited 0 over rows
    /// that were never written and nothing anywhere said so.
    pub fn record_persist_failure(&self, error: &AmError) {
        clio_config::log::warn(
            "memtree_persist_failed",
            &[
                ("code", error.code.as_str()),
                ("error", error.message.as_str()),
            ],
        );
        self.persist_errors.count.fetch_add(1, Ordering::Relaxed);
        *self
            .persist_errors
            .last_error
            .lock()
            .expect("persist error") = Some(error.message.clone());
    }

    /// How many persist failures this engine recorded, and the last message.
    #[must_use]
    pub fn persist_failures(&self) -> (u64, Option<String>) {
        (
            self.persist_errors.count.load(Ordering::Relaxed),
            self.persist_errors
                .last_error
                .lock()
                .expect("persist error")
                .clone(),
        )
    }
}

impl MaintenanceHook for MemTreeMaint {
    fn on_leaf_attached(&self, signal: MaintenanceSignal) {
        let bank_id = &signal.bank_id;
        let placed = self.place_leaf(&signal);
        // Taken also when the leaf is gone: its attach may have split a node.
        let (mut dirty, moved) = self.take_split(bank_id);
        dirty.extend(placed.iter().flat_map(|(_, ancestors)| ancestors.clone()));
        let dirty: Vec<String> = dirty.into_iter().collect();
        self.enqueue_dirty(bank_id, &dirty);
        // A moved node needs its new parent stored, not a new summary.
        let changed: Vec<String> = dirty.into_iter().chain(moved).collect();
        let saved = match &placed {
            Some((leaf_id, _)) => self.persist_attach(bank_id, leaf_id, &changed),
            None => self.persist_nodes(bank_id, &changed),
        };
        if let Err(error) = saved {
            self.record_persist_failure(&error);
        }
    }
}

/// The store time stamp for a row written now, in the store's canonical form.
fn now_stamp() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    clio_store::millis_to_rfc3339(millis)
}

#[path = "memtree_backfill.rs"]
mod memtree_backfill;

#[cfg(test)]
#[path = "memtree_hook_tests.rs"]
mod memtree_hook_tests;

#[cfg(test)]
#[path = "memtree_hook_erase_tests.rs"]
mod memtree_hook_erase_tests;

#[cfg(test)]
#[path = "memtree_hook_split_tests.rs"]
mod memtree_hook_split_tests;

#[cfg(test)]
#[path = "memtree_hook_restart_tests.rs"]
mod memtree_hook_restart_tests;

#[cfg(test)]
#[path = "memtree_hook_fault_tests.rs"]
mod memtree_hook_fault_tests;
