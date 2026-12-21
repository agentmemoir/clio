// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the MemTree maintenance-status and consolidate
//! tool tests: the flags a status reports for an item or a whole bank, and the
//! accept or completed answer a consolidate call gives.
//!
//! ## Owns
//! - The dirty, refreshing, and error fields of `maintenance_status`
//! - The completed, accepted, and forced answers of `consolidate_tool`
//!
//! ## Does not own
//! - The read handlers (see `memtree_tools_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::memtree_tools_tests::{BANK, item, store};
use crate::hub_distill::hub_distill_tests;
use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::{MemForest, MemTreeQueryFilter};
use crate::memtree_maint::MemTreeMaint;
use crate::memtree_tools::{ConsolidateAccept, consolidate_tool, maintenance_status};
use clio_config::retention::ResolvedRetention;
use clio_store::{LocalDevKms, SqliteStore, Store};
use clio_types::{Actor, Bank, ErrorCode, OpContext, ToolResult};
use std::sync::{Arc, Mutex};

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
