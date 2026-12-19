// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Tests for the dead-letter envelope match of `erase_sync_copies`.
//!
//! Test-only. Never compiled into production builds.

use super::*;
use serde_json::json;

fn erasure() -> SyncErasure {
    let mut e = SyncErasure::new("subj-erased");
    e.add(KIND_ITEM, ["item-1".to_owned()]);
    e.add(KIND_BELIEF, ["belief-1".to_owned()]);
    e
}

fn envelope(kind: &str, id: &str, data: &serde_json::Value) -> String {
    json!({
        "entity_kind": kind,
        "entity_id": id,
        "content": {"mode": "plain", "data": data},
    })
    .to_string()
}

#[test]
fn an_envelope_naming_an_erased_record_matches() {
    let e = erasure();
    assert!(e.names_envelope(&envelope("belief", "belief-1", &json!({}))));
    assert!(e.names_envelope(&envelope("item", "item-1", &json!({}))));
    // The same id under another kind is another record.
    assert!(!e.names_envelope(&envelope("triple", "item-1", &json!({}))));
}

#[test]
fn nested_subject_content_matches() {
    let e = erasure();
    let task = json!({"item": {"id": "x", "subject_id": "subj-erased"}, "task": {"task_id": "t"}});
    assert!(e.names_envelope(&envelope("task", "t", &task)));
    let other = json!({"item": {"id": "x", "subject_id": "subj-other"}});
    assert!(!e.names_envelope(&envelope("task", "t", &other)));
}

#[test]
fn an_edge_to_an_erased_item_matches() {
    let e = erasure();
    let edge = json!({"id": "edge-9", "source_id": "item-2", "target_id": "item-1"});
    assert!(e.names_envelope(&envelope("assoc_edge", "edge-9", &edge)));
    let unrelated = json!({"id": "edge-8", "source_id": "item-2", "target_id": "item-3"});
    assert!(!e.names_envelope(&envelope("assoc_edge", "edge-8", &unrelated)));
}

#[test]
fn malformed_or_blanked_envelopes_do_not_match() {
    let e = erasure();
    assert!(!e.names_envelope("not json"));
    assert!(!e.names_envelope(r#"{"erased":true}"#));
}
