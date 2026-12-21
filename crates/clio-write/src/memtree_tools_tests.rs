// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the MemTree read-handler tests: which answer a
//! `memtree_query` / `memtree_get` call returns, and how it reports nothing.
//!
//! ## Owns
//! - Store-first reads, the merged forest answer, and cross-bank refusal
//! - The not-found shape of an empty query and of an unknown node, including
//!   the filters the message names
//! - The persist-failure count a `maintenance_status` response reports
//!
//! ## Does not own
//! - The handlers under test
//! - Attach / refresh behaviour (`memtree_tests`, `memtree_cov_tests`)
//!
//! ## Boundary
//!
//! Changes to how a read is answered should normally require changes here.
//! Changes to persistence timing should not require changes here.
//!
//! Test-only. Never compiled into production builds.

use crate::hub_distill::hub_distill_tests;
use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::{AttachLeaf, MemForest, MemTreeNode, MemTreeQueryFilter};
use crate::memtree_maint::MemTreeMaint;
use crate::memtree_tools::{
    ConsolidateAccept, consolidate_tool, maintenance_status, memtree_get, memtree_query,
};
use clio_config::retention::ResolvedRetention;
use clio_store::{LocalDevKms, SqliteStore, Store};
use clio_types::{
    Actor, Bank, EpisodicType, EpistemicKind, ErrorCode, ItemKind, MemoryItem, OpContext,
    ToolResult,
};
use std::sync::{Arc, Mutex};

const BANK: &str = "bank-durable";

fn item(id: &str) -> MemoryItem {
    MemoryItem {
        id: id.into(),
        bank_id: BANK.into(),
        subject_id: "subject-durable".into(),
        kind: ItemKind::Episodic,
        category: None,
        episodic_type: Some(EpisodicType::Gist),
        epistemic_kind: EpistemicKind::Fact,
        source_type: None,
        confidence: None,
        admission_score: Some(0.7),
        source_ref: None,
        snapshot: None,
        gist: Some("gist one".into()),
        valid_from: "2026-06-01T00:00:00Z".into(),
        valid_until: None,
        tx_from: "2026-06-01T00:00:00Z".into(),
        tx_until: None,
        created_at: "2026-06-01T00:00:00Z".into(),
        updated_at: "2026-06-01T00:00:00Z".into(),
        context: None,
    }
}

fn store() -> Arc<dyn Store> {
    let sqlite =
        SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("in-memory store");
    Arc::new(sqlite)
}

fn leaf(item_id: &str, bank: &str) -> AttachLeaf {
    AttachLeaf {
        item_id: item_id.into(),
        bank_id: bank.into(),
        interval_start: "2026-06-01T00:00:00Z".into(),
        interval_end: "2026-06-01T00:00:00Z".into(),
        gist: Some("gist one".into()),
        task_id: None,
    }
}

/// Publish one item, attach it through the real hook, and return its forest.
fn attached_durably(store: &Arc<dyn Store>) -> Arc<Mutex<MemForest>> {
    let leaves = Arc::new(LeafIndex::new());
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    let engine =
        MemTreeMaint::with_store(Arc::clone(&forest), Arc::clone(&leaves), Arc::clone(store));
    leaves.publish(item("item-1"));
    engine.on_leaf_attached(MaintenanceSignal::leaf_attached("item-1", BANK));
    forest
}

fn data(result: ToolResult<Vec<MemTreeNode>>) -> Vec<MemTreeNode> {
    match result {
        ToolResult::Ok { data, .. } => data,
        ToolResult::Err { message, .. } => panic!("{message}"),
    }
}

#[test]
fn query_answers_from_the_store_a_later_process_wrote() {
    let store = store();
    let _writer = attached_durably(&store);
    // A fresh process holds no tree for the bank: only the store can answer.
    let reader: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    let nodes = data(memtree_query(
        store.as_ref(),
        &reader,
        BANK,
        &MemTreeQueryFilter::default(),
    ));
    assert_eq!(nodes.len(), 2, "leaf + root from the store: {nodes:?}");
    assert!(
        nodes.iter().all(|n| n.bank_id == BANK),
        "every row is the bank's: {nodes:?}"
    );
}

#[test]
fn query_merges_stored_rows_with_a_node_only_this_process_holds() {
    let store = store();
    let forest = attached_durably(&store);
    // One id both sides hold: the forest copy is the fresher one.
    let shared_id = forest
        .lock()
        .unwrap()
        .tree(BANK)
        .and_then(|t| t.leaf_node_id_for_item("item-1"))
        .expect("placed leaf")
        .to_owned();
    forest
        .lock()
        .unwrap()
        .tree_mut(BANK)
        .node_mut(&shared_id)
        .expect("leaf node")
        .summary_gist = Some("fresher from the forest".into());
    // A node the store cannot hold, because this process never flushed it.
    let unflushed_id = forest
        .lock()
        .unwrap()
        .tree_mut(BANK)
        .attach_leaf(leaf("unflushed", BANK))
        .expect("second attach")
        .0;
    let nodes = data(memtree_query(
        store.as_ref(),
        &forest,
        BANK,
        &MemTreeQueryFilter::default(),
    ));
    let mut ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    ids.sort_unstable();
    let mut expected = [shared_id.as_str(), unflushed_id.as_str()];
    expected.sort_unstable();
    assert!(
        expected.iter().all(|id| ids.contains(id)),
        "the stored rows and the unflushed node are all present: {ids:?}"
    );
    assert!(
        ids.len() > expected.len(),
        "the stored root is not suppressed by the merge: {ids:?}"
    );
    let shared = nodes
        .iter()
        .find(|n| n.id == shared_id)
        .expect("the id both sides hold");
    assert_eq!(
        shared.summary_gist.as_deref(),
        Some("fresher from the forest"),
        "the forest's copy of a shared id is the one returned"
    );
}

#[test]
fn query_falls_back_to_the_forest_for_an_unflushed_attach() {
    let store = store();
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    forest
        .lock()
        .unwrap()
        .tree_mut(BANK)
        .attach_leaf(leaf("item-1", BANK))
        .unwrap();
    let nodes = data(memtree_query(
        store.as_ref(),
        &forest,
        BANK,
        &MemTreeQueryFilter::default(),
    ));
    assert_eq!(nodes.len(), 2, "the forest's own attach: {nodes:?}");
}

#[test]
fn query_of_an_empty_bank_is_not_found() {
    let store = store();
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    match memtree_query(
        store.as_ref(),
        &forest,
        "bank-empty",
        &MemTreeQueryFilter::default(),
    ) {
        ToolResult::Err { code, message, .. } => {
            assert_eq!(code, ErrorCode::NotFound);
            assert!(message.contains("bank-empty"), "{message}");
            // No filter was applied, so the message claims none.
            assert!(!message.contains("matching"), "{message}");
        }
        ToolResult::Ok { .. } => panic!("an empty bank is not an empty success"),
    }
}

#[test]
fn query_of_a_bank_with_nothing_at_a_depth_names_every_filter() {
    let store = store();
    let _writer = attached_durably(&store);
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    let filter = MemTreeQueryFilter {
        depth: Some(7),
        task_id: Some("task-x".into()),
        time_start: Some("2030-01-01".into()),
        time_end: Some("2031-01-01".into()),
        ..Default::default()
    };
    match memtree_query(store.as_ref(), &forest, BANK, &filter) {
        ToolResult::Err { code, message, .. } => {
            assert_eq!(code, ErrorCode::NotFound);
            for named in ["depth 7", "task `task-x`", "2030-01-01", "2031-01-01"] {
                assert!(message.contains(named), "{named} in {message}");
            }
        }
        ToolResult::Ok { data, .. } => panic!("expected not found, got {} nodes", data.len()),
    }
}

#[test]
fn maintenance_status_reports_a_persist_failure() {
    let store = store();
    let leaves = Arc::new(LeafIndex::new());
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    let engine =
        MemTreeMaint::with_store(Arc::clone(&forest), Arc::clone(&leaves), Arc::clone(&store));
    // The store refuses a row with no bank, so this attach's rows never land:
    // a real persist failure the status surface has to report.
    let mut unbanked = item("item-1");
    unbanked.bank_id = String::new();
    leaves.publish(unbanked);
    engine.on_leaf_attached(MaintenanceSignal::leaf_attached("item-1", ""));
    match maintenance_status(&engine, BANK, None) {
        ToolResult::Ok { data, .. } => {
            assert_eq!(data.persist_failures, 1, "the failed upsert is counted");
            let last = data
                .last_persist_error
                .expect("the failure message survives");
            assert!(last.contains("bank"), "{last}");
        }
        ToolResult::Err { message, .. } => panic!("{message}"),
    }
}

#[test]
fn query_of_an_empty_time_range_names_the_range() {
    let store = store();
    let _writer = attached_durably(&store);
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    let filter = MemTreeQueryFilter {
        time_start: Some("2030-01-01".into()),
        time_end: Some("2031-01-01".into()),
        ..Default::default()
    };
    match memtree_query(store.as_ref(), &forest, BANK, &filter) {
        ToolResult::Err { code, message, .. } => {
            assert_eq!(code, ErrorCode::NotFound);
            assert!(message.contains(BANK), "{message}");
            assert!(
                message.contains("2030-01-01") && message.contains("2031-01-01"),
                "{message}"
            );
        }
        ToolResult::Ok { data, .. } => panic!("expected not found, got {} nodes", data.len()),
    }
}

#[test]
fn get_reads_a_stored_node_for_a_bank_the_forest_lacks() {
    let store = store();
    let _writer = attached_durably(&store);
    let leaf_id = store
        .query_memtree_nodes(&clio_store::MemTreeQuery {
            bank_id: BANK.into(),
            ..Default::default()
        })
        .expect("rows")
        .into_iter()
        .find(|r| r.item_id.as_deref() == Some("item-1"))
        .expect("persisted leaf")
        .id;
    let reader: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    match memtree_get(store.as_ref(), &reader, BANK, &leaf_id) {
        ToolResult::Ok { data, .. } => {
            assert_eq!(data.id, leaf_id);
            assert_eq!(data.depth, 0);
        }
        ToolResult::Err { message, .. } => panic!("{message}"),
    }
}

#[test]
fn get_falls_back_to_an_unflushed_forest_node() {
    let store = store();
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    let leaf_id = forest
        .lock()
        .unwrap()
        .tree_mut(BANK)
        .attach_leaf(leaf("item-1", BANK))
        .unwrap()
        .0;
    match memtree_get(store.as_ref(), &forest, BANK, &leaf_id) {
        ToolResult::Ok { data, .. } => assert_eq!(data.id, leaf_id),
        ToolResult::Err { message, .. } => panic!("{message}"),
    }
}

#[test]
fn get_of_an_unknown_node_is_not_found() {
    let store = store();
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    match memtree_get(store.as_ref(), &forest, BANK, "missing") {
        ToolResult::Err { code, message, .. } => {
            assert_eq!(code, ErrorCode::NotFound);
            assert!(message.contains("missing"), "{message}");
            assert!(message.contains(BANK), "{message}");
        }
        ToolResult::Ok { .. } => panic!("expected not found"),
    }
}

#[test]
fn get_refuses_a_node_of_another_bank() {
    let store = store();
    let forest = attached_durably(&store);
    let leaf_id = store
        .query_memtree_nodes(&clio_store::MemTreeQuery {
            bank_id: BANK.into(),
            ..Default::default()
        })
        .expect("rows")
        .into_iter()
        .find(|r| r.item_id.as_deref() == Some("item-1"))
        .expect("persisted leaf")
        .id;
    match memtree_get(store.as_ref(), &forest, "bank-other", &leaf_id) {
        ToolResult::Err { code, .. } => assert_eq!(code, ErrorCode::NotFound),
        ToolResult::Ok { .. } => panic!("cross-bank must fail closed"),
    }
}

#[test]
fn both_reads_require_a_bank() {
    let store = store();
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    match memtree_get(store.as_ref(), &forest, "", "x") {
        ToolResult::Err { code, .. } => assert_eq!(code, ErrorCode::MissingBank),
        ToolResult::Ok { .. } => panic!("expected missing bank"),
    }
    match memtree_query(store.as_ref(), &forest, "", &MemTreeQueryFilter::default()) {
        ToolResult::Err { code, .. } => assert_eq!(code, ErrorCode::MissingBank),
        ToolResult::Ok { .. } => panic!("expected missing bank"),
    }
}

/// A tree holding one attached leaf, owned by a maintenance engine.
fn maint_with_leaf(store: &Arc<dyn Store>) -> Arc<MemTreeMaint> {
    let leaves = Arc::new(LeafIndex::new());
    let forest: Arc<Mutex<MemForest>> = Arc::new(Mutex::new(MemForest::new()));
    let maint = MemTreeMaint::with_store(forest, Arc::clone(&leaves), Arc::clone(store));
    leaves.publish(item("item-1"));
    maint.on_leaf_attached(MaintenanceSignal::leaf_attached("item-1", BANK));
    maint
}

/// Mark every node of the bank dirty and refreshing, with one recorded error.
fn flag_every_node(maint: &MemTreeMaint) {
    let mut forest = maint.forest.lock().expect("forest");
    let ids: Vec<String> = forest
        .tree(BANK)
        .expect("tree")
        .query(&MemTreeQueryFilter {
            limit: Some(1000),
            ..Default::default()
        })
        .into_iter()
        .map(|n| n.id)
        .collect();
    for id in ids {
        let node = forest.tree_mut(BANK).node_mut(&id).expect("node");
        node.dirty = true;
        node.refreshing = true;
        node.last_error = Some("boom".into());
    }
}

fn accepted(result: ToolResult<ConsolidateAccept>) -> ConsolidateAccept {
    match result {
        ToolResult::Ok { data, .. } => data,
        ToolResult::Err { message, .. } => panic!("{message}"),
    }
}

fn operator() -> OpContext {
    OpContext::new(Bank::new(BANK), Actor::parse("agent").expect("actor"))
}

#[test]
fn consolidate_refuses_an_empty_bank() {
    let store = store();
    let maint = maint_with_leaf(&store);
    match consolidate_tool(
        &maint,
        None,
        None,
        "",
        ResolvedRetention::default(),
        false,
        true,
    ) {
        ToolResult::Err { code, .. } => assert_eq!(code, ErrorCode::MissingBank),
        ToolResult::Ok { .. } => panic!("an empty bank must be refused"),
    }
}

#[test]
fn consolidate_that_waits_reports_completion_without_a_hub_engine() {
    let store = store();
    let maint = maint_with_leaf(&store);
    let accept = accepted(consolidate_tool(
        &maint,
        None,
        None,
        BANK,
        ResolvedRetention::default(),
        false,
        true,
    ));
    assert_eq!(accept.status, "completed");
    assert_eq!(accept.hubs, "not_implemented");
    assert!(accept.job_id.starts_with("job-"), "{}", accept.job_id);
}

#[test]
fn a_forced_consolidate_refreshes_the_nodes_it_marked_dirty() {
    let store = store();
    let maint = maint_with_leaf(&store);
    let accept = accepted(consolidate_tool(
        &maint,
        None,
        None,
        BANK,
        ResolvedRetention::default(),
        true,
        true,
    ));
    assert_eq!(accept.status, "completed");
    assert!(
        !accept.refreshed.is_empty(),
        "the forced wave cleared nodes"
    );
}

#[test]
fn a_consolidate_with_a_hub_engine_reports_the_hub_summary() {
    let store = store();
    let maint = maint_with_leaf(&store);
    let sqlite =
        Arc::new(SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("sqlite"));
    let hub = Arc::new(hub_distill_tests::engine(&sqlite, 0.0, 2));
    let ctx = operator();
    let accept = accepted(consolidate_tool(
        &maint,
        Some(&hub),
        Some(&ctx),
        BANK,
        ResolvedRetention::default(),
        false,
        true,
    ));
    assert_eq!(accept.status, "completed");
    assert!(accept.hubs.starts_with("hub_distill"), "{}", accept.hubs);
}

#[test]
fn a_consolidate_without_a_wait_returns_at_once_and_its_wave_finishes() {
    let store = store();
    let maint = maint_with_leaf(&store);
    let hub = Arc::new(hub_distill_tests::engine(
        &Arc::new(SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("sqlite")),
        0.0,
        2,
    ));
    let ctx = operator();
    let accept = accepted(consolidate_tool(
        &maint,
        Some(&hub),
        Some(&ctx),
        BANK,
        ResolvedRetention::default(),
        false,
        false,
    ));
    assert_eq!(accept.status, "accepted");
    assert_eq!(accept.hubs, "hub_distill:pending");
    assert_eq!(accept.refreshed, Vec::<String>::new());
    maint.wait_for_quiescence();
    assert_eq!(maint.waves_in_flight(), 0);
}

#[test]
fn a_consolidate_without_a_wait_or_hub_reports_not_implemented() {
    let store = store();
    let maint = maint_with_leaf(&store);
    let accept = accepted(consolidate_tool(
        &maint,
        None,
        None,
        BANK,
        ResolvedRetention::default(),
        false,
        false,
    ));
    assert_eq!(accept.status, "accepted");
    assert_eq!(accept.hubs, "not_implemented");
    maint.wait_for_quiescence();
}

#[test]
fn status_for_an_item_lists_its_flagged_ancestors_and_error() {
    let store = store();
    let maint = maint_with_leaf(&store);
    flag_every_node(&maint);
    match maintenance_status(&maint, BANK, Some("item-1")) {
        ToolResult::Ok { data, .. } => {
            assert!(data.leaf_queryable, "the leaf is in the index");
            assert!(!data.dirty_ancestors.is_empty(), "{data:?}");
            assert!(!data.refreshing.is_empty(), "{data:?}");
            assert_eq!(data.last_error.as_deref(), Some("boom"));
            assert_eq!(data.item_id.as_deref(), Some("item-1"));
        }
        ToolResult::Err { message, .. } => panic!("{message}"),
    }
}

#[test]
fn status_for_an_unknown_item_has_no_ancestors_and_is_not_queryable() {
    let store = store();
    let maint = maint_with_leaf(&store);
    flag_every_node(&maint);
    match maintenance_status(&maint, BANK, Some("no-such-item")) {
        ToolResult::Ok { data, .. } => {
            assert!(!data.leaf_queryable);
            assert!(data.dirty_ancestors.is_empty(), "{data:?}");
            assert!(data.refreshing.is_empty(), "{data:?}");
            assert_eq!(data.last_error, None);
        }
        ToolResult::Err { message, .. } => panic!("{message}"),
    }
}

#[test]
fn status_for_the_whole_bank_lists_every_flagged_node() {
    let store = store();
    let maint = maint_with_leaf(&store);
    flag_every_node(&maint);
    match maintenance_status(&maint, BANK, None) {
        ToolResult::Ok { data, .. } => {
            assert!(data.leaf_queryable);
            assert!(!data.dirty_ancestors.is_empty(), "{data:?}");
            assert!(!data.refreshing.is_empty(), "{data:?}");
            assert_eq!(data.last_error.as_deref(), Some("boom"));
            assert_eq!(data.item_id, None);
        }
        ToolResult::Err { message, .. } => panic!("{message}"),
    }
}
