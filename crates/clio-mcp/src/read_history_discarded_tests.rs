// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that every history read returns the
//! record of a discarded memory and marks it, on SQLite and Postgres.
//!
//! ## Owns
//! - The `discarded` flag of the task, failure, triple and item history reads
//!
//! ## Does not own
//! - The flags of the single-item reads (`read_tools_lifecycle_tests`)
//! - The text views (`clio`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::read_history;
use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use clio_store::CorrectionSpec;
use serde_json::{Value, json};
use std::sync::Arc;

fn write(state: &McpState, bank: &str, name: &str, day: u32, mut args: Value) {
    args["bank"] = json!(bank);
    args["actor"] = json!("agent");
    args["timestamp"] = json!(format!("2026-01-{day:02}T00:00:00Z"));
    let out = dispatch(state, name, &args);
    assert_eq!(out["ok"], json!(true), "{name}: {out}");
}

fn read(state: &McpState, bank: &str, name: &str, mut args: Value) -> Value {
    args["bank"] = json!(bank);
    read_history::dispatch(state, name, &args)
        .expect("read tool routed")
        .expect(name)
}

/// The memory behind one record of a read.
fn item_of(record: &Value) -> String {
    record["item_id"].as_str().expect("item_id").to_owned()
}

/// Each record of `rows` as its `key` field and its `discarded` flag.
fn marks(rows: &Value, key: &str) -> Vec<(Value, Value)> {
    rows.as_array()
        .expect("rows")
        .iter()
        .map(|row| (row[key].clone(), row["discarded"].clone()))
        .collect()
}

fn expect(rows: &Value, key: &str, wanted: &Value) {
    assert_eq!(json!(marks(rows, key)), *wanted, "{rows}");
}

/// Task `t-1` has a discarded first version and a live second one. Task `t-2`,
/// its failure, and the fact about bob are discarded. The rest is live.
fn seed(state: &McpState, bank: &str) {
    let task = |task_id: &str, day: u32, definition: &str| {
        let args = json!({"task_id": task_id, "definition": definition, "status": "running"});
        write(state, bank, "task_upsert", day, args);
    };
    task("t-1", 1, "compile the release build");
    task("t-1", 2, "compile and sign the release build");
    task("t-2", 3, "publish the changelog page");
    for (task_id, day, what) in [
        ("t-1", 4, "the linker ran out of memory"),
        ("t-2", 5, "the page build missed an image"),
    ] {
        let args = json!({"task_id": task_id, "attempt_n": 1, "what_failed": what,
                          "lesson": format!("check first: {what}")});
        write(state, bank, "failure_record", day, args);
    }
    for (subject, object, day) in [("alice", "boston", 6), ("bob", "austin", 7)] {
        let args = json!({"subject": subject, "predicate": "lives_in", "object": object,
                          "epistemic_kind": "fact"});
        write(state, bank, "triple_add", day, args);
    }

    let versions = read(state, bank, "task_history", json!({"task_id": "t-1"}));
    let other = read(state, bank, "task_get", json!({"task_id": "t-2"}));
    let failed = read(
        state,
        bank,
        "failures_for_task",
        json!({"task_id_or_query": "t-2"}),
    );
    let fact = read(state, bank, "triple_query", json!({"subject": "bob"}));
    for record in [
        &versions["records"][1],
        &other["record"],
        &failed["failures"][0],
        &fact["triples"][0],
    ] {
        let args = json!({"item_id": item_of(record), "reason": "ops", "confirm": true});
        write(state, bank, "discard", 8, args);
    }
}

fn check_tasks(state: &McpState, bank: &str) {
    for (task_id, discarded) in [("t-1", false), ("t-2", true)] {
        let got = read(state, bank, "task_get", json!({"task_id": task_id}));
        assert_eq!(got["record"]["discarded"], json!(discarded), "{got}");
    }
    let versions = read(state, bank, "task_history", json!({"task_id": "t-1"}));
    expect(
        &versions["records"],
        "version",
        &json!([[2, false], [1, true]]),
    );
    let list = read(state, bank, "task_list", json!({}));
    expect(
        &list["tasks"],
        "task_id",
        &json!([["t-2", true], ["t-1", false]]),
    );
}

fn check_failures(state: &McpState, bank: &str) {
    let all = read(state, bank, "failure_list", json!({}));
    expect(
        &all["failures"],
        "task_id",
        &json!([["t-2", true], ["t-1", false]]),
    );
    for (query, task_id, discarded, mode) in [
        ("t-1", "t-1", false, "exact"),
        ("t-2", "t-2", true, "exact"),
        ("publish the changelog page", "t-2", true, "similar"),
    ] {
        let args = json!({"task_id_or_query": query});
        let found = read(state, bank, "failures_for_task", args);
        assert_eq!(found["mode"], json!(mode), "{found}");
        expect(
            &found["failures"],
            "task_id",
            &json!([[task_id, discarded]]),
        );
    }
}

fn check_facts(state: &McpState, bank: &str) {
    for (subject, object, discarded) in [("alice", "boston", false), ("bob", "austin", true)] {
        let found = read(state, bank, "triple_query", json!({"subject": subject}));
        expect(&found["triples"], "object", &json!([[object, discarded]]));
        let target = format!("triple:{subject}:lives_in");
        let trail = read(state, bank, "temporal_history", json!({"target": target}));
        expect(&trail["entries"], "object", &json!([[object, discarded]]));
        let id = item_of(&found["triples"][0]);
        let target = format!("item:{id}");
        let chain = read(state, bank, "temporal_history", json!({"target": target}));
        expect(&chain["versions"], "item_id", &json!([[id, discarded]]));
    }
}

/// A corrected version keeps `ended: corrected` once discarded, so only the flag
/// says so.
fn check_corrected_version(state: &McpState, bank: &str) {
    let found = read(state, bank, "triple_query", json!({"subject": "alice"}));
    let prior = item_of(&found["triples"][0]);
    let mut next = state
        .store
        .get_memory_item(bank, &prior)
        .expect("get")
        .expect("item");
    next.id = format!("next-{bank}");
    let next_id = next.id.clone();
    state
        .store
        .correct_item(&CorrectionSpec {
            bank_id: bank.to_owned(),
            prior_item_id: prior.clone(),
            new_item: next,
            reason: "moved".into(),
            actor: "agent".into(),
            timestamp: "2026-01-09T00:00:00Z".into(),
        })
        .expect("correct");
    let args = json!({"item_id": prior, "reason": "ops", "confirm": true});
    write(state, bank, "discard", 10, args);
    let target = format!("item:{next_id}");
    let chain = read(state, bank, "temporal_history", json!({"target": target}));
    expect(
        &chain["versions"],
        "ended",
        &json!([["corrected", true], ["current", false]]),
    );
}

fn check(state: &McpState, backend: &str) {
    // Unique per run: the Postgres database outlives it.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let bank = format!("history-discarded-{backend}-{nanos}");
    seed(state, &bank);
    check_tasks(state, &bank);
    check_failures(state, &bank);
    check_facts(state, &bank);
    check_corrected_version(state, &bank);
}

fn open(options: &McpOpenOptions) -> Arc<McpState> {
    McpState::open_with_effective(options, &json!({})).expect("state")
}

#[test]
fn history_reads_mark_discarded_memories_on_sqlite() {
    check(&open(&McpOpenOptions::default()), "sqlite");
}

#[test]
fn history_reads_mark_discarded_memories_on_postgres() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the discarded history test") else {
        return;
    };
    let _guard = clio_store::lock_pg_test();
    let options = McpOpenOptions {
        backend: "postgres".into(),
        database_url: url,
        ..McpOpenOptions::default()
    };
    check(&open(&options), "pg");
}
