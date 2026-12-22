// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the row-matching rules an erasure uses to find
//! the audit rows that describe an erased record.
//!
//! ## Owns
//! - Item, belief, edge, and source-item matches, and the rows that must not match
//!
//! ## Does not own
//! - The rewrite on either backend (`sqlite_erase_notes_tests`, `note_purge_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::notes_by_bank;
use crate::assoc::{coactivation_id, explicit_id};
use crate::erase_sync_copies::{KIND_ASSOC, KIND_BELIEF, KIND_ITEM, KIND_TASK, SyncErasure};

fn erasure() -> SyncErasure {
    let mut erasure = SyncErasure::new("subject");
    erasure.add("bank", KIND_ITEM, ["item".to_owned()]);
    erasure.add("bank", KIND_BELIEF, ["belief".to_owned()]);
    erasure.add("bank", KIND_TASK, ["task".to_owned()]);
    erasure
}

#[test]
fn a_row_matches_through_its_item_its_edge_or_its_source_item() {
    let erasure = erasure();
    let notes = &notes_by_bank(&erasure)["bank"];
    let edge = explicit_id("bank", "zz-other", "item", "relationship");
    for (item_id, detail) in [
        (Some("item"), "{}"),
        (Some("belief"), "{}"),
        (Some(edge.as_str()), "{}"),
        (Some("other"), r#"{"source_id":"item"}"#),
        (None, r#"{"source_id":"item"}"#),
    ] {
        assert!(notes.describes(item_id, detail), "{item_id:?}");
    }
}

#[test]
fn a_row_of_another_record_does_not_match() {
    let erasure = erasure();
    let notes = &notes_by_bank(&erasure)["bank"];
    let edge = explicit_id("bank", "a", "b", "item");
    let elsewhere = explicit_id("bank-2", "a", "b", "item");
    for (item_id, detail) in [
        (Some("other"), r#"{"reason":"item"}"#),
        (Some("task"), "{}"),
        (Some(edge.as_str()), "{}"),
        (Some(elsewhere.as_str()), "{}"),
        (None, "not json"),
    ] {
        assert!(!notes.describes(item_id, detail), "{item_id:?}");
    }
}

#[test]
fn an_edge_id_loses_only_its_relationship_and_only_once() {
    let erasure = erasure();
    let notes = &notes_by_bank(&erasure)["bank"];
    let edge = explicit_id("bank", "other", "item", "relationship");
    let bare = notes.bare_edge_id(&edge).expect("explicit edge");
    assert_eq!(bare, "expl\u{1f}bank\u{1f}item\u{1f}other");
    assert_eq!(notes.bare_edge_id(bare), None);
}

#[test]
fn an_edge_id_built_for_another_bank_is_cut_too() {
    let mut erasure = erasure();
    let known = explicit_id("source", "x", "y", "relationship");
    let coactivation = coactivation_id("source", "x", "y");
    erasure.add("bank", KIND_ASSOC, [known.clone(), coactivation.clone()]);
    erasure.add(
        "bank",
        KIND_ITEM,
        ["one#bank", "two#mid#bank"].map(str::to_owned),
    );
    let notes = &notes_by_bank(&erasure)["bank"];
    for (id, bare) in [
        (known, Some("x\u{1f}y")),
        (
            explicit_id("source", "a", "item", "text"),
            Some("a\u{1f}item"),
        ),
        (
            explicit_id("source", "a", "one", "text#bank"),
            Some("a\u{1f}one"),
        ),
        (
            explicit_id("source", "a", "two", "text#mid#bank"),
            Some("a\u{1f}two"),
        ),
        (explicit_id("source", "a", "one", "text"), None),
        (explicit_id("source", "a", "on", "text#bank"), None),
    ] {
        let bare = bare.map(|ends| format!("expl\u{1f}source\u{1f}{ends}"));
        assert_eq!(notes.bare_edge_id(&id), bare.as_deref(), "{id:?}");
    }
    assert!(notes.describes(Some(&coactivation), "{}"));
    assert_eq!(notes.bare_edge_id(&coactivation), None);
}

#[test]
fn an_edge_id_with_extra_separators_keeps_only_its_bank() {
    let mut erasure = erasure();
    erasure.add("bank", KIND_ITEM, ["two\u{1f}parts".to_owned()]);
    let notes = &notes_by_bank(&erasure)["bank"];
    let many = "\u{1f}".repeat(14);
    for (from, to, text) in [
        ("other", "item", "a\u{1f}relationship"),
        ("item\u{1f}", "item~", "relationship"),
        ("two\u{1f}parts", "a", "relationship"),
        ("two\u{1f}parts", "zz\u{1f}other", "a\u{1f}relationship"),
        ("a", "b", many.as_str()),
    ] {
        let edge = explicit_id("bank", from, to, text);
        let bare = notes.bare_edge_id(&edge);
        assert_eq!(bare, Some("expl\u{1f}bank"), "{edge:?}");
    }
    assert_eq!(notes.bare_edge_id("expl\u{1f}bank"), None);
}

#[test]
fn an_edge_id_with_extra_separators_and_no_erased_endpoint_stays() {
    let erasure = erasure();
    let notes = &notes_by_bank(&erasure)["bank"];
    let most = "\u{1f}".repeat(13);
    for (from, to, text) in [
        ("two\u{1f}parts", "b", "item"),
        ("a", "items\u{1f}", "relationship"),
        ("a", "b", most.as_str()),
    ] {
        let edge = explicit_id("bank", from, to, text);
        assert_eq!(notes.bare_edge_id(&edge), None, "{edge:?}");
    }
}
