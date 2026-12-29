// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that the stored MemTree of a bank stays
//! one tree while several processes write to it, on SQLite and Postgres.
//!
//! ## Owns
//! - A new process that continues the stored tree
//! - Processes that write in turn, or at the same time
//! - The rows an earlier release left, and an erasure another process ran
//!
//! ## Does not own
//! - What one process stores (`memtree_hook_tests`)
//! - Erasures against a tree one process holds (`memtree_hook_erase_tests`)
//!
//! ## Boundary
//!
//! A new way to change a stored tree should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::{DEFAULT_FANOUT, MemForest};
use crate::memtree_maint::MemTreeMaint;
use crate::memtree_tools::consolidate_tool;
use clio_config::retention::ResolvedRetention;
use clio_store::{
    ComplianceStore, LocalDevKms, MemTreeNodeRecord, MemTreeQuery, PostgresStore, ScopedSchema,
    SqliteStore, Store, SubjectEraseSpec, lock_pg_test,
};
use clio_types::{EpisodicType, EpistemicKind, ItemKind, MemoryItem, ToolResult};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

const STAMP: &str = "2026-06-01T00:00:00Z";

trait Backend: Store + ComplianceStore + 'static {}
impl<S: Store + ComplianceStore + 'static> Backend for S {}

/// One process over the store: it starts with no tree in memory.
struct Process<S> {
    store: Arc<S>,
    leaves: Arc<LeafIndex>,
    maint: Arc<MemTreeMaint>,
}

impl<S: Backend> Process<S> {
    fn start(store: &Arc<S>) -> Self {
        let leaves = Arc::new(LeafIndex::new());
        let maint = MemTreeMaint::with_store(
            Arc::new(Mutex::new(MemForest::new())),
            Arc::clone(&leaves),
            Arc::clone(store) as Arc<dyn Store>,
        );
        Self {
            store: Arc::clone(store),
            leaves,
            maint,
        }
    }

    /// Store the item `id`, whose text names it, and attach its leaf.
    fn write(&self, bank: &str, id: &str) {
        let item = MemoryItem {
            id: id.into(),
            bank_id: bank.into(),
            subject_id: format!("subject-{id}"),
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
            valid_from: STAMP.into(),
            valid_until: None,
            tx_from: STAMP.into(),
            tx_until: None,
            created_at: STAMP.into(),
            updated_at: STAMP.into(),
            context: None,
        };
        self.store.create_memory_item(&item, "agent").expect("item");
        self.leaves.publish(item);
        self.maint
            .on_leaf_attached(MaintenanceSignal::leaf_attached(id, bank));
        assert_eq!(self.maint.persist_failures(), (0, None));
    }
}

fn ids(bank: &str, count: usize) -> Vec<String> {
    (0..count).map(|n| format!("{bank}-{n:02}")).collect()
}

fn rows(store: &dyn Store, bank: &str) -> Vec<MemTreeNodeRecord> {
    let query = MemTreeQuery {
        bank_id: bank.into(),
        limit: Some(1000),
        ..MemTreeQuery::default()
    };
    store.query_memtree_nodes(&query).expect("rows")
}

/// The item ids of the stored leaves of `bank`, after a check that the stored rows
/// are one tree: one root, the `child_ids` of a node are the nodes that name it as
/// parent, at most eight of them, and every node is under the root.
fn stored_leaves(store: &dyn Store, bank: &str) -> Vec<String> {
    let rows = rows(store, bank);
    let mut named: BTreeMap<&str, BTreeSet<&str>> = rows
        .iter()
        .map(|row| (row.id.as_str(), BTreeSet::new()))
        .collect();
    let mut under = Vec::new();
    for row in &rows {
        match row.parent_id.as_deref() {
            None => under.push(row.id.as_str()),
            Some(parent) => {
                let children = named.get_mut(parent);
                let children = children.unwrap_or_else(|| panic!("{parent} is not stored"));
                children.insert(&row.id);
            }
        }
    }
    assert_eq!(under.len(), 1, "one root: {rows:#?}");
    for row in &rows {
        let listed: BTreeSet<&str> = row.child_ids.iter().map(String::as_str).collect();
        assert_eq!(
            listed.len(),
            row.child_ids.len(),
            "{}: a child twice",
            row.id
        );
        assert_eq!(
            listed,
            named[row.id.as_str()],
            "children of {}: {rows:#?}",
            row.id
        );
        assert!(listed.len() <= DEFAULT_FANOUT, "{}: {listed:?}", row.id);
    }
    let mut next = 0;
    while next < under.len() {
        let children = &named[under[next]];
        under.extend(children);
        next += 1;
    }
    assert_eq!(under.len(), rows.len(), "every node is under the root");
    let mut items: Vec<String> = rows.iter().filter_map(|row| row.item_id.clone()).collect();
    items.sort_unstable();
    items
}

fn texts(store: &dyn Store, bank: &str) -> String {
    let texts: Vec<String> = rows(store, bank)
        .into_iter()
        .filter_map(|row| row.summary_gist)
        .collect();
    texts.join("\n")
}

fn each_new_process_continues_the_tree<S: Backend>(store: &Arc<S>, bank: &str) {
    let ids = ids(bank, 12);
    for id in &ids {
        Process::start(store).write(bank, id);
    }
    assert_eq!(stored_leaves(store.as_ref(), bank), ids);
}

fn processes_that_write_in_turn_keep_one_tree<S: Backend>(store: &Arc<S>, bank: &str) {
    let processes = [Process::start(store), Process::start(store)];
    let ids = ids(bank, 20);
    for (n, id) in ids.iter().enumerate() {
        processes[n % 2].write(bank, id);
        assert_eq!(stored_leaves(store.as_ref(), bank), ids[..=n]);
    }
    // The first process has not seen the last write of the second.
    processes[0].maint.refresh_bank(bank);
    assert_eq!(stored_leaves(store.as_ref(), bank), ids);
    let dirty: Vec<_> = rows(store.as_ref(), bank)
        .into_iter()
        .filter(|row| row.dirty)
        .collect();
    assert!(dirty.is_empty(), "{dirty:#?}");
    assert_eq!(processes[0].maint.persist_failures(), (0, None));
}

/// A row as an earlier release stored it: a counter of one process names the node.
fn old_row(
    bank: &str,
    name: &str,
    parent: Option<&str>,
    item: Option<&str>,
    children: &[&str],
    depth: i32,
) -> MemTreeNodeRecord {
    let id = |name: &str| format!("{bank}:{name}");
    MemTreeNodeRecord {
        id: id(name),
        bank_id: bank.into(),
        parent_id: parent.map(id),
        item_id: item.map(|item| format!("{bank}-{item}")),
        depth,
        interval_start: STAMP.into(),
        interval_end: STAMP.into(),
        child_ids: children.iter().copied().map(id).collect(),
        summary_gist: item.map(|item| format!("text of {bank}-{item}")),
        dirty: item.is_none(),
        generation: 1,
        refreshing: false,
        task_id: None,
        last_error: None,
        created_at: STAMP.into(),
        updated_at: STAMP.into(),
    }
}

/// A process wrote a tree of two levels, and a later one stored its own root and
/// first leaf over it: a leaf the root no longer lists, and a second root.
fn rows_of_an_earlier_release_stay<S: Backend>(store: &Arc<S>, bank: &str) {
    let old = [
        old_row(bank, "int:2", None, None, &["leaf:1"], 1),
        old_row(bank, "leaf:1", Some("int:2"), Some("a"), &[], 0),
        old_row(bank, "leaf:3", Some("int:2"), Some("b"), &[], 0),
        old_row(bank, "int:12", None, None, &["int:2", "int:10"], 2),
        old_row(bank, "int:10", Some("int:12"), None, &["leaf:9"], 1),
        old_row(bank, "leaf:9", Some("int:10"), Some("c"), &[], 0),
    ];
    for row in &old {
        assert!(store.upsert_memtree_node(row, 0).expect("seed"));
    }
    Process::start(store).write(bank, &format!("{bank}-d"));
    let items = ["a", "b", "c", "d"].map(|item| format!("{bank}-{item}"));
    assert_eq!(stored_leaves(store.as_ref(), bank), items);
    for row in &old {
        let kept = store.get_memtree_node(bank, &row.id).expect("row");
        assert_eq!(kept.map(|kept| kept.item_id), Some(row.item_id.clone()));
    }
}

fn an_erased_item_stays_out_of_a_loaded_tree<S: Backend>(store: &Arc<S>, bank: &str) {
    let [erased, kept, later_item, last] = ["erased", "kept", "later", "last"];
    let [erased, kept, later_item, last] =
        [erased, kept, later_item, last].map(|item| format!("{bank}-{item}"));
    let holder = Process::start(store);
    holder.write(bank, &erased);
    holder.write(bank, &kept);
    holder.maint.refresh_bank(bank);
    assert!(texts(store.as_ref(), bank).contains(&format!("| text of {kept}")));
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: bank,
            subject_id: &format!("subject-{erased}"),
            request_id: &format!("request-{erased}"),
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: STAMP,
            salt: &SALT[..],
            slot: None,
            banks: None,
        })
        .expect("erase");

    let later = Process::start(store);
    later.write(bank, &later_item);
    later.maint.refresh_bank(bank);
    let expected = [kept.clone(), later_item.clone()];
    assert_eq!(stored_leaves(store.as_ref(), bank), expected);
    let stored = texts(store.as_ref(), bank);
    assert!(!stored.contains(&erased), "{stored}");

    // The process that attached the erased leaf stores none of it.
    holder.write(bank, &last);
    holder.maint.refresh_bank(bank);
    let expected = [kept.clone(), last, later_item];
    assert_eq!(stored_leaves(store.as_ref(), bank), expected);
    let stored = texts(store.as_ref(), bank);
    assert!(!stored.contains(&erased), "{stored}");
    assert!(stored.contains(&kept), "{stored}");
}

fn processes_that_write_at_the_same_time_lose_no_leaf<S: Backend>(store: &Arc<S>, bank: &str) {
    let ids = ids(bank, 24);
    std::thread::scope(|scope| {
        for chunk in ids.chunks(6) {
            scope.spawn(move || {
                let process = Process::start(store);
                for id in chunk {
                    process.write(bank, id);
                }
            });
        }
    });
    assert_eq!(stored_leaves(store.as_ref(), bank), ids);
}

fn sqlite() -> Arc<SqliteStore> {
    let kms = Arc::new(LocalDevKms::new());
    Arc::new(SqliteStore::open_in_memory(kms).expect("store"))
}

#[test]
fn each_new_process_continues_the_tree_on_sqlite() {
    each_new_process_continues_the_tree(&sqlite(), "restart-new");
}

#[test]
fn processes_that_write_in_turn_keep_one_tree_on_sqlite() {
    processes_that_write_in_turn_keep_one_tree(&sqlite(), "restart-turns");
}

#[test]
fn rows_of_an_earlier_release_stay_on_sqlite() {
    rows_of_an_earlier_release_stay(&sqlite(), "restart-old");
}

#[test]
fn an_erased_item_stays_out_of_a_loaded_tree_on_sqlite() {
    an_erased_item_stays_out_of_a_loaded_tree(&sqlite(), "restart-erased");
}

#[test]
fn processes_that_write_at_the_same_time_lose_no_leaf_on_sqlite() {
    processes_that_write_at_the_same_time_lose_no_leaf(&sqlite(), "restart-parallel");
}

#[test]
fn a_new_process_forces_a_refresh_of_the_stored_tree_on_sqlite() {
    let store = sqlite();
    let bank = "restart-force";
    let writer = Process::start(&store);
    for id in &ids(bank, 3) {
        writer.write(bank, id);
    }
    writer.maint.refresh_bank(bank);

    let ToolResult::Ok { data, .. } = consolidate_tool(
        &Process::start(&store).maint,
        None,
        None,
        bank,
        ResolvedRetention::default(),
        true,
        true,
    ) else {
        panic!("consolidate should succeed");
    };
    assert_eq!(data.refreshed.len(), 1, "the root: {:?}", data.refreshed);
}

#[test]
fn the_stored_tree_stays_one_tree_over_postgres() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the memtree restart test") else {
        return;
    };
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&url);
    let kms = Arc::new(LocalDevKms::new());
    let store = Arc::new(PostgresStore::open(schema.url(), kms).expect("store"));
    each_new_process_continues_the_tree(&store, "restart-new");
    processes_that_write_in_turn_keep_one_tree(&store, "restart-turns");
    rows_of_an_earlier_release_stay(&store, "restart-old");
    an_erased_item_stays_out_of_a_loaded_tree(&store, "restart-erased");
    processes_that_write_at_the_same_time_lose_no_leaf(&store, "restart-parallel");
}
