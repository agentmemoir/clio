// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that the MemTree reads follow the erasures
//! the store records, also the ones the tree in memory was not told of.
//!
//! ## Owns
//! - `memtree_query` and `memtree_get` after an erasure that ran through the store,
//!   which the reads pass to `memtree_tools_forest`
//! - The nodes of other items, stored or not, that stay answered
//!
//! ## Does not own
//! - What the engine stores after an erasure (`memtree_hook_erase_tests`)
//!
//! ## Boundary
//!
//! A new read that answers from the tree in memory should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::{MemForest, MemTreeNode, MemTreeQueryFilter};
use crate::memtree_maint::{MemTreeMaint, SharedMemForest};
use crate::memtree_tools::memtree_tools_tests::{BANK, item};
use crate::memtree_tools::{memtree_get, memtree_query};
use clio_store::{ComplianceStore, LocalDevKms, SqliteStore, Store, SubjectEraseSpec};
use clio_types::{ErrorCode, ToolResult};
use std::sync::{Arc, Mutex};

/// A process that holds a bank in memory, over a store another process can reach.
struct Server {
    store: Arc<SqliteStore>,
    forest: SharedMemForest,
    leaves: Arc<LeafIndex>,
    maint: Arc<MemTreeMaint>,
}

impl Server {
    /// `flushes` says whether the tree stores its rows.
    fn new(flushes: bool) -> Self {
        let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("store");
        let store = Arc::new(store);
        let forest: SharedMemForest = Arc::new(Mutex::new(MemForest::new()));
        let leaves = Arc::new(LeafIndex::new());
        let (held, index) = (Arc::clone(&forest), Arc::clone(&leaves));
        let maint = if flushes {
            MemTreeMaint::with_store(held, index, Arc::clone(&store) as Arc<dyn Store>)
        } else {
            MemTreeMaint::new(held, index)
        };
        Self {
            store,
            forest,
            leaves,
            maint,
        }
    }

    /// Store an item whose id is also in its subject and its text, and attach it.
    fn attach(&self, id: &str) {
        let mut item = item(id);
        item.subject_id = format!("subject-{id}");
        item.gist = Some(format!("text of {id}"));
        self.store.create_memory_item(&item, "agent").expect("item");
        self.leaves.publish(item);
        self.maint
            .on_leaf_attached(MaintenanceSignal::leaf_attached(id, BANK));
    }

    /// Erase the subject of an item through the store, without telling the tree.
    fn erase(&self, id: &str) {
        self.store
            .erase_subject(&SubjectEraseSpec {
                bank_id: BANK,
                subject_id: &format!("subject-{id}"),
                request_id: &format!("request-{id}"),
                legal_basis: "GDPR_ART_17",
                reason_code: "COMPLIANCE_CRYPTO_SHRED",
                deleted_at: "2026-06-02T00:00:00Z",
                salt: &[7; 16],
                slot: None,
                banks: None,
            })
            .expect("erase");
    }

    fn leaf_id(&self, id: &str) -> String {
        let forest = self.forest.lock().expect("forest");
        let tree = forest.tree(BANK).expect("tree");
        tree.leaf_node_id_for_item(id).expect("leaf").to_owned()
    }

    fn root(&self) -> MemTreeNode {
        let forest = self.forest.lock().expect("forest");
        let tree = forest.tree(BANK).expect("tree");
        let root = tree.root_id().expect("root");
        tree.get(root).expect("root node").clone()
    }

    fn query(&self) -> Vec<MemTreeNode> {
        let filter = MemTreeQueryFilter::default();
        match memtree_query(&*self.store, &self.forest, BANK, &filter) {
            ToolResult::Ok { data, .. } => data,
            ToolResult::Err { message, .. } => panic!("{message}"),
        }
    }

    fn get(&self, node_id: &str) -> Result<MemTreeNode, ErrorCode> {
        match memtree_get(&*self.store, &self.forest, BANK, node_id) {
            ToolResult::Ok { data, .. } => Ok(data),
            ToolResult::Err { code, .. } => Err(code),
        }
    }
}

fn texts(nodes: &[MemTreeNode]) -> String {
    let texts: Vec<&str> = nodes
        .iter()
        .filter_map(|node| node.summary_gist.as_deref())
        .collect();
    texts.join("\n")
}

/// Two attached and summarized items, one of them erased afterwards.
fn after_an_erasure(flushes: bool) -> (Server, String) {
    let server = Server::new(flushes);
    server.attach("alpha");
    server.attach("beta");
    server.maint.refresh_bank(BANK);
    assert!(texts(&server.query()).contains("text of alpha"));
    let alpha = server.leaf_id("alpha");
    server.erase("alpha");
    (server, alpha)
}

#[test]
fn reads_answer_no_erased_text_from_a_flushed_tree() {
    let (server, alpha) = after_an_erasure(true);

    let nodes = server.query();
    assert!(!texts(&nodes).contains("alpha"), "{}", texts(&nodes));
    assert!(texts(&nodes).contains("text of beta"));
    assert_eq!(server.get(&alpha), Err(ErrorCode::NotFound));
    let root = server.get(&server.root().id).expect("root");
    assert_eq!(root.summary_gist, None);
}

#[test]
fn unflushed_nodes_of_other_items_stay_answered_after_an_erasure() {
    let (server, alpha) = after_an_erasure(false);
    let root = server.root().id;

    let nodes = server.query();
    assert_eq!(texts(&nodes), "text of beta");
    assert!(nodes.iter().all(|node| node.id != alpha));
    let answered = nodes.iter().find(|node| node.id == root).expect("root");
    assert!(answered.dirty);
    assert!(server.root().dirty);
    assert_eq!(server.get(&alpha), Err(ErrorCode::NotFound));
    let beta = server.get(&server.leaf_id("beta")).expect("beta");
    assert_eq!(beta.summary_gist.as_deref(), Some("text of beta"));
    assert_eq!(server.get(&root).expect("root").summary_gist, None);
}

/// The tree has already counted the erasure when the leaf of the erased item is
/// placed, so the count alone does not tell.
#[test]
fn a_leaf_placed_after_its_erasure_was_counted_is_not_answered() {
    let (server, alpha) = after_an_erasure(false);
    {
        let mut forest = server.forest.lock().expect("forest");
        forest.tree_mut(BANK).seen_erasures = Some(1);
    }

    assert_eq!(
        server.get(&server.root().id).expect("root").summary_gist,
        None
    );
    assert_eq!(server.get(&alpha), Err(ErrorCode::NotFound));
    assert_eq!(texts(&server.query()), "text of beta");
}

#[test]
fn a_tree_that_was_never_checked_is_current_while_nothing_was_erased() {
    let server = Server::new(false);
    server.attach("alpha");
    server.attach("beta");
    server.maint.refresh_bank(BANK);

    let root = server.get(&server.root().id).expect("root");
    assert!(root.summary_gist.is_some());
    assert!(!root.dirty);
    assert!(server.query().contains(&root));
}
