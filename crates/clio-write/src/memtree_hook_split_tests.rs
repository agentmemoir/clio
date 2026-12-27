// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of a split between two refreshes: both
//! halves get a summary again, in the tree and in the store.
//!
//! ## Owns
//! - Root and non-root splits, through both ways a leaf gets into the tree
//! - A split whose leaf is gone before its signal arrives
//! - The stored parent of every node a split moved
//!
//! ## Does not own
//! - What a split moves (`memtree_attach_tests`)
//! - The rows of one attach (`memtree_hook_tests`)
//!
//! ## Boundary
//!
//! Changes to which nodes a signal queues should normally require changes here.
//! Changes to the summary text should not require changes here.
//!
//! Test-only. Never compiled into production builds.

use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::{AttachLeaf, MemForest};
use crate::memtree_maint::MemTreeMaint;
use clio_store::{LocalDevKms, SqliteStore, Store};
use clio_types::{EpisodicType, EpistemicKind, ItemKind, MemoryItem};
use std::sync::{Arc, Mutex};

const BANK: &str = "hook-split-bank";
/// The fourth leaf splits the root, the sixth a node below it, and the tenth the
/// root again.
const FANOUT: usize = 3;
const LEAVES: usize = 14;

struct Engine {
    store: Arc<SqliteStore>,
    forest: Arc<Mutex<MemForest>>,
    leaves: Arc<LeafIndex>,
    maint: Arc<MemTreeMaint>,
}

impl Engine {
    fn new() -> Self {
        let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("store");
        let store = Arc::new(store);
        let forest = Arc::new(Mutex::new(MemForest::with_fanout(FANOUT)));
        let leaves = Arc::new(LeafIndex::new());
        let maint = MemTreeMaint::with_store(
            Arc::clone(&forest),
            Arc::clone(&leaves),
            Arc::clone(&store) as Arc<dyn Store>,
        );
        Self {
            store,
            forest,
            leaves,
            maint,
        }
    }

    /// Publish leaf `n`, which is later in time than every leaf before it.
    fn publish(&self, n: usize) -> String {
        let id = format!("item-{n:02}");
        let at = format!("2026-06-{n:02}T00:00:00Z");
        self.leaves.publish(MemoryItem {
            id: id.clone(),
            bank_id: BANK.into(),
            subject_id: "subject-split".into(),
            kind: ItemKind::Episodic,
            category: None,
            episodic_type: Some(EpisodicType::Gist),
            epistemic_kind: EpistemicKind::Fact,
            source_type: None,
            confidence: None,
            admission_score: Some(0.7),
            source_ref: None,
            snapshot: None,
            gist: Some(format!("text of {id}")),
            valid_from: at.clone(),
            valid_until: None,
            tx_from: at.clone(),
            tx_until: None,
            created_at: at.clone(),
            updated_at: at,
            context: None,
        });
        id
    }

    /// Place a leaf as a write path does, before it sends the signal.
    fn place(&self, n: usize) -> String {
        let id = self.publish(n);
        let at = format!("2026-06-{n:02}T00:00:00Z");
        let mut forest = self.forest.lock().unwrap();
        forest
            .tree_mut(BANK)
            .attach_leaf(AttachLeaf {
                item_id: id.clone(),
                bank_id: BANK.into(),
                interval_start: at.clone(),
                interval_end: at,
                gist: Some(format!("text of {id}")),
                task_id: None,
            })
            .expect("attach");
        id
    }

    fn signal(&self, id: &str) {
        self.maint
            .on_leaf_attached(MaintenanceSignal::leaf_attached(id, BANK));
    }

    fn assert_stored_as_held(&self, when: &str) {
        let forest = self.forest.lock().unwrap();
        for node in forest.tree(BANK).expect("tree").nodes.values() {
            let row = self.store.get_memtree_node(BANK, &node.id).unwrap();
            let row = row.unwrap_or_else(|| panic!("{} is stored {when}", node.id));
            assert_eq!(
                (&row.parent_id, &row.summary_gist, row.dirty),
                (&node.parent_id, &node.summary_gist, node.dirty),
                "{} {when}",
                node.id
            );
        }
    }

    /// Refresh, and check that no node is left without a current summary.
    fn refresh(&self, when: &str) {
        self.maint.refresh_bank(BANK);
        for node in self
            .forest
            .lock()
            .unwrap()
            .tree(BANK)
            .unwrap()
            .nodes
            .values()
        {
            let gist = node.summary_gist.as_deref();
            assert!(
                !node.dirty && gist.is_some_and(|gist| !gist.contains('?')),
                "{} {when}: dirty {}, {gist:?}",
                node.id,
                node.dirty
            );
        }
        self.assert_stored_as_held(when);
    }

    fn root(&self) -> Option<String> {
        let forest = self.forest.lock().unwrap();
        forest.tree(BANK)?.root_id().map(str::to_owned)
    }
}

/// Refresh after every leaf, so each split finds the queue empty.
fn both_halves_get_a_summary_again(attach: impl Fn(&Engine, usize) -> String) {
    let engine = Engine::new();
    let mut roots = Vec::new();
    for n in 1..=LEAVES {
        let id = attach(&engine, n);
        engine.signal(&id);
        engine.assert_stored_as_held(&format!("after leaf {n}"));
        engine.refresh(&format!("after the refresh of leaf {n}"));
        roots.push(engine.root());
    }
    roots.dedup();
    assert_eq!(roots.len(), 3, "the root split twice: {roots:?}");
}

#[test]
fn a_split_by_the_signal_gives_both_halves_a_summary_again() {
    both_halves_get_a_summary_again(Engine::publish);
}

#[test]
fn a_split_before_the_signal_gives_both_halves_a_summary_again() {
    both_halves_get_a_summary_again(Engine::place);
}

/// Several leaves can be placed before the first of their signals arrives.
#[test]
fn a_split_before_an_earlier_signal_is_queued_too() {
    let engine = Engine::new();
    for wave in [1..=5, 6..=7, 8..=LEAVES] {
        let when = format!("after leaves {wave:?}");
        let ids: Vec<_> = wave.map(|n| engine.place(n)).collect();
        for id in &ids {
            engine.signal(id);
        }
        engine.refresh(&when);
    }
}

#[test]
fn a_split_whose_leaf_is_gone_gives_both_halves_a_summary_again() {
    let engine = Engine::new();
    for n in 1..=3 {
        let id = engine.place(n);
        engine.signal(&id);
    }
    engine.refresh("before the split");

    let id = engine.place(4);
    engine.maint.detach_erased(BANK, std::slice::from_ref(&id));
    engine.signal(&id);

    engine.refresh("after the split");
}
