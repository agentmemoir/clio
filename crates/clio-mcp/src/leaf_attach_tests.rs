// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the task id of a `MemTree` leaf as the write tools give it,
//! on both backends.
//!
//! ## Owns
//! - Task and failure records, and writes that name a task, under `memtree_query`
//! - Those leaves after an erasure or a discard of another process
//!
//! ## Does not own
//! - How a tree places and refreshes nodes (`clio_write::memtree`)
//!
//! ## Boundary
//!
//! Tests here break when a write stops giving its leaf the task it names.
//!
//! Test-only. Never compiled into production builds.

use crate::runtime::{McpOpenOptions, McpState};
use crate::sync_tools::sync_tools_test_support_tests::TempDir;
use crate::write_tools::dispatch;
use clio_store::{ScopedSchema, SubjectEraseSpec, lock_pg_test};
use serde_json::{Value, json};
use std::sync::Arc;

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

const BANK: &str = "task-leaves";

/// Run `check` on a fresh store; every open of the options is one process on it.
fn on_sqlite(check: fn(&McpOpenOptions)) {
    let dir = TempDir::new("task-leaves");
    check(&McpOpenOptions {
        database_url: dir.key().with_file_name("clio.db").display().to_string(),
        kms_path: Some(dir.key()),
        ..McpOpenOptions::default()
    });
}

fn on_postgres(check: fn(&McpOpenOptions)) {
    let _guard = lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let dir = TempDir::new("task-leaves");
    check(&McpOpenOptions {
        backend: "postgres".into(),
        database_url: schema.url().into(),
        kms_path: Some(dir.key()),
        ..McpOpenOptions::default()
    });
}

fn open(options: &McpOpenOptions) -> Arc<McpState> {
    let effective = json!({"mcp": {"tool_profile": "all"}});
    McpState::open_with_effective(options, &effective).expect("state")
}

fn ok(state: &McpState, tool: &str, args: Value) -> Value {
    ok_as("agent", state, tool, args)
}

fn ok_as(actor: &str, state: &McpState, tool: &str, mut args: Value) -> Value {
    args["bank"] = json!(BANK);
    args["actor"] = json!(actor);
    let out = dispatch(state, tool, &args);
    assert_eq!(out["ok"], json!(true), "{tool}: {out}");
    out
}

/// Store a task and return the id of its carrier item.
fn task(state: &McpState, task_id: &str) -> String {
    let args = json!({"task_id": task_id, "status": "running",
                      "definition": "Write the release notes for version two"});
    let out = ok(state, "task_upsert", args);
    out["record"]["item_id"]
        .as_str()
        .expect("carrier")
        .to_owned()
}

/// Store a failure and return the id of its carrier item.
fn failure(state: &McpState, task_id: &str) -> String {
    let args = json!({"task_id": task_id, "attempt_n": 1,
                      "what_failed": "the build ran out of disk",
                      "lesson": "clear the target directory before a release build"});
    let out = ok(state, "failure_record", args);
    out["record"]["item_id"]
        .as_str()
        .expect("carrier")
        .to_owned()
}

fn memory(id: &str, gist: &str, task_id: Option<&str>) -> Value {
    let mut args = json!({"item": {"id": id, "gist": gist},
                          "category": "task_spec", "epistemic_kind": "fact"});
    if let Some(task_id) = task_id {
        args["task_id"] = json!(task_id);
    }
    args
}

fn nodes(state: &McpState, filter: Value) -> Vec<Value> {
    let out = ok(state, "memtree_query", filter);
    out["nodes"].as_array().expect("nodes").clone()
}

/// The item ids of the leaves `memtree_query` answers for `task_id`, sorted.
fn leaves_of(state: &McpState, task_id: &str) -> Vec<String> {
    let mut ids: Vec<String> = nodes(state, json!({"task_id": task_id}))
        .iter()
        .map(|node| {
            assert_eq!(node["task_id"], json!(task_id), "{node}");
            node["item_id"].as_str().expect("a leaf").to_owned()
        })
        .collect();
    ids.sort_unstable();
    ids
}

fn summaries(state: &McpState) -> String {
    let all = nodes(state, json!({}));
    all.iter()
        .filter_map(|node| node["summary_gist"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort_unstable();
    ids
}

fn records_are_leaves_of_their_task(options: &McpOpenOptions) {
    let state = open(options);
    let expected = sorted(vec![task(&state, "t-1"), failure(&state, "t-1")]);
    assert_eq!(leaves_of(&state, "t-1"), expected);
    let batch = json!({"operations": [
        {"tool": "task_upsert", "params": {"task_id": "t-b", "status": "running",
            "definition": "Publish the changelog for version two"}},
        {"tool": "failure_record", "params": {"task_id": "t-b", "attempt_n": 1,
            "what_failed": "the changelog check found no entry",
            "lesson": "add a fragment with every change"}},
    ]});
    ok(&state, "batch", batch);
    assert_eq!(leaves_of(&state, "t-b").len(), 2);
    drop(state);
    assert_eq!(
        leaves_of(&open(options), "t-1"),
        expected,
        "another process"
    );
}

fn writes_take_an_optional_task_id(options: &McpOpenOptions) {
    let state = open(options);
    let named = memory("itm-named", "Reports are due on Fridays", Some("t-2"));
    ok(&state, "store", named);
    let plain = memory("itm-plain", "The office closes at noon in summer", None);
    ok(&state, "store", plain);
    let slot = json!({"key": "release.day", "value": "Releases go out on Tuesdays",
                      "category": "task_spec", "epistemic_kind": "fact", "task_id": "t-2",
                      "item": {"id": "itm-slot"}});
    ok(&state, "canonical_put", slot);
    let batch = json!({"task_id": "t-2", "operations": [
        {"tool": "store", "params": memory("itm-batched", "Reviews need two approvals", None)},
        {"tool": "store",
         "params": memory("itm-own", "Deploys pause while an audit runs", Some("t-3"))},
        {"tool": "canonical_put", "params": {"key": "release.owner",
            "value": "The release owner signs the tag", "category": "task_spec",
            "epistemic_kind": "fact", "item": {"id": "itm-batched-slot"}}},
    ]});
    ok(&state, "batch", batch);
    for process in [&state, &open(options)] {
        assert_eq!(
            leaves_of(process, "t-2"),
            ["itm-batched", "itm-batched-slot", "itm-named", "itm-slot"]
        );
        assert_eq!(leaves_of(process, "t-3"), ["itm-own"]);
    }
    // Without a task id a write is as before: its leaf and each summary node name none.
    let all = nodes(&state, json!({}));
    let plain: Vec<&Value> = all.iter().filter(|n| n["item_id"] == "itm-plain").collect();
    assert_eq!(plain.len(), 1, "{all:?}");
    assert!(plain[0]["task_id"].is_null(), "{}", plain[0]);
    let summary_nodes = all.iter().filter(|n| n["item_id"].is_null());
    assert!(summary_nodes.clone().count() > 0, "{all:?}");
    for node in summary_nodes {
        assert!(node["task_id"].is_null(), "{node}");
    }
}

fn an_erasure_takes_the_record_leaves_out(options: &McpOpenOptions) {
    let holder = open(options);
    task(&holder, "t-4");
    failure(&holder, "t-4");
    let other_subject = memory("itm-kept", "Invoices are sent monthly", Some("t-4"));
    ok(&holder, "store", other_subject);
    assert_eq!(leaves_of(&holder, "t-4").len(), 3);
    assert!(summaries(&holder).contains("release notes"));

    // Another process erases the subject of the records while this one holds the tree.
    open(options)
        .compliance
        .erase_subject(&SubjectEraseSpec {
            bank_id: BANK,
            subject_id: "t-4",
            request_id: "erase-task-subject",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-06-01T00:00:00Z",
            salt: &SALT[..],
            slot: None,
            banks: None,
        })
        .expect("erase");
    assert_eq!(leaves_of(&holder, "t-4"), ["itm-kept"]);
    let later = memory("itm-later", "Payroll closes on the last weekday", None);
    ok(&holder, "store", later);
    for process in [&holder, &open(options)] {
        assert_eq!(leaves_of(process, "t-4"), ["itm-kept"]);
        let text = summaries(process);
        assert!(!text.contains("release notes"), "{text}");
        assert!(!text.contains("target directory"), "{text}");
    }
}

fn a_discarded_record_leaves_the_tree(options: &McpOpenOptions) {
    let holder = open(options);
    let kept = task(&holder, "t-5");
    let discarded = failure(&holder, "t-5");
    assert_eq!(
        leaves_of(&holder, "t-5"),
        sorted(vec![kept.clone(), discarded.clone()])
    );
    assert!(summaries(&holder).contains("target directory"));
    let discard = json!({"item_id": discarded, "reason": "recorded by mistake", "confirm": true});
    ok(&open(options), "discard", discard);
    assert_eq!(leaves_of(&holder, "t-5"), std::slice::from_ref(&kept));
    let later = memory("itm-after", "Payroll closes on the last weekday", None);
    ok(&holder, "store", later);
    // A process that reads the tree afresh gives the discarded record no leaf.
    for process in [&holder, &open(options)] {
        assert_eq!(leaves_of(process, "t-5"), std::slice::from_ref(&kept));
        let text = summaries(process);
        assert!(!text.contains("target directory"), "{text}");
    }
}

fn a_restored_bundle_keeps_the_task_ids(source: &McpOpenOptions, target: &McpOpenOptions) {
    let dir = TempDir::new("task-bundle");
    let root = dir.key().with_file_name("exports");
    std::fs::create_dir_all(&root).expect("export root");
    let exporting = |options: &McpOpenOptions| {
        let mut state = open(options);
        Arc::get_mut(&mut state)
            .expect("a new state")
            .set_export_root(&root);
        state
    };
    let from = exporting(source);
    let carrier = task(&from, "t-6");
    ok(
        &from,
        "store",
        memory("itm-moved", "Backups run every night", Some("t-6")),
    );
    ok_as(
        "harness",
        &from,
        "export",
        json!({"destination": "bundle.json"}),
    );

    let into = exporting(target);
    ok_as("harness", &into, "import", json!({"source": "bundle.json"}));
    // The next write stores a leaf for each restored item that has none.
    ok(
        &into,
        "store",
        memory("itm-next", "Payroll closes on the last weekday", None),
    );
    assert_eq!(
        leaves_of(&into, "t-6"),
        sorted(vec!["itm-moved".to_owned(), carrier])
    );
}

#[test]
fn sqlite_a_restored_bundle_keeps_the_task_ids() {
    let dir = TempDir::new("task-restore");
    let at = |file: &str| McpOpenOptions {
        database_url: dir.key().with_file_name(file).display().to_string(),
        kms_path: Some(dir.key()),
        ..McpOpenOptions::default()
    };
    a_restored_bundle_keeps_the_task_ids(&at("from.db"), &at("into.db"));
}

#[test]
fn postgres_a_restored_bundle_keeps_the_task_ids() {
    let _guard = lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schemas = [ScopedSchema::new(&url), ScopedSchema::new(&url)];
    let dir = TempDir::new("task-restore");
    let [from, into] = schemas.each_ref().map(|schema| McpOpenOptions {
        backend: "postgres".into(),
        database_url: schema.url().into(),
        kms_path: Some(dir.key()),
        ..McpOpenOptions::default()
    });
    a_restored_bundle_keeps_the_task_ids(&from, &into);
}

#[test]
fn sqlite_records_are_leaves_of_their_task() {
    on_sqlite(records_are_leaves_of_their_task);
}

#[test]
fn postgres_records_are_leaves_of_their_task() {
    on_postgres(records_are_leaves_of_their_task);
}

#[test]
fn sqlite_writes_take_an_optional_task_id() {
    on_sqlite(writes_take_an_optional_task_id);
}

#[test]
fn postgres_writes_take_an_optional_task_id() {
    on_postgres(writes_take_an_optional_task_id);
}

#[test]
fn sqlite_an_erasure_takes_the_record_leaves_out() {
    on_sqlite(an_erasure_takes_the_record_leaves_out);
}

#[test]
fn postgres_an_erasure_takes_the_record_leaves_out() {
    on_postgres(an_erasure_takes_the_record_leaves_out);
}

#[test]
fn sqlite_a_discarded_record_leaves_the_tree() {
    on_sqlite(a_discarded_record_leaves_the_tree);
}

#[test]
fn postgres_a_discarded_record_leaves_the_tree() {
    on_postgres(a_discarded_record_leaves_the_tree);
}
