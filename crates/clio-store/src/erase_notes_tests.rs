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
