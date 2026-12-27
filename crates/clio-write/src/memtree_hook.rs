// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for persisting MemTree rows: the leaf-attach hook
//! and the upsert of every node a write or a refresh wave changed.
//!
//! ## Owns
//! - `MaintenanceHook` for `MemTreeMaint`: attach the leaf, mark ancestors,
//!   then upsert the rows the attach created or changed
//! - The store handle carried by the engine, and the constructor that wires it
//! - The write-time stamp a persisted row carries
//! - Checking the text of a tree against the erasures of its bank before a row of
//!   it is stored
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
//! older snapshot's upserts after a newer one's.
//!
//! Keep this module focused on making the in-memory tree durable.

use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::AttachLeaf;
use crate::memtree_maint::{MemTreeMaint, SharedMemForest};
use crate::memtree_record::record_from_node;
use clio_store::{MemTreeNodeRecord, Store};
use clio_types::{AmError, ErrorCode};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// How often one persist section starts again because an erasure came between.
const ERASURE_RETRIES: usize = 8;

/// Persistence failures the write path hit, kept so a later status read reports
/// them.
#[derive(Debug, Default)]
pub(crate) struct PersistErrors {
    /// How many row writes (or dispatch waits) did not land.
    count: AtomicU64,
    /// The message of the most recent failure.
    last_error: Mutex<Option<String>>,
    /// Serializes each record build with the upserts that follow it, so a later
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

    /// Upsert the rows of `node_ids` as they stand in the forest now.
    ///
    /// Reads under the forest lock and writes outside it: the stored row is the
    /// node's state at the moment it was read, and no store call runs while the
    /// structural lock is held. The persist gate is held across both halves, so
    /// a wave's snapshot cannot land after a later one's. A store-less engine
    /// does nothing apart from the empty-list short circuit. Returns the first
    /// store error, which the caller records on the engine rather than
    /// discarding.
    pub(crate) fn persist_nodes(&self, bank_id: &str, node_ids: &[String]) -> Result<(), AmError> {
        let Some(store) = self.store.as_deref() else {
            return Ok(());
        };
        if node_ids.is_empty() {
            return Ok(());
        }
        let _gate = self.persist_errors.gate();
        self.store_rows(store, bank_id, node_ids.iter().cloned().collect())
    }

    /// Upsert the rows of `node_ids`, and never one with text of an erased item.
    ///
    /// An erasure can run in another process, which this tree is not told of. So
    /// the snapshot is checked before it is stored: the store says how many
    /// erasures the bank records and which items the tree holds are erased. When
    /// that is news, the erased leaves are detached and a new snapshot is taken. A
    /// row is stored only while the count stays the one the snapshot was checked
    /// against. The caller holds the persist gate.
    fn store_rows(
        &self,
        store: &dyn Store,
        bank_id: &str,
        mut node_ids: HashSet<String>,
    ) -> Result<(), AmError> {
        let now = now_stamp();
        for _ in 0..ERASURE_RETRIES {
            let (records, seen, mut asked) = {
                let forest = self.forest.lock().expect("forest");
                let Some(tree) = forest.tree(bank_id) else {
                    return Ok(());
                };
                let records: Vec<MemTreeNodeRecord> = node_ids
                    .iter()
                    .filter_map(|id| tree.get(id))
                    .map(|node| record_from_node(node, &now))
                    .collect();
                let asked: Vec<String> = tree.unchecked.iter().cloned().collect();
                (records, tree.seen_erasures, asked)
            };
            let mut erasures = store.memtree_erasures(bank_id, &asked)?;
            let is_news = seen != Some(erasures.count);
            if is_news {
                asked = {
                    let forest = self.forest.lock().expect("forest");
                    let placed = forest.tree(bank_id).map(|tree| tree.placement.keys());
                    placed.into_iter().flatten().cloned().collect()
                };
                erasures = store.memtree_erasures(bank_id, &asked)?;
            }
            self.detach_erased(bank_id, &erasures.erased_items);
            {
                let mut forest = self.forest.lock().expect("forest");
                let tree = forest.tree_mut(bank_id);
                tree.seen_erasures = Some(erasures.count);
                for item_id in &asked {
                    tree.unchecked.remove(item_id);
                }
                if is_news {
                    // The erasure cleared every stored summary of the bank.
                    let summaries = tree.nodes.values().filter(|n| n.summary_gist.is_some());
                    node_ids.extend(summaries.map(|node| node.id.clone()));
                }
            }
            if is_news || !erasures.erased_items.is_empty() {
                continue;
            }
            if upsert_all(store, records, erasures.count)? {
                return Ok(());
            }
        }
        Err(AmError::new(
            ErrorCode::StorageBusy,
            "memtree rows were not stored: erasures of the bank kept coming between",
        ))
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
    /// item is not published or its leaf is gone.
    fn place_leaf(&self, signal: &MaintenanceSignal) -> Option<(String, Vec<String>)> {
        let item = self.leaves.get(&signal.bank_id, &signal.item_id)?;
        let attach = AttachLeaf {
            item_id: signal.item_id.clone(),
            bank_id: signal.bank_id.clone(),
            interval_start: item.created_at.clone(),
            interval_end: item.created_at,
            gist: item.gist,
            task_id: None,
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

/// Write the rows one by one, stopping at the first failure. Returns `false` when
/// the bank records another count of erasures than `seen`, which stops it too.
///
/// The error is returned, not dropped: the hook runs after the write has been
/// answered and has no caller to fail, so the only honest thing left is to hand
/// the error to [`MemTreeMaint::record_persist_failure`] at the call site. The
/// node keeps its dirty mark, but that alone retries only what a refresh wave
/// processes, which is not the leaf this upsert belongs to.
fn upsert_all(
    store: &dyn Store,
    records: Vec<MemTreeNodeRecord>,
    seen: i64,
) -> Result<bool, AmError> {
    for record in records {
        if !store.upsert_memtree_node(&record, seen)? {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
#[path = "memtree_hook_tests.rs"]
mod memtree_hook_tests;

#[cfg(test)]
#[path = "memtree_hook_erase_tests.rs"]
mod memtree_hook_erase_tests;

#[cfg(test)]
#[path = "memtree_hook_split_tests.rs"]
mod memtree_hook_split_tests;
