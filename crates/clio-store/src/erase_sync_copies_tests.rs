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
    assert!(!e.names_envelope(BANK, crate::REFUSED_SYNC_PAYLOAD));
    let cipher = json!({"entity_kind": "item", "entity_id": "x", "content": {"mode": "cipher", "data": {"subject_id": "subj-erased"}}});
    assert!(!e.names_envelope(BANK, &cipher.to_string()));
    assert!(!e.names_envelope(
        BANK,
        &json!({"entity_kind": "item", "entity_id": "x"}).to_string()
    ));
}

#[test]
fn dead_letter_subjects_reads_the_owner_where_each_kind_records_it() {
    let owners =
        |kind: &str, data: serde_json::Value| dead_letter_subjects(&envelope(kind, "x", &data));
    let s1 = vec!["s1".to_owned()];
    let none: Vec<String> = Vec::new();
    assert_eq!(owners("item", json!({"subject_id": "s1"})), s1);
    assert_eq!(owners("belief", json!({"subject_id": "s1"})), s1);
    assert_eq!(owners("task", json!({"item": {"subject_id": "s1"}})), s1);
    assert_eq!(owners("failure", json!({"item": {"subject_id": "s1"}})), s1);
    // An edge names items, not subjects; a kind with no owner field owns nothing.
    let edge = json!({"source_id": "i-1", "target_id": "i-2"});
    assert_eq!(owners("assoc_edge", edge), none);
    // A triple names its carrier's subject, or null when it has none.
    assert_eq!(owners("triple", json!({"subject_id": "s1"})), s1);
    assert_eq!(owners("triple", json!({"subject_id": null})), none);
    assert_eq!(owners("persona", json!({"subject_id": "s1"})), none);
    // Client ciphertext, the erased marker, and an unparsable envelope own nothing.
    let cipher =
        json!({"entity_kind": "item", "content": {"mode": "cipher", "data": {"subject_id": "s1"}}});
    assert_eq!(dead_letter_subjects(&cipher.to_string()), none);
    assert_eq!(dead_letter_subjects(ERASED_SYNC_PAYLOAD), none);
    assert_eq!(dead_letter_subjects("not json"), none);
}

/// The node that recorded the owner opened the sealed change. An owner without a
/// subject then says that the change names none.
#[test]
fn a_sealed_change_with_an_owner_without_a_subject_has_an_unknown_owner() {
    let recorded = |subjects: &[&str]| CopyOwner {
        subjects: subjects.iter().map(ToString::to_string).collect(),
        items: vec!["x".to_owned()],
        text_name: None,
    };
    for (kind, unknown) in [
        ("item", true),
        ("belief", true),
        ("task", true),
        ("failure", true),
        ("triple", false),
        ("persona", false),
        ("tombstone_meta", false),
    ] {
        let sealed = json!({"entity_kind": kind, "content": {"mode": "cipher", "data": "sealed"}})
            .to_string();
        assert_eq!(
            owner_unknown(Some(&recorded(&[])), &sealed),
            unknown,
            "{kind}"
        );
        assert!(!owner_unknown(Some(&recorded(&["s1"])), &sealed), "{kind}");
        let unopened = owner_unknown(None, &sealed);
        assert_eq!(unopened, kind == "triple", "{kind}: no owner recorded");
    }
}

/// The close of an item carries no content, sealed or not, so its operation tells
/// that it holds nothing of an unnamed subject. No other sealed change says so.
#[test]
fn only_the_sealed_close_of_an_item_counts_as_empty_by_its_operation() {
    for (kind, op, unknown) in [
        ("item", "discard", false),
        ("item", "invalidate", false),
        ("item", "upsert", true),
        ("item", "archive", true),
        ("task", "discard", true),
        ("assoc_edge", "discard", true),
    ] {
        let sealed = json!({"entity_kind": kind, "op": op, "content": {"mode": "cipher"}});
        let owner = CopyOwner::default();
        assert_eq!(
            owner_unknown(Some(&owner), &sealed.to_string()),
            unknown,
            "{kind} {op}"
        );
    }
}

#[test]
fn only_readable_content_that_names_no_subject_has_an_unknown_owner() {
    let unknown = |kind: &str, data: serde_json::Value| {
        let items_alone = CopyOwner {
            subjects: Vec::new(),
            items: vec!["x".to_owned()],
            text_name: None,
        };
        let envelope = envelope(kind, "x", &data);
        let without = owner_unknown(None, &envelope);
        assert_eq!(owner_unknown(Some(&items_alone), &envelope), without);
        without
    };
    for kind in ["item", "belief", "task", "failure"] {
        assert!(unknown(kind, json!({"gist": "text"})), "{kind}");
        assert!(unknown(kind, json!("text")), "{kind}");
        assert!(!unknown(kind, json!({})), "{kind}: a close has no content");
        assert!(!unknown(kind, json!(null)), "{kind}");
    }
    assert!(!unknown(
        "item",
        json!({"gist": "text", "subject_id": "s1"})
    ));
    for kind in ["persona", "tombstone_meta"] {
        assert!(!unknown(kind, json!({"value": "text"})), "{kind}");
    }
}
