// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a fact which ended can be stated
//! again, and that one still held cannot.
//!
//! ## Owns
//! - A triple add after `triple_end` and after a supersede, alone and in a
//!   `batch`, on both backends
//!
//! ## Does not own
//! - The duplicate rule for other writes (`runtime_sinks_duplicate_rejection_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the items of ended triples take part in the duplicate
//! comparison of a triple write, or those of held ones leave it.
//!
//! Keep this module focused on restating a triple.

use crate::runtime::{McpOpenOptions, McpState};
use crate::sync_tools::sync_tools_test_support_tests::TempDir;
use crate::write_tools::dispatch;
use clio_store::{ScopedSchema, lock_pg_test};
use serde_json::{Value, json};
use std::sync::Arc;

const BANK: &str = "restated";

fn on_sqlite(check: fn(&McpState)) {
    let dir = TempDir::new("restated");
    check(&open(&McpOpenOptions {
        database_url: dir.key().with_file_name("clio.db").display().to_string(),
        kms_path: Some(dir.key()),
        ..McpOpenOptions::default()
    }));
}

fn on_postgres(check: fn(&McpState)) {
    let _guard = lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let dir = TempDir::new("restated");
    check(&open(&McpOpenOptions {
        backend: "postgres".into(),
        database_url: schema.url().into(),
        kms_path: Some(dir.key()),
        ..McpOpenOptions::default()
    }));
}

fn open(options: &McpOpenOptions) -> Arc<McpState> {
    let effective = json!({"mcp": {"tool_profile": "all"}});
    McpState::open_with_effective(options, &effective).expect("state")
}

fn call(state: &McpState, tool: &str, mut args: Value) -> Value {
    args["bank"] = json!(BANK);
    args["actor"] = json!("agent");
    dispatch(state, tool, &args)
}

fn add(state: &McpState, object: &str) -> Value {
    let args = json!({"subject": "s1", "predicate": "uses", "object": object,
                      "epistemic_kind": "fact"});
    call(state, "triple_add", args)
}

fn end(state: &McpState) {
    let args = json!({"subject": "s1", "predicate": "uses",
                      "valid_until": "2099-01-01T00:00:00Z"});
    let out = call(state, "triple_end", args);
    assert_eq!(out["ok"], json!(true), "{out}");
}

/// The id of the new edge of an admitted add.
fn admitted(out: &Value) -> &str {
    assert_eq!(out["ok"], json!(true), "{out}");
    out["new_edge_id"].as_str().expect("new edge")
}

fn refused_as_duplicate(out: &Value) {
    let reason = out["decision"]["rejection_reason"].as_str();
    assert!(
        reason.is_some_and(|why| why.starts_with("exact_duplicate:")),
        "{out}"
    );
    assert!(out["new_edge_id"].is_null(), "{out}");
}

fn an_ended_fact_can_hold_again(state: &McpState) {
    let first = add(state, "queue");
    admitted(&first);
    refused_as_duplicate(&add(state, "queue"));
    end(state);

    let again = add(state, "queue");

    assert_ne!(admitted(&again), admitted(&first));
    let query = json!({"subject": "s1", "predicate": "uses",
                       "time_axis": "transaction", "as_of": "2098-01-01T00:00:00Z"});
    let open = call(state, "triple_query", query);
    let ids: Vec<&str> = open["triples"]
        .as_array()
        .expect("triples")
        .iter()
        .filter_map(|edge| edge["id"].as_str())
        .collect();
    assert_eq!(ids, [admitted(&again)], "{open}");
    refused_as_duplicate(&add(state, "queue"));
}

fn a_superseded_fact_can_hold_again(state: &McpState) {
    admitted(&add(state, "queue"));
    admitted(&add(state, "stack"));
    admitted(&add(state, "queue"));
}

/// A `batch` that adds the same fact `count` times.
fn batch_add(state: &McpState, count: usize) -> Value {
    let op = json!({"tool": "triple_add", "params": {
        "subject": "s1", "predicate": "uses", "object": "queue",
        "epistemic_kind": "fact", "bank": BANK, "actor": "agent"}});
    let args = json!({"operations": vec![op; count], "dry_run": false});
    crate::batch_tools::batch_tool(state, &args)
}

fn a_batch_states_an_ended_fact_again_once(state: &McpState) {
    admitted(&add(state, "queue"));
    end(state);

    let twice = batch_add(state, 2);
    assert_eq!(twice["ok"], json!(false), "{twice}");
    let once = batch_add(state, 1);

    assert_eq!(once["ok"], json!(true), "{once}");
}

#[test]
fn sqlite_a_batch_states_an_ended_fact_again_once() {
    on_sqlite(a_batch_states_an_ended_fact_again_once);
}

#[test]
fn postgres_a_batch_states_an_ended_fact_again_once() {
    on_postgres(a_batch_states_an_ended_fact_again_once);
}

#[test]
fn sqlite_an_ended_fact_can_hold_again() {
    on_sqlite(an_ended_fact_can_hold_again);
}

#[test]
fn postgres_an_ended_fact_can_hold_again() {
    on_postgres(an_ended_fact_can_hold_again);
}

#[test]
fn sqlite_a_superseded_fact_can_hold_again() {
    on_sqlite(a_superseded_fact_can_hold_again);
}

#[test]
fn postgres_a_superseded_fact_can_hold_again() {
    on_postgres(a_superseded_fact_can_hold_again);
}
