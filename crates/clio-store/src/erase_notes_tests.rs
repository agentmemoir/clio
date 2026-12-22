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
use crate::assoc::explicit_id;
use crate::erase_sync_copies::{KIND_BELIEF, KIND_ITEM, KIND_TASK, SyncErasure};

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
    let edge = explicit_id("bank", "zz-other", "item", "a\u{1f}relationship");
    for (item_id, detail) in [
        (Some("item"), "{}"),
        (Some("belief"), "{}"),
        (Some(edge.as_str()), "{}"),
        (Some("other"), r#"{"source_id":"item"}"#),
        (None, r#"{"source_id":"item"}"#),
    ] {
        assert!(notes.describes("bank", item_id, detail), "{item_id:?}");
    }
}

#[test]
fn a_row_of_another_record_does_not_match() {
    let erasure = erasure();
    let notes = &notes_by_bank(&erasure)["bank"];
    let edge = explicit_id("bank", "a", "b", "item");
    let elsewhere = explicit_id("bank-2", "a", "item", "rel");
    for (item_id, detail) in [
        (Some("other"), r#"{"reason":"item"}"#),
        (Some("task"), "{}"),
        (Some(edge.as_str()), "{}"),
        (Some(elsewhere.as_str()), "{}"),
        (None, "not json"),
    ] {
        assert!(!notes.describes("bank", item_id, detail), "{item_id:?}");
    }
}

#[test]
fn an_edge_id_loses_only_its_relationship_and_only_once() {
    let erasure = erasure();
    let notes = &notes_by_bank(&erasure)["bank"];
    let edge = explicit_id("bank", "other", "item", "a\u{1f}relationship");
    let bare = notes.bare_edge_id("bank", &edge).expect("explicit edge");
    assert_eq!(bare, "expl\u{1f}bank\u{1f}item\u{1f}other");
    assert_eq!(notes.bare_edge_id("bank", bare), None);
}
