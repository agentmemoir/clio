// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests how the `clio` history commands report a discarded memory,
//! as JSON and as text, driven through the real discard write path.
//!
//! ## Owns
//! - The mark on each history command's output, and its absence on a live record
//!
//! ## Does not own
//! - The flag of each tool payload (`clio-mcp`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::cli_read::{CliIo, run_with_state};
use clio_mcp::runtime::{McpOpenOptions, McpState};
use serde_json::{Value, json};
use std::process::ExitCode;
use std::sync::Arc;

fn tool(state: &McpState, name: &str, mut args: Value) -> Value {
    args["bank"] = json!("bank-a");
    args["actor"] = json!("agent");
    args["timestamp"] = json!("2026-01-01T00:00:00Z");
    let out = clio_mcp::write_tools::dispatch_in_scope(
        state,
        name,
        &args,
        clio_mcp::ToolScope::Advertised,
    );
    assert_eq!(out["ok"], json!(true), "{name}: {out}");
    out
}

fn run(state: &Arc<McpState>, command: &str, json_output: bool) -> String {
    let mut words: Vec<String> = command.split(' ').map(str::to_owned).collect();
    let verb = format!("{} {}", words.remove(0), words.remove(0));
    words.extend(["--bank".to_owned(), "bank-a".to_owned()]);
    let env = |_key: &str| -> Option<String> { None };
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut input = std::io::empty();
    let code = {
        let mut io = CliIo {
            out: &mut out,
            err: &mut err,
            stdin: &mut input,
            is_tty: !json_output,
            no_color: true,
            env: &env,
        };
        run_with_state(&verb, words, state, &mut io)
    };
    let err = String::from_utf8(err).expect("utf8");
    assert_eq!(code, ExitCode::from(0), "{command}: {err}");
    String::from_utf8(out).expect("utf8")
}

/// Command, the pointer to its record in the JSON output, and the text line
/// that reports a discarded record.
const READS: &[(&str, &str, &str)] = &[
    ("task get t-1", "/record", "discarded: true"),
    (
        "task history t-1",
        "/records/0",
        "t-1 v1 running  discarded: true",
    ),
    ("task list", "/tasks/0", "t-1 v1 running  discarded: true"),
    (
        "failure list",
        "/failures/0",
        "t-1 attempt 1  discarded: true",
    ),
    (
        "failure list t-1",
        "/failures/0",
        "t-1 attempt 1  discarded: true",
    ),
    (
        "triple query alice",
        "/triples/0",
        "alice lives_in boston  discarded: true",
    ),
    (
        "history temporal triple:alice:lives_in",
        "/entries/0",
        "discarded: 1",
    ),
];

#[test]
fn history_commands_mark_a_discarded_record_in_json_and_text() {
    let state =
        McpState::open_with_effective(&McpOpenOptions::default(), &json!({})).expect("state");
    tool(
        &state,
        "task_upsert",
        json!({"task_id": "t-1", "definition": "compile the release build", "status": "running"}),
    );
    tool(
        &state,
        "failure_record",
        json!({"task_id": "t-1", "attempt_n": 1, "what_failed": "the linker ran out of memory",
               "lesson": "raise the memory limit"}),
    );
    tool(
        &state,
        "triple_add",
        json!({"subject": "alice", "predicate": "lives_in", "object": "boston",
               "epistemic_kind": "fact"}),
    );
    let record = |command: &str, pointer: &str| {
        let out: Value = serde_json::from_str(&run(&state, command, true)).expect("json");
        out.pointer(pointer).expect("record").clone()
    };

    let mut items = Vec::new();
    for (command, pointer, line) in READS {
        let live = record(command, pointer);
        assert_eq!(live["discarded"], json!(false), "{command}: {live}");
        let text = run(&state, command, false);
        assert!(
            !text.contains("discarded"),
            "{command}: {text} lacks {line}"
        );
        items.push(live["item_id"].as_str().expect("item_id").to_owned());
    }
    items.sort();
    items.dedup();
    assert_eq!(items.len(), 3, "a task, a failure and a fact: {items:?}");
    for item_id in items {
        let args = json!({"item_id": item_id, "reason": "ops", "confirm": true});
        tool(&state, "discard", args);
    }

    for (command, pointer, line) in READS {
        let gone = record(command, pointer);
        assert_eq!(gone["discarded"], json!(true), "{command}: {gone}");
        let text = run(&state, command, false);
        assert!(
            text.lines().any(|row| row == *line),
            "{command}: {text} lacks {line}"
        );
    }
}
