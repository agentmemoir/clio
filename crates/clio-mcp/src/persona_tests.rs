// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Tests for the `persona_get` read answer.

use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use serde_json::{Value, json};
use std::sync::Arc;

fn state() -> Arc<McpState> {
    McpState::open_with_effective(&McpOpenOptions::default(), &serde_json::json!({}))
        .expect("state")
}

#[allow(clippy::needless_pass_by_value)]
fn call(state: &McpState, name: &str, args: Value) -> Value {
    dispatch(state, name, &args)
}

#[test]
fn persona_get_returns_the_stored_stable_entry() {
    let s = state();
    let put = call(
        &s,
        "persona_put_stable",
        json!({"key": "style", "value": "concise", "timestamp": "2024-01-01T00:00:00Z"}),
    );
    assert_eq!(put["ok"], json!(true), "{put}");
    let persona = call(&s, "persona_get", json!({}));
    assert_eq!(persona["ok"], json!(true), "{persona}");
    assert_eq!(
        persona["document"]["stable"][0]["key"],
        json!("style"),
        "{persona}"
    );
}

#[test]
fn persona_get_on_an_empty_persona_names_retrieve() {
    let s = state();
    let persona = call(&s, "persona_get", json!({}));
    assert_eq!(persona["ok"], json!(true), "{persona}");
    let note = persona["note"].clone();
    assert!(
        note.as_str().is_some_and(|text| text.contains("retrieve")),
        "note is {note}: {persona}"
    );
}
