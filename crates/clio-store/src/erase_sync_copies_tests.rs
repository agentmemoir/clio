// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Tests for the dead-letter envelope match of `erase_sync_copies`.
//!
//! Test-only. Never compiled into production builds.

use super::*;
use serde_json::json;

const BANK: &str = "bank-1";

fn erasure() -> SyncErasure {
    let mut e = SyncErasure::new("subj-erased");
    e.add(BANK, KIND_ITEM, ["item-1".to_owned()]);
    e.add(BANK, KIND_BELIEF, ["belief-1".to_owned()]);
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
fn an_envelope_naming_an_erased_record_matches_in_its_bank_only() {
    let e = erasure();
    assert!(e.names_envelope(BANK, &envelope("belief", "belief-1", &json!({}))));
    assert!(e.names_envelope(BANK, &envelope("item", "item-1", &json!({}))));
    // The same id under another kind, or in another bank, is another record.
    assert!(!e.names_envelope(BANK, &envelope("triple", "item-1", &json!({}))));
    assert!(!e.names_envelope("bank-2", &envelope("item", "item-1", &json!({}))));
}

#[test]
fn owned_content_matches_in_any_bank() {
    let e = erasure();
    let item = json!({"id": "x", "subject_id": "subj-erased"});
    assert!(e.names_envelope("bank-2", &envelope("item", "x", &item)));
    let task = json!({"item": {"id": "x", "subject_id": "subj-erased"}, "task": {"task_id": "t"}});
    assert!(e.names_envelope(BANK, &envelope("task", "t", &task)));
    assert!(e.names_envelope(BANK, &envelope("failure", "f", &task)));
    let other = json!({"item": {"id": "x", "subject_id": "subj-other"}});
    assert!(!e.names_envelope(BANK, &envelope("task", "t", &other)));
}

#[test]
fn a_nested_subject_in_another_subjects_record_does_not_match() {
    let e = erasure();
    let other = json!({"id": "x", "subject_id": "subj-other", "snapshot": {"subject_id": "subj-erased", "source_id": "item-1"}});
    assert!(!e.names_envelope(BANK, &envelope("item", "x", &other)));
    let carrier_snapshot =
        json!({"item": {"subject_id": "subj-other", "snapshot": {"subject_id": "subj-erased"}}});
    assert!(!e.names_envelope(BANK, &envelope("task", "t", &carrier_snapshot)));
    // A kind with no owner field never matches on content.
    assert!(!e.names_envelope(
        BANK,
        &envelope("persona", "p", &json!({"subject_id": "subj-erased"}))
    ));
}

#[test]
fn an_edge_to_an_erased_item_of_the_same_bank_matches() {
    let e = erasure();
    let edge = json!({"id": "edge-9", "source_id": "item-2", "target_id": "item-1"});
    assert!(e.names_envelope(BANK, &envelope("assoc_edge", "edge-9", &edge)));
    assert!(!e.names_envelope("bank-2", &envelope("assoc_edge", "edge-9", &edge)));
    let unrelated = json!({"id": "edge-8", "source_id": "item-2", "target_id": "item-3"});
    assert!(!e.names_envelope(BANK, &envelope("assoc_edge", "edge-8", &unrelated)));
}

#[test]
fn ciphertext_malformed_or_blanked_envelopes_do_not_match_on_content() {
    let e = erasure();
    assert!(!e.names_envelope(BANK, "not json"));
    assert!(!e.names_envelope(BANK, ERASED_SYNC_PAYLOAD));
    let cipher = json!({"entity_kind": "item", "entity_id": "x", "content": {"mode": "cipher", "data": {"subject_id": "subj-erased"}}});
    assert!(!e.names_envelope(BANK, &cipher.to_string()));
    assert!(!e.names_envelope(
        BANK,
        &json!({"entity_kind": "item", "entity_id": "x"}).to_string()
    ));
}
