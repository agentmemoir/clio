// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the `retrieve` warning that reports
//! index jobs still queued for the queried bank.
//!
//! ## Owns
//! - The scenario tests for the queue warning: present while queued, gone after
//!   a drain, and absent for another bank's queue
//!
//! ## Does not own
//! - The warning itself (`read_pending_warning`)
//! - The retrieve binding (`read_retrieve`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the pending-index warning.

use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use serde_json::{Value, json};
use std::sync::Arc;

const BANK: &str = "pending-warning";

fn state() -> Arc<McpState> {
    let options = McpOpenOptions {
        default_bank: BANK.into(),
        ..McpOpenOptions::default()
    };
    McpState::open_with_effective(&options, &json!({})).expect("state")
}

/// Store one item in `bank`. No sweeper runs in these tests, so the job stays queued.
fn store(state: &McpState, bank: &str, id: &str) {
    let args = json!({
        "item": {
            "id": id,
            "subject_id": id,
            "gist": format!("pending gist {id}"),
            "snapshot": {"entity": format!("pending gist {id}"), "amount": 1, "date": "2024-01-01"}
        },
        "category": "persona",
        "epistemic_kind": "fact",
        "source_text": format!("pending gist {id} (1 note since 2024-01-01)."),
        "bank": bank,
        "actor": "agent"
    });
    let out: Value = dispatch(state, "store", &args);
    assert_eq!(out["ok"], json!(true), "{out}");
}

/// The queue warnings in a `retrieve` reply on `bank`.
fn queue_warnings(state: &McpState, bank: &str) -> Vec<String> {
    let out: Value = dispatch(
        state,
        "retrieve",
        &json!({"query": "exit drain gist", "bank": bank}),
    );
    assert_eq!(out["ok"], json!(true), "{out}");
    out["warnings"]
        .as_array()
        .expect("warnings list")
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| text.contains("still queued"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn queued_jobs_for_the_bank_add_one_warning_that_names_the_count() {
    let state = state();
    store(&state, BANK, "itm-pending-a");
    store(&state, BANK, "itm-pending-b");
    let warnings = queue_warnings(&state, BANK);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("2 index jobs"), "{warnings:?}");
}

#[test]
fn the_warning_is_gone_once_the_queue_drains() {
    let state = state();
    store(&state, BANK, "itm-pending-c");
    state.drain_index().expect("drain");
    assert_eq!(queue_warnings(&state, BANK), Vec::<String>::new());
}

#[test]
fn another_banks_queue_adds_no_warning() {
    let state = state();
    store(&state, "pending-other", "itm-pending-d");
    assert_eq!(queue_warnings(&state, BANK), Vec::<String>::new());
}
