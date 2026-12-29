// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that loading the stored MemTree of a
//! bank adds the leaves its stored items lack, on SQLite and Postgres.
//!
//! ## Owns
//! - Items stored without a leaf, and the items that get none: erased, discarded
//!   or unreadable ones
//! - A bank with more such items than one pass takes
//!
//! ## Does not own
//! - A tree that several processes write (`memtree_hook_restart_tests`)
//!
//! ## Boundary
//!
//! A new kind of item that gets or does not get a leaf should add a case here.
//!
//! Test-only. Never compiled into production builds.

use super::BACKFILL_BATCH;
use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::MemForest;
use crate::memtree_maint::MemTreeMaint;
use crate::memtree_tools::consolidate_tool;
use clio_config::retention::ResolvedRetention;
use clio_store::{
    ComplianceStore, LocalDevKms, MemTreeNodeRecord, MemTreeQuery, PostgresStore, ScopedSchema,
    SqliteStore, Store, SubjectEraseSpec, lock_pg_test,
};
use clio_types::{AmError, EpisodicType, EpistemicKind, ItemKind, MemoryItem, ToolResult};
use std::sync::{Arc, Mutex};

const STAMP: &str = "2026-06-01T00:00:00Z";

trait Backend: Store + ComplianceStore + 'static {
    fn sql(&self, sql: &str) -> Result<(), AmError>;
}

impl Backend for SqliteStore {
    fn sql(&self, sql: &str) -> Result<(), AmError> {
        self.test_execute(sql)
    }
}

impl Backend for PostgresStore {
    fn sql(&self, sql: &str) -> Result<(), AmError> {
        self.test_execute(sql)
    }
}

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

    /// Store the item `id` and attach its leaf.
    fn write(&self, bank: &str, id: &str) {
        let item = stored(self.store.as_ref(), bank, id);
        self.leaves.publish(item);
        self.maint
            .on_leaf_attached(MaintenanceSignal::leaf_attached(id, bank));
        assert_eq!(self.maint.persist_failures(), (0, None));
    }
}

/// Store the item `id`, whose text names it, and no leaf: what a process leaves
/// that ends before its attach is stored.
fn stored(store: &dyn Store, bank: &str, id: &str) -> MemoryItem {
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
    store.create_memory_item(&item, "agent").expect("item");
    item
}

/// The item ids of the stored leaves of `bank`, sorted, after a check that each
/// leaf holds the text of its item and that the rows have one root.
fn leaf_items(store: &dyn Store, bank: &str) -> Vec<String> {
    let query = MemTreeQuery {
        bank_id: bank.into(),
        limit: Some(1000),
        ..MemTreeQuery::default()
    };
    let rows: Vec<MemTreeNodeRecord> = store.query_memtree_nodes(&query).expect("rows");
    let roots = rows.iter().filter(|row| row.parent_id.is_none()).count();
    assert_eq!(roots, usize::from(!rows.is_empty()), "{rows:#?}");
    let mut items = Vec::new();
    for row in rows {
        if let Some(item) = row.item_id {
            assert_eq!(row.summary_gist, Some(format!("text of {item}")));
            items.push(item);
        }
    }
    items.sort_unstable();
    items
}

fn named<const N: usize>(bank: &str, names: [&str; N]) -> [String; N] {
    names.map(|name| format!("{bank}-{name}"))
}

fn a_load_adds_the_missing_leaves_once<S: Backend>(store: &Arc<S>, bank: &str) {
    let [a, b, c, new, next] = named(bank, ["a", "b", "c", "new", "next"]);
    for id in [&a, &b, &c] {
        stored(store.as_ref(), bank, id);
    }
    Process::start(store).write(bank, &new);
    let expected = [a.clone(), b.clone(), c.clone(), new.clone()];
    assert_eq!(leaf_items(store.as_ref(), bank), expected);

    Process::start(store).write(bank, &next);
    assert_eq!(leaf_items(store.as_ref(), bank), [a, b, c, new, next]);
}

fn erased_and_discarded_items_get_no_leaf<S: Backend>(store: &Arc<S>, bank: &str) {
    let [erased, discarded, kept, new] = named(bank, ["erased", "discarded", "kept", "new"]);
    for id in [&erased, &discarded, &kept] {
        stored(store.as_ref(), bank, id);
    }
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: bank,
            subject_id: &format!("subject-{erased}"),
            request_id: &format!("request-{erased}"),
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: STAMP,
            salt: b"0123456789abcdef",
            slot: None,
            banks: None,
        })
        .expect("erase");
    store
        .discard_item(bank, &discarded, "withdrawn", STAMP, "agent")
        .expect("discard");

    Process::start(store).write(bank, &new);
    assert_eq!(leaf_items(store.as_ref(), bank), [kept, new]);
}

fn an_unreadable_item_does_not_stop_the_others<S: Backend>(store: &Arc<S>, bank: &str) {
    let [damaged, kept, new] = named(bank, ["damaged", "kept", "new"]);
    for id in [&damaged, &kept] {
        stored(store.as_ref(), bank, id);
    }
    let damage = format!("UPDATE items SET content_ciphertext = 'damaged' WHERE id = '{damaged}'");
    store.sql(&damage).expect("damage");

    Process::start(store).write(bank, &new);
    assert_eq!(leaf_items(store.as_ref(), bank), [kept, new]);
}

/// One pass takes a bounded number of items. The writes that follow in the same
/// process take the rest.
fn later_passes_take_what_one_pass_leaves<S: Backend>(store: &Arc<S>, bank: &str) {
    let lost = BACKFILL_BATCH + 5;
    for n in 0..lost {
        stored(store.as_ref(), bank, &format!("{bank}-{n:03}"));
    }
    let process = Process::start(store);
    process.write(bank, &format!("{bank}-new"));
    assert_eq!(leaf_items(store.as_ref(), bank).len(), BACKFILL_BATCH + 1);
    process.write(bank, &format!("{bank}-next"));
    assert_eq!(leaf_items(store.as_ref(), bank).len(), lost + 2);
}

fn a_forced_consolidate_adds_the_missing_leaves<S: Backend>(store: &Arc<S>, bank: &str) {
    let [a, b] = named(bank, ["a", "b"]);
    for id in [&a, &b] {
        stored(store.as_ref(), bank, id);
    }
    let maint = Process::start(store).maint;
    let retention = ResolvedRetention::default();
    let outcome = consolidate_tool(&maint, None, None, bank, retention, true, true);
    assert!(matches!(outcome, ToolResult::Ok { .. }), "{outcome:?}");
    assert_eq!(leaf_items(store.as_ref(), bank), [a, b]);
}

fn sqlite() -> Arc<SqliteStore> {
    let kms = Arc::new(LocalDevKms::new());
    Arc::new(SqliteStore::open_in_memory(kms).expect("store"))
}

#[test]
fn a_load_adds_the_missing_leaves_once_on_sqlite() {
    a_load_adds_the_missing_leaves_once(&sqlite(), "lost-once");
}

#[test]
fn erased_and_discarded_items_get_no_leaf_on_sqlite() {
    erased_and_discarded_items_get_no_leaf(&sqlite(), "lost-erased");
}

#[test]
fn an_unreadable_item_does_not_stop_the_others_on_sqlite() {
    an_unreadable_item_does_not_stop_the_others(&sqlite(), "lost-damaged");
}

#[test]
fn later_passes_take_what_one_pass_leaves_on_sqlite() {
    later_passes_take_what_one_pass_leaves(&sqlite(), "lost-many");
}

#[test]
fn a_forced_consolidate_adds_the_missing_leaves_on_sqlite() {
    a_forced_consolidate_adds_the_missing_leaves(&sqlite(), "lost-force");
}

#[test]
fn missing_leaves_are_added_over_postgres() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the memtree backfill test") else {
        return;
    };
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&url);
    let kms = Arc::new(LocalDevKms::new());
    let store = Arc::new(PostgresStore::open(schema.url(), kms).expect("store"));
    a_load_adds_the_missing_leaves_once(&store, "lost-once");
    erased_and_discarded_items_get_no_leaf(&store, "lost-erased");
    an_unreadable_item_does_not_stop_the_others(&store, "lost-damaged");
    later_passes_take_what_one_pass_leaves(&store, "lost-many");
    a_forced_consolidate_adds_the_missing_leaves(&store, "lost-force");
}
