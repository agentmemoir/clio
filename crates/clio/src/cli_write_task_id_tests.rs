// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that `--task-id` reaches the write tool from each `clio`
//! write command that takes it, on SQLite and PostgreSQL.
//!
//! ## Owns
//! - `remember`, `canonical put`, and `batch` with `--task-id`, read back with
//!   the memory tree walk of that task
//!
//! ## Does not own
//! - The task id inside the write tools (the `clio-mcp` `leaf_attach` tests)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::cli_read_test_support::{call, json_of, state};
use crate::cli_write_test_support::run_write_state_stdin;
use clio_mcp::runtime::{McpOpenOptions, McpState};
use clio_store::{ScopedSchema, lock_pg_test};
use serde_json::{Value, json};
use std::process::ExitCode;
use std::sync::Arc;

/// Run one write command with `--task-id t-cli` and return its JSON answer.
fn write_in_task(state: &Arc<McpState>, verb: &str, args: &[&str], stdin: &str) -> Value {
    let args = [args, &["--bank", "demo", "--task-id", "t-cli"]].concat();
    let mut stdin = std::io::Cursor::new(stdin);
    let (code, out, err) = run_write_state_stdin(verb, &args, &mut stdin, state, false);
    assert_eq!(code, ExitCode::SUCCESS, "{verb}: {out}{err}");
    json_of(&out)
}

/// Each command writes one memory, and the walk of the task answers all three.
fn each_command_records_its_write_under_the_task(state: &Arc<McpState>) {
    let remember = ["Reports are due on Fridays", "--category", "task_spec"];
    let remembered = write_in_task(state, "remember", &remember, "");
    let put = [
        "release.day",
        "Releases go out on Tuesdays",
        "--category",
        "task_spec",
        "--epistemic-kind",
        "fact",
    ];
    let put = write_in_task(state, "canonical put", &put, "");
    let batch = json!({"operations": [{"tool": "store", "params": {
        "item": {"id": "itm-cli-batch", "gist": "Reviews need two approvals"},
        "category": "task_spec", "epistemic_kind": "fact"}}]});
    write_in_task(state, "batch", &["--file", "-"], &batch.to_string());

    let mut written = vec!["itm-cli-batch".to_owned()];
    for answer in [remembered, put] {
        written.push(answer["id"].as_str().expect("a stored id").to_owned());
    }
    written.sort_unstable();
    let filter = json!({"task_id": "t-cli", "bank": "demo", "actor": "agent"});
    let walk = call(state, "memtree_query", filter);
    let nodes = walk["nodes"].as_array();
    let mut leaves: Vec<&str> = nodes
        .unwrap_or_else(|| panic!("no nodes: {walk}"))
        .iter()
        .filter_map(|node| node["item_id"].as_str())
        .collect();
    leaves.sort_unstable();
    assert_eq!(leaves, written, "{walk}");
}

#[test]
fn sqlite_each_command_records_its_write_under_the_task() {
    each_command_records_its_write_under_the_task(&state());
}

#[test]
fn postgres_each_command_records_its_write_under_the_task() {
    let _guard = lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let dir = std::env::temp_dir().join(format!("clio-cli-task-id-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("key directory");
    let options = McpOpenOptions {
        backend: "postgres".into(),
        database_url: schema.url().into(),
        kms_path: Some(dir.join("clio.kms.json")),
        ..McpOpenOptions::default()
    };
    let state = McpState::open_with_effective(&options, &json!({})).expect("state");
    each_command_records_its_write_under_the_task(&state);
    std::fs::remove_dir_all(&dir).expect("remove the key directory");
}
