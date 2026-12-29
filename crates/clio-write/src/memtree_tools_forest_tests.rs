// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that the MemTree reads follow the erasures
//! and discards the store records, also the ones the tree in memory was not told of.
//!
//! ## Owns
//! - `memtree_query` and `memtree_get` after an erasure or a discard that ran
//!   through the store, which the reads pass to `memtree_tools_forest`
//! - The nodes of other items, stored or not, that stay answered
//! - What a read marks and reads while the tree is behind, and a check that fails
//!
//! ## Does not own
//! - What the engine stores after an erasure (`memtree_hook_erase_tests`)
//!
//! ## Boundary
//!
//! A new read that answers from the tree in memory should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::hub_distill_test_support::CrashSeam;
use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::{MemForest, MemTreeNode, MemTreeQueryFilter};
use crate::memtree_maint::{MemTreeMaint, SharedMemForest};
use crate::memtree_tools::memtree_tools_tests::{BANK, item};
use crate::memtree_tools::{memtree_get, memtree_query};
use clio_store::{
    ComplianceStore, LocalDevKms, PostgresStore, ScopedSchema, SqliteStore, Store,
    SubjectEraseSpec, lock_pg_test,
};
use clio_types::{ErrorCode, MemoryItem, ToolResult};
use std::sync::{Arc, Mutex};

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

/// A process that holds a bank in memory, over a store another process can reach.
pub(super) struct Server {
    pub(super) store: Arc<dyn Store>,
    /// The same store, which runs the erasures.
    eraser: Arc<dyn ComplianceStore>,
    forest: SharedMemForest,
    leaves: Arc<LeafIndex>,
    pub(super) maint: Arc<MemTreeMaint>,
}

impl Server {
    /// `flushes` says whether the tree stores its rows.
    pub(super) fn new(flushes: bool) -> Self {
        let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("store");
        Self::over(Arc::new(store), flushes)
    }

    pub(super) fn over<S: Store + ComplianceStore + 'static>(store: Arc<S>, flushes: bool) -> Self {
        let eraser = Arc::clone(&store) as Arc<dyn ComplianceStore>;
        let store: Arc<dyn Store> = store;
        let forest: SharedMemForest = Arc::new(Mutex::new(MemForest::new()));
        let leaves = Arc::new(LeafIndex::new());
        let (held, index) = (Arc::clone(&forest), Arc::clone(&leaves));
        let maint = if flushes {
            MemTreeMaint::with_store(held, index, Arc::clone(&store))
        } else {
            MemTreeMaint::new(held, index)
        };
        Self {
            store,
            eraser,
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
        self.publish(item);
    }

    /// Attach a stored item.
    pub(super) fn publish(&self, item: MemoryItem) {
        let id = item.id.clone();
        self.leaves.publish(item);
        self.maint
            .on_leaf_attached(MaintenanceSignal::leaf_attached(id, BANK));
    }

    /// Erase the subject of an item through the store, without telling the tree.
    fn erase(&self, id: &str) {
        self.eraser
            .erase_subject(&SubjectEraseSpec {
                bank_id: BANK,
                subject_id: &format!("subject-{id}"),
                request_id: &format!("request-{id}"),
                legal_basis: "GDPR_ART_17",
                reason_code: "COMPLIANCE_CRYPTO_SHRED",
                deleted_at: "2026-06-02T00:00:00Z",
                salt: &SALT[..],
                slot: None,
                banks: None,
            })
            .expect("erase");
    }

    /// Discard an item through the store, without telling the tree.
    pub(super) fn discard(&self, id: &str) {
        self.store
            .discard_item(BANK, id, "withdrawn", "2026-06-02T00:00:00Z", "agent")
            .expect("discard");
    }

    pub(super) fn leaf_id(&self, id: &str) -> String {
        let forest = self.forest.lock().expect("forest");
        let tree = forest.tree(BANK).expect("tree");
        tree.leaf_node_id_for_item(id).expect("leaf").to_owned()
    }

    pub(super) fn root(&self) -> MemTreeNode {
        let forest = self.forest.lock().expect("forest");
        let tree = forest.tree(BANK).expect("tree");
        let root = tree.root_id().expect("root");
        tree.get(root).expect("root node").clone()
    }

    pub(super) fn query(&self) -> Vec<MemTreeNode> {
        let filter = MemTreeQueryFilter::default();
        match memtree_query(&*self.store, &self.forest, BANK, &filter) {
            ToolResult::Ok { data, .. } => data,
            ToolResult::Err { message, .. } => panic!("{message}"),
        }
    }

    pub(super) fn get(&self, node_id: &str) -> Result<MemTreeNode, ErrorCode> {
        match memtree_get(&*self.store, &self.forest, BANK, node_id) {
            ToolResult::Ok { data, .. } => Ok(data),
            ToolResult::Err { code, .. } => Err(code),
        }
    }
}

pub(super) fn texts(nodes: &[MemTreeNode]) -> String {
    let texts: Vec<&str> = nodes
        .iter()
        .filter_map(|node| node.summary_gist.as_deref())
        .collect();
    texts.join("\n")
}

/// Two attached and summarized items, one of them erased afterwards.
fn after_an_erasure(flushes: bool) -> (Server, String) {
    erase_one_of_two(Server::new(flushes))
}

fn erase_one_of_two(server: Server) -> (Server, String) {
    remove_one_of_two(server, Server::erase)
}

fn remove_one_of_two(server: Server, remove: fn(&Server, &str)) -> (Server, String) {
    server.attach("alpha");
    server.attach("beta");
    server.maint.refresh_bank(BANK);
    assert!(texts(&server.query()).contains("text of alpha"));
    let alpha = server.leaf_id("alpha");
    remove(&server, "alpha");
    (server, alpha)
}

#[test]
fn reads_answer_no_discarded_text() {
    let (server, alpha) = remove_one_of_two(Server::new(true), Server::discard);
    assert_flushed_reads(&server, &alpha);
    let (server, alpha) = remove_one_of_two(Server::new(false), Server::discard);
    assert_unflushed_reads(&server, &alpha);
}

#[test]
fn the_next_write_builds_the_summaries_without_the_discarded_item() {
    let (server, alpha) = remove_one_of_two(Server::new(true), Server::discard);

    server.attach("gamma");
    server.maint.refresh_bank(BANK);

    let root = server.get(&server.root().id).expect("root");
    let summary = root.summary_gist.expect("summary");
    assert!(summary.contains("text of gamma"), "{summary}");
    assert!(!texts(&server.query()).contains("alpha"));
    assert_eq!(server.get(&alpha), Err(ErrorCode::NotFound));
}

#[test]
fn reads_answer_no_erased_text_from_a_flushed_tree() {
    let (server, alpha) = after_an_erasure(true);
    assert_flushed_reads(&server, &alpha);
}

fn assert_flushed_reads(server: &Server, alpha: &str) {
    let nodes = server.query();
    assert!(!texts(&nodes).contains("alpha"), "{}", texts(&nodes));
    assert!(texts(&nodes).contains("text of beta"));
    assert_eq!(server.get(alpha), Err(ErrorCode::NotFound));
    let root = server.get(&server.root().id).expect("root");
    assert_eq!(root.summary_gist, None);
}

#[test]
fn unflushed_nodes_of_other_items_stay_answered_after_an_erasure() {
    let (server, alpha) = after_an_erasure(false);
    assert_unflushed_reads(&server, &alpha);
}

fn assert_unflushed_reads(server: &Server, alpha: &str) {
    let root = server.root().id;

    let nodes = server.query();
    assert_eq!(texts(&nodes), "text of beta");
    assert!(nodes.iter().all(|node| node.id != alpha));
    let answered = nodes.iter().find(|node| node.id == root).expect("root");
    assert!(answered.dirty);
    assert!(server.root().dirty);
    assert_eq!(server.get(alpha), Err(ErrorCode::NotFound));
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

#[test]
fn a_node_a_read_marked_dirty_is_refreshed_by_the_next_wave() {
    let (server, _) = after_an_erasure(false);
    let root = server.root().id;
    server.query();

    assert!(server.maint.refresh_bank(BANK).contains(&root));
    assert!(!server.root().dirty);
}

#[test]
fn a_tree_that_is_behind_reads_no_row_twice() {
    let (server, _) = after_an_erasure(true);
    let seam = CrashSeam::new(Arc::clone(&server.store));
    let filter = MemTreeQueryFilter {
        limit: Some(1),
        ..Default::default()
    };

    let answered = memtree_query(&*seam, &server.forest, BANK, &filter);

    assert!(matches!(answered, ToolResult::Ok { data, .. } if data.len() == 1));
    assert_eq!(seam.node_reads(), 0);
}

#[test]
fn a_row_the_query_did_not_select_wins_over_the_copy_in_memory() {
    let (server, _) = after_an_erasure(true);
    let root = server.root().id;
    {
        let mut forest = server.forest.lock().expect("forest");
        let held = forest.tree_mut(BANK).node_mut(&root).expect("root node");
        held.task_id = Some("task-1".to_owned());
    }
    let filter = MemTreeQueryFilter {
        task_id: Some("task-1".to_owned()),
        ..Default::default()
    };

    let answered = memtree_query(&*server.store, &server.forest, BANK, &filter);

    assert!(
        matches!(
            answered,
            ToolResult::Err {
                code: ErrorCode::NotFound,
                ..
            }
        ),
        "{answered:?}"
    );
}

#[test]
fn a_failing_erasure_check_answers_nothing_from_memory() {
    let (server, _) = after_an_erasure(false);
    let seam = CrashSeam::new(Arc::clone(&server.store));
    seam.fail_erasure_reads();
    let filter = MemTreeQueryFilter::default();

    let queried = memtree_query(&*seam, &server.forest, BANK, &filter);
    let got = memtree_get(&*seam, &server.forest, BANK, &server.root().id);

    assert!(
        matches!(
            queried,
            ToolResult::Err {
                code: ErrorCode::StorageBusy,
                ..
            }
        ),
        "{queried:?}"
    );
    assert!(
        matches!(
            got,
            ToolResult::Err {
                code: ErrorCode::StorageBusy,
                ..
            }
        ),
        "{got:?}"
    );
}

/// The same reads over PostgreSQL, whose erasure and row queries are its own.
#[test]
fn reads_answer_no_erased_text_over_postgres() {
    assert_no_removed_text_over_postgres(Server::erase);
}

#[test]
fn reads_answer_no_discarded_text_over_postgres() {
    assert_no_removed_text_over_postgres(Server::discard);
}

fn assert_no_removed_text_over_postgres(remove: fn(&Server, &str)) {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the memtree erasure read test") else {
        return;
    };
    let _guard = lock_pg_test();
    for flushes in [true, false] {
        let schema = ScopedSchema::new(&url);
        let store = PostgresStore::open(schema.url(), Arc::new(LocalDevKms::new())).expect("store");
        let (server, alpha) = remove_one_of_two(Server::over(Arc::new(store), flushes), remove);
        if flushes {
            assert_flushed_reads(&server, &alpha);
        } else {
            assert_unflushed_reads(&server, &alpha);
        }
    }
}
