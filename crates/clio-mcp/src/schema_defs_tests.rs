// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for tests covering the Core tool schema text that
//! `schema_defs` publishes: the `consolidate` description's automatic
//! maintenance path, its deterministic caller-invoked distinction, its
//! non-blocking leaf-write clause, and the `source_type` rule on `store`,
//! `triple_add` and `canonical_put`.
//!
//! ## Owns
//! - The published `consolidate` description assertions
//! - The published `source_type` description assertions for `store`,
//!   `triple_add` and `canonical_put`
//!
//! ## Does not own
//! - Schema assembly or pack validation (see `schema`)
//! - Per-tool parameter contracts (see `schema_defs`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the Core tool schema text.

use super::*;

/// One tool definition from the published schema pack.
fn tool_def(name: &str) -> Value {
    crate::schema::schema_pack()["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|t| t["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("{name} missing"))
        .clone()
}

/// The published `consolidate` description.
fn consolidate_description() -> String {
    tool_def("consolidate")["description"]
        .as_str()
        .expect("consolidate description")
        .to_owned()
}

#[test]
fn consolidate_description_states_the_automatic_maintenance_path() {
    let description = consolidate_description();
    assert!(
        description.contains("also runs automatically"),
        "{description}"
    );
    assert!(
        description.contains("each bank's pressure"),
        "{description}"
    );
    assert!(
        description.contains("thresholds and cooldown are tunable"),
        "{description}"
    );
}

#[test]
fn consolidate_description_states_the_deterministic_tool_distinction() {
    let description = consolidate_description();
    assert!(
        description.contains("deterministic, caller-invoked path"),
        "{description}"
    );
}

#[test]
fn consolidate_description_keeps_the_leaf_write_non_blocking_clause() {
    let description = consolidate_description();
    assert!(
        description.contains("never blocks leaf writes"),
        "{description}"
    );
}

/// The published `source_type` property description of one tool. The schema
/// cannot express the belief-only rule as a conditional, so this text must state it.
fn source_type_description(name: &str) -> String {
    tool_def(name)["inputSchema"]["properties"]["source_type"]["description"]
        .as_str()
        .unwrap_or_else(|| panic!("{name} source_type description"))
        .to_owned()
}

fn store_source_type_description() -> String {
    source_type_description("store")
}

#[test]
fn store_source_type_description_limits_it_to_belief_items() {
    let description = store_source_type_description();
    assert!(
        description.contains("for belief items only"),
        "{description}"
    );
    assert!(
        description.contains("omit it for fact items"),
        "{description}"
    );
}

#[test]
fn triple_add_source_type_description_names_the_belief_rule() {
    let description = source_type_description("triple_add");
    assert!(description.contains("Required iff belief"), "{description}");
    assert!(
        description.contains("omit it for fact items"),
        "{description}"
    );
}

#[test]
fn canonical_put_source_type_description_names_the_belief_rule() {
    let description = source_type_description("canonical_put");
    assert!(description.contains("Required iff belief"), "{description}");
    assert!(
        description.contains("omit it for fact items"),
        "{description}"
    );
}

#[test]
fn store_description_names_clio_and_when_to_call_it() {
    let description = tool_def("store")["description"]
        .as_str()
        .expect("store description")
        .to_owned();
    assert!(
        description.contains("Clio is the memory provider"),
        "{description}"
    );
    assert!(
        description.contains("Call store to save a stated preference, dislike, fact or decision"),
        "{description}"
    );
    assert!(
        description.contains("not raw conversation text"),
        "{description}"
    );
}

#[test]
fn every_published_tool_description_names_clio() {
    let tools = crate::schema::schema_pack()["tools"]
        .as_array()
        .expect("tools")
        .clone();
    assert!(!tools.is_empty(), "the published pack lists no tools");
    let unnamed: Vec<&str> = tools
        .iter()
        .filter(|tool| {
            !tool["description"]
                .as_str()
                .unwrap_or_default()
                .contains("Clio")
        })
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(
        unnamed.is_empty(),
        "tool descriptions without Clio: {unnamed:?}"
    );
}
