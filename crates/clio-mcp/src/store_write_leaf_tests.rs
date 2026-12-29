// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a store succeeds when the tree of
//! the bank already holds a leaf for the item it writes, as a tree load can
//! leave it.
//!
//! ## Owns
//! - The attach of a write against a leaf placed before it
//!
//! ## Does not own
//! - Which items a tree load gives a leaf (`clio-write`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use clio_write::memtree::AttachLeaf;
use serde_json::json;

#[test]
fn a_leaf_placed_before_the_attach_does_not_fail_the_store() {
    let state =
        McpState::open_with_effective(&McpOpenOptions::default(), &json!({})).expect("state");
    let placed = AttachLeaf {
        item_id: "itm-1".into(),
        bank_id: "bank-a".into(),
        interval_start: "2026-06-01T00:00:00Z".into(),
        interval_end: "2026-06-01T00:00:00Z".into(),
        gist: None,
        task_id: None,
    };
    let mut forest = state.forest.lock().expect("forest");
    forest.tree_mut("bank-a").attach_leaf(placed).expect("leaf");
    drop(forest);

    let out = dispatch(
        &state,
        "store",
        &json!({
            "item": {
                "id": "itm-1",
                "subject_id": "subj-1",
                "gist": "prefers terse answers",
                "snapshot": {"entity": "terse answers", "amount": 1, "date": "2024-01-01"}
            },
            "category": "persona",
            "epistemic_kind": "fact",
            "source_text": "The user prefers terse answers (1 note since 2024-01-01).",
            "bank": "bank-a",
            "actor": "agent"
        }),
    );
    assert_eq!(out["ok"], json!(true), "{out}");
}
