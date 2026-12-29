// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing `task_list`, `failure_list`, and the
//! `inspect` task and subject selections over the MCP dispatch.
//!
//! ## Owns
//! - Order, paging, bank isolation, and the bank grant of the two lists
//! - `task_id` on listed task and failure items
//!
//! ## Does not own
//! - The page queries (`clio-store`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::principal::Principal;
use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use clio_types::Actor;
use serde_json::{Value, json};

fn call(state: &McpState, name: &str, args: &Value) -> Value {
    let out = dispatch(state, name, args);
    assert_eq!(out["ok"], json!(true), "{name}: {out}");
    out
}

/// `bank-a` holds two tasks (`t-1` written twice) and one failure of each;
/// `bank-b` holds one task and its failure.
fn seeded() -> std::sync::Arc<McpState> {
    let state =
        McpState::open_with_effective(&McpOpenOptions::default(), &json!({})).expect("state");
    let writes = [
        ("bank-a", "t-1", "compile the release build", 1),
        ("bank-a", "t-2", "publish the changelog page", 2),
        ("bank-a", "t-1", "compile and sign the release build", 3),
        ("bank-b", "t-9", "rotate the staging credentials", 4),
    ];
    for (bank, task_id, definition, day) in writes {
        let out = call(
            &state,
            "task_upsert",
            &json!({
                "bank": bank, "actor": "agent", "task_id": task_id,
                "definition": definition, "status": "running",
                "timestamp": format!("2026-01-0{day}T00:00:00Z")
            }),
        );
        assert_eq!(out["outcome"], json!("stored"), "{out}");
    }
    let failures = [
        ("bank-a", "t-1", "the linker ran out of memory", 5),
        ("bank-a", "t-2", "the page build missed an image", 6),
        ("bank-b", "t-9", "the old token was still cached", 7),
    ];
    for (bank, task_id, what, day) in failures {
        let out = call(
            &state,
            "failure_record",
            &json!({
                "bank": bank, "actor": "agent", "task_id": task_id, "attempt_n": 1,
                "what_failed": what, "lesson": format!("check first: {what}"),
                "timestamp": format!("2026-01-0{day}T00:00:00Z")
            }),
        );
        assert_eq!(out["outcome"], json!("stored"), "{out}");
    }
    state
}

fn column<'a>(rows: &'a Value, key: &str) -> Vec<&'a str> {
    rows.as_array()
        .expect("rows")
        .iter()
        .map(|row| row[key].as_str().unwrap_or("-"))
        .collect()
}

#[test]
fn task_list_answers_the_latest_version_of_every_task_newest_first() {
    let state = seeded();
    let all = call(&state, "task_list", &json!({"bank": "bank-a"}));
    assert_eq!(column(&all["tasks"], "task_id"), ["t-1", "t-2"], "{all}");
    assert_eq!(all["tasks"][0]["version"], json!(2), "{all}");
    assert_eq!(
        (&all["total"], &all["limit"], &all["offset"]),
        (&json!(2), &json!(50), &json!(0))
    );

    let page = call(
        &state,
        "task_list",
        &json!({"bank": "bank-a", "limit": 500, "offset": 1}),
    );
    assert_eq!(column(&page["tasks"], "task_id"), ["t-2"], "{page}");
    assert_eq!(
        (&page["total"], &page["limit"], &page["offset"]),
        (&json!(2), &json!(200), &json!(1))
    );
}

#[test]
fn failure_list_answers_every_failure_of_the_bank_newest_first() {
    let state = seeded();
    let all = call(&state, "failure_list", &json!({"bank": "bank-a"}));
    assert_eq!(column(&all["failures"], "task_id"), ["t-2", "t-1"], "{all}");
    assert_eq!(all["total"], json!(2), "{all}");

    let page = call(
        &state,
        "failure_list",
        &json!({"bank": "bank-a", "limit": 1, "offset": 1}),
    );
    assert_eq!(column(&page["failures"], "task_id"), ["t-1"], "{page}");
    assert_eq!(
        (&page["total"], &page["limit"], &page["offset"]),
        (&json!(2), &json!(1), &json!(1))
    );
}

#[test]
fn inspect_selects_by_episodic_type_and_subject_and_names_the_task() {
    let state = seeded();
    let inspect = |filter: Value| {
        call(
            &state,
            "inspect",
            &json!({"bank": "bank-a", "filter": filter}),
        )
    };
    let tasks = inspect(json!({"episodic_type": "task"}));
    assert_eq!(
        column(&tasks["items"], "episodic_type"),
        ["task"; 3],
        "{tasks}"
    );
    let mut named = column(&tasks["items"], "task_id");
    named.sort_unstable();
    assert_eq!(named, ["t-1", "t-1", "t-2"], "{tasks}");
    assert_eq!(tasks["total"], json!(3), "{tasks}");

    let failures = inspect(json!({"episodic_type": "failure"}));
    assert_eq!(
        column(&failures["items"], "task_id"),
        ["t-1", "t-2"],
        "{failures}"
    );

    let subject = inspect(json!({"subject_id": "t-2"}));
    assert_eq!(
        column(&subject["items"], "task_id"),
        ["t-2", "t-2"],
        "{subject}"
    );
    assert_eq!(subject["total"], json!(2), "{subject}");

    let gists = inspect(json!({"episodic_type": "gist"}));
    assert_eq!((&gists["items"], &gists["total"]), (&json!([]), &json!(0)));
}

#[test]
fn the_lists_and_filters_keep_the_bank_grant() {
    let state = seeded();
    let unknown = dispatch(&state, "task_list", &json!({"bank": "bank-none"}));
    assert_eq!(unknown["code"], json!("not_found"), "{unknown}");

    let bound = state.with_principal(Principal::new(
        "ci".into(),
        Actor::Agent,
        vec!["bank-a".into()],
    ));
    for name in ["task_list", "failure_list", "inspect"] {
        call(&bound, name, &json!({"bank": "bank-a"}));
        let refused = dispatch(&bound, name, &json!({"bank": "bank-b"}));
        assert_eq!(refused["code"], json!("forbidden"), "{name}: {refused}");
    }
}
