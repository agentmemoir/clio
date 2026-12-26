// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests when the cross-reference edges of a distilled unit are
//! stored: with the unit, on a first distillation and on a revision.
//!
//! ## Owns
//! - The edges and the audit row a stopped unit write and a finished one leave
//!
//! ## Does not own
//! - What an erasure does with the edges (`clio-store`)
//! - What the next wave does after a stopped one (`hub_distill_crash_tests`)
//!
//! ## Boundary
//!
//! Changes to when or for which items a unit's edges are written should
//! normally update tests here.
//!
//! Test-only. Never compiled into production builds.

use crate::hub_distill::hub_distill_crash_tests::engine_over;
use crate::hub_distill::hub_distill_tests::{ctx, seed_hub, store};
use crate::hub_distill_test_support::CrashSeam;
use clio_config::retention::ResolvedRetention;
use clio_store::Store;
use std::sync::Arc;

/// The ids the stored `hub_distill` edges of `unit` point at.
fn cited_ids(seam: &CrashSeam, unit: &str) -> Vec<String> {
    let edges = seam.list_assoc_edges("bank", Some(unit)).unwrap();
    let mut ids: Vec<String> = edges.into_iter().map(|edge| edge.target_id).collect();
    ids.sort_unstable();
    ids
}

/// The audit rows that name the edges of `unit`.
fn cross_references(seam: &CrashSeam, unit: &str) -> usize {
    let events = seam.audit_trail("bank", unit).unwrap().events;
    events
        .iter()
        .filter(|event| event.item_id == unit && event.operation == "hub_distill_cross_ref")
        .count()
}

/// An erasure finds the units built from an item by their edges. The edges are
/// stored in the write of the unit, so neither is ever stored without the other.
#[test]
fn a_unit_and_the_edges_an_erasure_follows_are_stored_together() {
    let inner = store();
    seed_hub(&inner, "bank", "hub", &["n1", "n2", "n3"], 0.15);
    let seam = CrashSeam::new(Arc::clone(&inner) as Arc<dyn Store>);
    let mut engine = engine_over(&seam);
    engine.set_prune_after_distill(false);
    let retention = ResolvedRetention::default();
    let wave = || engine.consolidate_hubs_budgeted("bank", &ctx("bank"), &retention, usize::MAX);
    let cited = ["hub", "n1", "n2", "n3"];

    seam.arm();
    wave().expect_err("the armed seam fails the first unit write");
    assert_eq!(cited_ids(&seam, "hub-distill:bank:hub"), [""; 0]);
    wave().unwrap();
    assert_eq!(cited_ids(&seam, "hub-distill:bank:hub"), cited);
    assert_eq!(cross_references(&seam, "hub-distill:bank:hub"), 1);

    let mut hub = inner.get_memory_item("bank", "hub").unwrap().unwrap();
    hub.gist = Some("the hub moved".into());
    inner.update_memory_item(&hub, "agent").unwrap();
    seam.arm();
    wave().expect_err("the armed seam fails the revision write");
    assert_eq!(seam.fired(), 2, "both unit writes were refused once");
    assert_eq!(cited_ids(&seam, "hub-distill:bank:hub:v2"), [""; 0]);
    wave().unwrap();
    assert_eq!(cited_ids(&seam, "hub-distill:bank:hub:v2"), cited);
    assert_eq!(cross_references(&seam, "hub-distill:bank:hub:v2"), 1);
}
