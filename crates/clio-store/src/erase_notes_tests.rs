// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule an erasure uses to decide which rows
//! keep their free text.
//!
//! ## Owns
//! - Rows about a stored record or link, which keep their text
//! - Rows about an erased, removed, or unknown record, which do not
//! - Rows about the bank, and the operations that count as such
//! - Which rows hold text at all, and where an explicit edge id is cut
//! - The guard that every text input of the published tools is listed
//!
//! ## Does not own
//! - The rewrite on either backend (`sqlite_erase_notes_tests`, `note_purge_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{BANK_OPERATIONS, Stored, holds_text, notes_by_bank};
use crate::assoc::{coactivation_id, cut_explicit_id, explicit_id};
use crate::erase_sync_copies::{KIND_ASSOC, KIND_BELIEF, KIND_ITEM, SyncErasure};
use serde_json::Value;
use std::collections::BTreeSet;

fn erasure() -> SyncErasure {
    let mut erasure = SyncErasure::new("subject");
    erasure.add("bank", KIND_ITEM, ["item".to_owned()]);
    erasure.add("bank", KIND_BELIEF, ["belief".to_owned()]);
    erasure.add("bank", KIND_ASSOC, ["erased-link".to_owned()]);
    erasure
}

/// The erased item keeps its row, as it does in the items table.
fn stored() -> Stored {
    let mut stored = Stored::default();
    stored
        .records
        .extend(["item", "kept", "other", "kept-belief"].map(str::to_owned));
    for (id, ends) in [("link", ["kept", "other"]), ("half", ["kept", "item"])] {
        stored.links.insert(id.into(), ends.map(str::to_owned));
    }
    stored
}

#[test]
fn a_row_about_a_stored_record_keeps_its_text() {
    let (erasure, stored) = (erasure(), stored());
    let notes = &notes_by_bank(&erasure, "bank")["bank"];
    for (item_id, detail) in [
        ("kept", r#"{"reason":"text"}"#),
        ("kept-belief", r#"{"reason":"text"}"#),
        ("link", r#"{"relationship":"text"}"#),
        ("kept", r#"{"source_id":"other","relationship":"text"}"#),
        ("kept", "not json"),
    ] {
        assert!(
            notes.keeps(&stored, "any_operation", Some(item_id), detail),
            "{item_id} {detail}"
        );
    }
}

#[test]
fn a_row_about_an_erased_removed_or_unknown_record_does_not_keep_its_text() {
    let (erasure, stored) = (erasure(), stored());
    let notes = &notes_by_bank(&erasure, "bank")["bank"];
    let pruned = coactivation_id("bank", "kept", "other");
    for (item_id, detail) in [
        (Some("item"), "{}"),
        (Some("belief"), "{}"),
        (Some("erased-link"), "{}"),
        (Some("half"), "{}"),
        (Some("unknown"), "{}"),
        (Some(pruned.as_str()), r#"{"reason":"text"}"#),
        (None, r#"{"reason":"text"}"#),
        (Some("kept"), r#"{"source_id":"item"}"#),
        (Some("kept"), r#"{"source_id":"unknown"}"#),
        (Some("kept"), r#"{"source_id":5}"#),
        (Some("kept"), r#"{"closed_ids":["other",{"id":"item"}]}"#),
    ] {
        assert!(
            !notes.keeps(&stored, "any_operation", item_id, detail),
            "{item_id:?} {detail}"
        );
    }
}

#[test]
fn a_row_about_the_bank_keeps_its_text_unless_it_names_an_erased_record() {
    let (erasure, stored) = (erasure(), stored());
    let notes = &notes_by_bank(&erasure, "bank")["bank"];
    for operation in BANK_OPERATIONS {
        assert!(notes.keeps(&stored, operation, None, "{}"), "{operation}");
    }
    let request = Some("request");
    assert!(notes.keeps(&stored, "subject_request_close", request, "{}"));
    assert!(!notes.keeps(&stored, "a_new_operation", None, "{}"));
    assert!(!notes.keeps(&stored, "a_new_operation", request, "{}"));
    assert!(!notes.keeps(&stored, "assoc_reinforce", None, r#"{"ids":["item"]}"#));
    assert!(!notes.keeps(&stored, "assoc_reinforce", Some("belief"), "{}"));
}

#[test]
fn the_bank_an_erasure_was_asked_in_is_judged_with_nothing_erased() {
    let (erasure, stored) = (SyncErasure::new("subject"), stored());
    let banks = notes_by_bank(&erasure, "bank");
    assert_eq!(banks.keys().collect::<Vec<_>>(), [&"bank"]);
    assert!(banks["bank"].keeps(&stored, "discard", Some("item"), "{}"));
    assert!(!banks["bank"].keeps(&stored, "correct", Some("a-deleted-belief"), "{}"));
}

#[test]
fn an_item_erased_before_counts_as_erased() {
    let erasure = SyncErasure::new("subject");
    let mut stored = stored();
    stored.erased.insert("item".into());
    let notes = &notes_by_bank(&erasure, "bank")["bank"];
    for (operation, item_id, detail) in [
        ("discard", Some("item"), "{}"),
        ("graph_link", Some("half"), "{}"),
        ("discard", Some("kept"), r#"{"source_id":"item"}"#),
        ("assoc_reinforce", None, r#"{"ids":["item"]}"#),
    ] {
        assert!(
            !notes.keeps(&stored, operation, item_id, detail),
            "{operation} {item_id:?} {detail}"
        );
    }
    assert!(notes.keeps(&stored, "discard", Some("kept"), "{}"));
}

#[test]
fn only_a_row_with_free_text_is_rewritten() {
    let edge = explicit_id("bank", "a", "b", "text");
    for (item_id, detail) in [
        (None, r#"{"reason":"text"}"#),
        (None, r#"{"note":null}"#),
        (None, r#"{"relationship":"text"}"#),
        (None, r#"{"edge_id":"text"}"#),
        (None, "not json"),
        (None, r#"["text"]"#),
        (None, r#"{"key":"\u0000"}"#),
        (Some(edge.as_str()), "{}"),
    ] {
        assert!(holds_text(item_id, detail), "{item_id:?} {detail}");
    }
    let cut = cut_explicit_id(&edge);
    for (item_id, detail) in [
        (None, "{}"),
        (None, r#"{"reason":"[erased]","key":"text"}"#),
        (None, r#"{"erased": true}"#),
        (cut, "{}"),
        (Some("item"), "{}"),
    ] {
        assert!(!holds_text(item_id, detail), "{item_id:?} {detail}");
    }
}

#[test]
fn an_edge_id_loses_only_its_relationship_and_only_once() {
    let edge = explicit_id("bank", "other", "item", "relationship");
    let bare = cut_explicit_id(&edge).expect("explicit edge");
    assert_eq!(bare, "expl\u{1f}bank\u{1f}item\u{1f}other");
    assert_eq!(cut_explicit_id(bare), None);
    let imported = format!("{}#bank", explicit_id("source", "x", "y", "text"));
    assert_eq!(
        cut_explicit_id(&imported),
        Some("expl\u{1f}source\u{1f}x\u{1f}y")
    );
}

#[test]
fn an_edge_id_with_extra_separators_keeps_only_its_bank() {
    for (bank, from, to, text) in [
        ("bank", "other", "item", "a\u{1f}relationship"),
        ("bank", "two\u{1f}parts", "a", "relationship"),
        ("two\u{1f}parts", "a", "b", "relationship"),
        ("bank", "a", "b", "\u{1f}\u{1f}\u{1f}"),
    ] {
        let edge = explicit_id(bank, from, to, text);
        let bare = cut_explicit_id(&edge).expect("cut");
        let first = bank.split('\u{1f}').next().unwrap_or(bank);
        assert_eq!(bare, format!("expl\u{1f}{first}"), "{edge:?}");
        assert_eq!(cut_explicit_id(bare), None, "{edge:?}");
    }
}

#[test]
fn an_id_that_is_not_an_explicit_edge_id_is_not_cut() {
    for id in [
        coactivation_id("bank", "a", "b"),
        "item".into(),
        "expl".into(),
        "explicit\u{1f}bank\u{1f}a\u{1f}b\u{1f}text".into(),
        "expl\u{1f}bank".into(),
        "expl\u{1f}bank\u{1f}a\u{1f}b".into(),
    ] {
        assert_eq!(cut_explicit_id(&id), None, "{id:?}");
    }
}

/// Tool inputs that take a caller's free text about a record, each with the
/// store writes of `seed_notes` that carry it.
const NOTE_INPUTS: [(&str, &str); 8] = [
    ("correct.reason", "correct_item, correct_belief_context"),
    ("discard.reason", "discard_item"),
    (
        "graph_link.relationship",
        "put_assoc_edge, graph_link audit",
    ),
    ("hygiene_clean.note", "set_hygiene_flag, insert_hygiene_log"),
    ("hygiene_clean.reason", "insert_hygiene_log, discard_item"),
    ("import.reason", "import_force audit"),
    ("shared_discard.reason", "discard_item"),
    ("validate.note", "validate_attest audit"),
];

/// Tool inputs that take free text about a subject request or a sync mutation.
const REQUEST_TEXT_INPUTS: [&str; 3] = [
    "subject_request_copy.exception_reason",
    "subject_request_exception.reason",
    "sync_ack_skip.reason",
];

/// Input names that mark free text about a record or a request.
const NOTE_NAMES: [&str; 4] = ["exception_reason", "note", "reason", "relationship"];

/// Every other text input name: ids, times, addresses, settings, request
/// fields, and the content of a record. The list makes a new name fail the
/// guard, so that its author decides where its text is stored.
const OTHER_TEXT_NAMES: &str = "actions as_of bank banks belief_id_or_proposition bind category content content_mode \
    context copy_id cursor custody deadline definition destination end evidence_ref gist \
    gist_ref id item_id item_ids key legal_basis lesson mission_statement name \
    new_content new_value node_id object owner path peer_id plan_id predicate \
    product_path proof_ref proposition provider query query_anchor reason_code recipient \
    remote replacement_id request_id required_action scope seed_id session snapshot_ref \
    source source_id source_memory_id source_text start state status steps subject subject_id sync_key \
    sync_mutation_id target target_id task_id task_id_or_query text time_end time_start \
    timestamp token token_file turn_text updated_at valid_from valid_until value \
    what_failed";

/// Collect `tool.input` for every input of a tool schema that takes free text:
/// a string with no fixed set of values.
fn text_inputs(schema: &Value, tool: &str, name: &str, found: &mut BTreeSet<(String, String)>) {
    match schema {
        Value::Object(keys) => {
            let kind = &keys.get("type");
            let is_text = kind.is_some_and(|kind| {
                kind == "string"
                    || kind
                        .as_array()
                        .is_some_and(|kinds| kinds.contains(&"string".into()))
            });
            if is_text && !keys.contains_key("enum") && !keys.contains_key("const") {
                found.insert((tool.to_owned(), name.to_owned()));
            }
            for (key, value) in keys {
                match value.as_object() {
                    Some(named) if key == "properties" || key == "$defs" => {
                        for (name, value) in named {
                            text_inputs(value, tool, name, found);
                        }
                    }
                    _ => text_inputs(value, tool, name, found),
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                text_inputs(value, tool, name, found);
            }
        }
        _ => {}
    }
}

#[test]
fn every_text_input_of_the_published_tools_is_listed() {
    let pack = include_str!("../../clio-mcp/tests/fixtures/schema_pack.json");
    let pack: Value = serde_json::from_str(pack).expect("schema pack");
    let mut found = BTreeSet::new();
    for tool in pack["tools"].as_array().expect("tools") {
        let name = tool["name"].as_str().expect("tool name");
        text_inputs(&tool["inputSchema"], name, "", &mut found);
    }
    assert!(found.len() > 100, "{}", found.len());

    let names: BTreeSet<&str> = found.iter().map(|(_, name)| name.as_str()).collect();
    let listed: BTreeSet<&str> = NOTE_NAMES
        .into_iter()
        .chain(OTHER_TEXT_NAMES.split(' '))
        .collect();
    assert_eq!(
        names, listed,
        "decide where the text of a new input is stored"
    );

    let notes: BTreeSet<String> = found
        .iter()
        .filter(|(_, name)| NOTE_NAMES.contains(&name.as_str()))
        .map(|(tool, name)| format!("{tool}.{name}"))
        .collect();
    let listed: BTreeSet<String> = NOTE_INPUTS
        .iter()
        .map(|(input, _)| *input)
        .chain(REQUEST_TEXT_INPUTS)
        .map(str::to_owned)
        .collect();
    assert_eq!(
        notes, listed,
        "plant a marker through a new free-text input"
    );
}
