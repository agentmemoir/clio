// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests `task list` and the bank-wide `failure list` end to end.
//!
//! ## Owns
//! - Page flags, the truncation and clamp disclosure, the text view, and the
//!   refusals
//!
//! ## Does not own
//! - Order across writes (the store and tool tests)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::cli_read_test_support::{json_of, run_state, seed_failure, seed_task, state};
use clio_mcp::runtime::McpState;
use serde_json::json;
use std::process::ExitCode;
use std::sync::Arc;

fn history_state() -> Arc<McpState> {
    let s = state();
    seed_task(&s, "bank-a", "t1", "Run tests");
    seed_task(&s, "bank-a", "t1", "Run tests again");
    seed_task(&s, "bank-a", "t2", "Publish the notes");
    seed_failure(&s, "bank-a", "t1", 1, "retry once");
    seed_failure(&s, "bank-a", "t2", 4, "check the links");
    s
}

fn answer(s: &Arc<McpState>, verb: &str, args: &[&str], text: bool) -> String {
    let (code, out, err) = run_state(verb, args, s, text);
    assert_eq!(code, ExitCode::from(0), "{verb} {args:?}: {err}");
    out
}

#[test]
fn task_list_pages_the_latest_version_of_every_task() {
    let s = history_state();
    let all = json_of(&answer(&s, "task list", &["--bank", "bank-a"], false));
    assert_eq!(all["tasks"].as_array().map(Vec::len), Some(2), "{all}");
    assert_eq!(
        (&all["total"], &all["limit"], &all["truncated"]),
        (&json!(2), &json!(50), &json!(false))
    );

    let args = ["--bank", "bank-a", "--limit", "1"];
    let first = json_of(&answer(&s, "task list", &args, false));
    assert_eq!(first["truncated"], json!(true), "{first}");
    let args = ["--bank", "bank-a", "--limit", "1", "--offset", "1"];
    let last = json_of(&answer(&s, "task list", &args, false));
    assert_eq!(
        (&last["offset"], &last["truncated"]),
        (&json!(1), &json!(false))
    );
    assert_ne!(first["tasks"][0]["task_id"], last["tasks"][0]["task_id"]);

    let text = answer(&s, "task list", &["--bank", "bank-a"], true);
    assert!(text.starts_with("tasks: 2 of 2 (offset 0)\n"), "{text}");
    assert!(text.contains("t1 v2 "), "{text}");
    assert!(text.contains("t2 v1 "), "{text}");
}

#[test]
fn failure_list_without_a_task_id_lists_the_bank() {
    let s = history_state();
    let all = json_of(&answer(&s, "failure list", &["--bank", "bank-a"], false));
    assert_eq!(all["failures"].as_array().map(Vec::len), Some(2), "{all}");
    assert_eq!(
        (&all["total"], &all["truncated"]),
        (&json!(2), &json!(false))
    );

    let args = ["--bank", "bank-a", "--limit", "1"];
    let page = json_of(&answer(&s, "failure list", &args, false));
    assert_eq!(page["truncated"], json!(true), "{page}");

    let args = ["--bank", "bank-a", "--limit", "500"];
    let text = answer(&s, "failure list", &args, true);
    assert!(
        text.starts_with("failures: 2 of 2 (offset 0) (limit 200, lowered from 500)\n"),
        "{text}"
    );
    assert!(text.contains("t1 attempt 1"), "{text}");
    assert!(text.contains("t2 attempt 4"), "{text}");
}

#[test]
fn list_usage_errors_exit_two() {
    let s = history_state();
    let cases: &[(&str, &[&str])] = &[
        ("task list", &["t1"]),
        ("task list", &["--limit", "0"]),
        ("task list", &["--offset", "x"]),
        ("failure list", &["--limit", "x"]),
        ("failure list", &["t1", "--offset", "1"]),
    ];
    for &(verb, args) in cases {
        let (code, out, err) = run_state(verb, args, &s, false);
        assert_eq!(code, ExitCode::from(2), "{verb} {args:?}: {out}{err}");
        assert!(err.contains("\"code\":\"usage\""), "{verb} {args:?}: {err}");
    }
    let (_, _, err) = run_state("failure list", &["t1", "--offset", "1"], &s, false);
    assert!(err.contains("does not apply with a TASK_ID"), "{err}");
}
