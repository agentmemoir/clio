// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! Tests the read-only hub scans: the over-degree hub list, the effective weight
//! rule, and the ranked neighbour cut for one hub.
//!
//! ## Owns
//! - The empty-bank refusal and the over-degree cut of `eligible_hubs_under`
//! - The explicit-versus-decayed weight rule of `effective`
//! - The strongest-first, id-tie-broken, capped neighbour list of `top_neighbors`
//!
//! ## Does not own
//! - Wave scheduling and the distill pipeline (see `hub_distill_tests`)
//!
//! ## Boundary
//!
//! Changes to how a weight is computed or how neighbours are ranked should
//! normally require changes here.
//!
//! Test-only. Never compiled into production builds.

use crate::hub_distill::hub_distill_tests::{engine, engine_at, policy, seed_hub, semantic, store};
use clio_store::{AssocEdgeRecord, AssocKind, Store, explicit_id};
use clio_types::ErrorCode;

/// One day in milliseconds, the unit the decay clock is read in.
const DAY_MILLIS: i64 = 86_400_000;

#[test]
fn an_empty_bank_is_refused() {
    let store = store();
    let engine = engine(&store, 0.0, 2);
    let err = engine
        .eligible_hubs_under("", &policy(2))
        .expect_err("an empty bank must be refused");
    assert_eq!(err.code, ErrorCode::MissingBank);
}

#[test]
fn only_a_node_above_the_degree_limit_is_a_hub() {
    let store = store();
    seed_hub(&store, "bank", "hub", &["n1", "n2", "n3"], 0.15);
    let engine = engine(&store, 0.0, 2);

    let hubs = engine.eligible_hubs_under("bank", &policy(2)).unwrap();
    assert_eq!(hubs, vec!["hub".to_owned()]);

    // Degree 3 is not above a limit of 3.
    let none = engine.eligible_hubs_under("bank", &policy(3)).unwrap();
    assert!(none.is_empty(), "{none:?}");
}

#[test]
fn explicit_edges_and_faint_coactivation_add_no_degree() {
    let store = store();
    store
        .create_memory_item(&semantic("hub", "bank", "hub"), "agent")
        .unwrap();
    for n in ["n1", "n2", "n3"] {
        store
            .create_memory_item(&semantic(n, "bank", n), "agent")
            .unwrap();
        store
            .put_assoc_edge(&AssocEdgeRecord {
                id: explicit_id("bank", "hub", n, "depends_on"),
                bank_id: "bank".into(),
                source_id: "hub".into(),
                target_id: n.into(),
                assoc_kind: AssocKind::Explicit,
                relationship: Some("depends_on".into()),
                weight: 1.0,
                last_updated_at: "0".into(),
            })
            .unwrap();
    }
    // A zero learning rate stores weight 0, below the admission floor.
    seed_hub(&store, "bank", "faint", &["f1", "f2", "f3"], 0.0);

    let engine = engine(&store, 0.0, 2);
    let hubs = engine.eligible_hubs_under("bank", &policy(2)).unwrap();
    assert!(hubs.is_empty(), "{hubs:?}");
}

#[test]
fn an_explicit_weight_is_taken_as_stored_and_a_coactivation_weight_decays() {
    let store = store();
    seed_hub(&store, "bank", "hub", &["n1"], 0.5);
    let coactivation = store
        .list_assoc_edges("bank", Some("hub"))
        .unwrap()
        .into_iter()
        .find(|e| e.assoc_kind == AssocKind::Coactivation)
        .expect("a coactivation edge");

    // Read at the edge's own stamp, nothing has decayed yet.
    let at_stamp = engine(&store, 0.0, 2).effective(&coactivation, &policy(2));
    assert!(
        (at_stamp - coactivation.weight).abs() < 1e-12,
        "{at_stamp} vs {}",
        coactivation.weight
    );

    // A thousand days later the same edge is weaker, but still above zero.
    let later = engine_at(&store, 0.0, 2, 1_000 * DAY_MILLIS);
    let decayed = later.effective(&coactivation, &policy(2));
    assert!(
        decayed > 0.0 && decayed < coactivation.weight,
        "{decayed} vs {}",
        coactivation.weight
    );

    let explicit = AssocEdgeRecord {
        id: "e".into(),
        bank_id: "bank".into(),
        source_id: "hub".into(),
        target_id: "n1".into(),
        assoc_kind: AssocKind::Explicit,
        relationship: Some("depends_on".into()),
        weight: 0.42,
        last_updated_at: "0".into(),
    };
    assert!((later.effective(&explicit, &policy(2)) - 0.42).abs() < 1e-12);
}

#[test]
fn top_neighbors_are_strongest_first_and_capped_at_the_limit() {
    let store = store();
    seed_hub(&store, "bank", "hub", &["n1", "n2", "n3"], 0.15);
    let mut engine = engine(&store, 0.0, 2);
    engine.neighbor_limit = 2;

    // Equal weights tie-break on the neighbour id, so the cut is n1 then n2.
    let got = engine.top_neighbors("bank", "hub", &policy(2)).unwrap();
    let ids: Vec<&str> = got.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, vec!["n1", "n2"]);
}

#[test]
fn top_neighbors_follow_the_edge_in_either_direction() {
    // "zhub" sorts after its neighbours, so the stored edge runs from the
    // neighbour to the hub, and the other branch names the neighbour.
    let store = store();
    seed_hub(&store, "bank", "zhub", &["a1", "a2"], 0.15);
    let engine = engine(&store, 0.0, 2);

    let got = engine.top_neighbors("bank", "zhub", &policy(2)).unwrap();
    let mut ids: Vec<&str> = got.iter().map(|item| item.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["a1", "a2"]);
}

#[test]
fn a_faint_edge_and_a_neighbour_without_an_item_are_left_out() {
    let store = store();
    seed_hub(&store, "bank", "hub", &["n1"], 0.0);
    store
        .put_assoc_edge(&AssocEdgeRecord {
            id: explicit_id("bank", "hub", "ghost", "depends_on"),
            bank_id: "bank".into(),
            source_id: "hub".into(),
            target_id: "ghost".into(),
            assoc_kind: AssocKind::Explicit,
            relationship: Some("depends_on".into()),
            weight: 1.0,
            last_updated_at: "0".into(),
        })
        .unwrap();

    let engine = engine(&store, 0.0, 2);
    let got = engine.top_neighbors("bank", "hub", &policy(2)).unwrap();
    assert!(got.is_empty(), "{got:?}");
}
