// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the `inspect` selection flags end to end.
//!
//! ## Owns
//! - `--episodic-type`, `--subject-id`, their `--filter` keys, and `task_id`
//!   on task and failure rows
//! - The failure of the command when the key store cannot be read
//!
//! ## Does not own
//! - The command implementation under test (`cli_read_core`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::cli_read_test_support::{json_of, run_state, seed_failure, seed_item, seed_task, state};
use clio_mcp::runtime::{McpOpenOptions, McpState};
use serde_json::{Value, json};
use std::process::ExitCode;
use std::sync::Arc;

fn history_state() -> Arc<McpState> {
    let s = state();
    seed_task(&s, "bank-a", "t1", "Run tests");
    seed_task(&s, "bank-a", "t2", "Publish the notes");
    seed_failure(&s, "bank-a", "t1", 1, "retry once");
    seed_item(&s, "bank-a", "itm-1", "terse answers");
    s
}

fn inspect(s: &Arc<McpState>, args: &[&str]) -> Value {
    let args = [&["--bank", "bank-a"], args].concat();
    let (code, out, err) = run_state("inspect", &args, s, false);
    assert_eq!(code, ExitCode::from(0), "{args:?}: {err}");
    json_of(&out)
}

/// The `task_id` of every listed row, sorted; `-` for a row without one.
fn task_ids(payload: &Value) -> Vec<String> {
    let mut ids: Vec<_> = payload["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|row| row["task_id"].as_str().unwrap_or("-").to_owned())
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn inspect_selects_by_episodic_type_and_names_the_task() {
    let s = history_state();
    assert_eq!(task_ids(&inspect(&s, &[])), ["-", "t1", "t1", "t2"]);

    let tasks = inspect(&s, &["--episodic-type", "task"]);
    assert_eq!(task_ids(&tasks), ["t1", "t2"], "{tasks}");
    assert_eq!(tasks["total"], json!(2), "{tasks}");
    let args = [
        "--episodic-type",
        "task",
        "--validity",
        "active",
        "--include-discarded",
        "--limit",
        "1",
        "--offset",
        "1",
    ];
    let last = inspect(&s, &args);
    assert_eq!(last["items"].as_array().map(Vec::len), Some(1), "{last}");
    assert_eq!(last["total"], json!(2), "{last}");

    let failures = inspect(&s, &["--filter", r#"{"episodic_type":"failure"}"#]);
    assert_eq!(task_ids(&failures), ["t1"], "{failures}");
    assert_eq!(failures["total"], json!(1), "{failures}");
}

#[test]
fn inspect_selects_by_data_subject() {
    let s = history_state();
    let flagged = inspect(&s, &["--subject-id", "t1"]);
    assert_eq!(task_ids(&flagged), ["t1", "t1"], "{flagged}");
    assert_eq!(flagged["total"], json!(2), "{flagged}");

    let keyed = inspect(&s, &["--filter", r#"{"subject_id":"s"}"#]);
    assert_eq!(task_ids(&keyed), ["-"], "{keyed}");
}

#[test]
fn inspect_fails_when_the_key_store_cannot_be_read() {
    clio_config::secret_seal::test_key::install_process_key(
        [0x6b; clio_config::secret_key::KEY_LEN],
    );
    let dir = std::env::temp_dir().join(format!("clio-cli-inspect-keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let keys = dir.join("clio.kms.json");
    let options = McpOpenOptions {
        kms_path: Some(keys.clone()),
        ..McpOpenOptions::default()
    };
    let s = McpState::open_with_effective(&options, &json!({})).expect("state");
    seed_item(&s, "bank-a", "itm-1", "terse answers");
    std::fs::write(&keys, [b'x'; 8192]).expect("damage the key store");

    let (code, out, err) = run_state("inspect", &["--bank", "bank-a"], &s, false);
    assert_eq!(code, ExitCode::from(1), "{out}{err}");
    assert!(!out.contains("itm-1"), "{out}");
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn a_filter_inspect_cannot_read_names_the_accepted_keys() {
    let s = history_state();
    for filter in [r#"{"task_id":"t1"}"#, "{oops", "[1]"] {
        let args = ["--bank", "bank-a", "--filter", filter];
        let (code, out, err) = run_state("inspect", &args, &s, false);
        assert_eq!(code, ExitCode::from(2), "{filter}: {out}{err}");
        assert!(err.contains("episodic_type"), "{filter}: {err}");
        assert!(err.contains("subject_id"), "{filter}: {err}");
    }
}
