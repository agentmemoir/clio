// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests what a note about an already erased item keeps, on SQLite
//! and Postgres.
//!
//! ## Owns
//! - The audit row, flag, hygiene-log row, and discard of such an item
//!
//! ## Does not own
//! - The refusal of a reviewer attestation (`clio-compliance`)
//!
//! ## Boundary
//!
//! A new write that stores a note about an item should normally add it here.
//!
//! Test-only. Never compiled into production builds.

use super::detail_without_notes;
use crate::compliance_store::ComplianceStore;
use crate::erase_notes_fixtures::annotate;
use crate::erase_test_support::{memory_item, purged_derivative, spec};
use crate::hygiene_store::HygieneStore;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, on_sqlite};
use crate::test_unique::unique;
use serde_json::json;

const AUDIT: &str = "SELECT detail_json FROM audit_events WHERE item_id = $1";

/// Every text the store holds about one item, one row each.
const NOTES: &str = "SELECT detail_json FROM audit_events WHERE item_id = $1
    UNION ALL SELECT detail_json FROM hygiene_audit_logs WHERE item_id = $1
    UNION ALL SELECT COALESCE(discard_reason, '') FROM items WHERE id = $1
    UNION ALL SELECT COALESCE(hygiene_flag, '') FROM items WHERE id = $1";

/// An item of an erased subject, and one the erasure of its source purged. Each
/// action on them is recorded without its text, and on another item with it.
fn a_later_note_keeps_no_text<S>(open: &dyn Fn() -> S)
where
    S: SlotStore + ComplianceStore + HygieneStore,
{
    let store = open();
    let (bank, subject, text) = (unique("b-note"), unique("s-note"), unique("a note"));
    let [erased, stored] = ["erased", "stored"].map(unique);
    for (id, subject) in [(&erased, &subject), (&stored, &unique("s-stored"))] {
        let item = memory_item(&bank, id, subject);
        store.create_memory_item(&item, "agent").unwrap();
    }
    let purged = purged_derivative(&store, &bank).id;
    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();

    for (id, keeps_text) in [(&erased, false), (&purged, false), (&stored, true)] {
        let before = store.strings(AUDIT, id).len();
        annotate(&store, &bank, id, &text);
        let rows = store.strings(NOTES, id);
        let holds = rows.iter().any(|row| row.contains(&text));
        assert_eq!(holds, keeps_text, "{id}: {rows:?}");
        let after = store.strings(AUDIT, id).len();
        assert!(after > before, "{id}: the action leaves its audit row");
    }
}

#[test]
fn a_note_about_an_erased_item_keeps_no_text() {
    on_sqlite(|open| a_later_note_keeps_no_text(open));
}

#[test]
fn postgres_a_note_about_an_erased_item_keeps_no_text() {
    on_postgres(|open| a_later_note_keeps_no_text(open));
}

#[test]
fn a_detail_loses_its_text_and_keeps_the_rest() {
    assert_eq!(
        detail_without_notes(&json!({"note": "text", "action": "attest"})),
        json!({"note": "[erased]", "action": "attest"})
    );
}
