// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing what is left of the record id in a sync conflict
//! that is stored after an erasure.
//!
//! ## Owns
//! - The edge that is stored, the edge that is not, and the ids a caller chose
//! - A second conflict of a change that already has one
//! - One stored conflict and one stored edge, for the tests of the other writers
//!
//! ## Does not own
//! - The order of a conflict and an erasure in flight (`late_copy_writers_tests`)
//! - The conflicts an erasure finds (`conflict_id_fixtures`)
//!
//! ## Boundary
//!
//! A new kind of record id in a conflict should normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::{memory_item, persona_with_context, spec};
use crate::model::{AssocEdgeRecord, AssocKind};
use crate::pg_scoped_schema::ScopedSchema;
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::EraseStore;
use crate::subject_slot::subject_slot_fixtures::{LATER, on_sqlite};
use crate::sync_store::SyncConflictRow;
use crate::test_unique::unique;

/// The content, and every id a caller can put text in.
pub(crate) const TEXT: &str = "text a caller chose";

/// Stores the conflict `id` about `[kind, entity]`, and returns the record id and the winner
/// the row then holds.
pub(crate) fn stored_conflict(
    store: &impl EraseStore,
    bank: &str,
    id: &str,
    [kind, entity]: [&str; 2],
) -> [String; 2] {
    let loser = format!("{bank}-{id}");
    store
        .conflict_insert(&SyncConflictRow {
            bank_id: bank.into(),
            entity_kind: kind.into(),
            entity_id: entity.into(),
            winner_mutation_id: format!("local:{entity}"),
            loser_mutation_id: loser.clone(),
            winner_transaction_time: LATER.into(),
            loser_transaction_time: LATER.into(),
            winner_device_id: "dev-1".into(),
            loser_device_id: "dev-2".into(),
            created_at: LATER.into(),
        })
        .unwrap();
    let stored = store.conflict_list(bank, 100).unwrap();
    let row = stored
        .into_iter()
        .find(|row| row.loser_mutation_id == loser)
        .unwrap();
    [row.entity_id, row.winner_mutation_id]
}

/// The id of an explicit edge, which ends with its relationship.
pub(crate) fn edge_id(bank: &str) -> String {
    ["expl", bank, "low", "high", TEXT].join("\u{1f}")
}

/// A bank that stores an edge between two kept items, and that an erasure of another subject
/// covered, with the id of the edge.
pub(crate) fn stored_edge(store: &impl EraseStore) -> (String, String) {
    let (bank, subject) = (unique("bank"), unique("subject"));
    for (id, owner) in [
        ("gone", subject.as_str()),
        ("low", "kept"),
        ("high", "kept"),
    ] {
        let item = memory_item(&bank, &format!("{bank}-{id}"), owner);
        store.create_memory_item(&item, "agent").unwrap();
    }
    store
        .put_stable_entry(&persona_with_context(&bank), "agent")
        .unwrap();
    store
        .erase_subject(&spec(&bank, &subject, "request"))
        .unwrap();
    let id = edge_id(&bank);
    store
        .put_assoc_edge(&AssocEdgeRecord {
            id: id.clone(),
            bank_id: bank.clone(),
            source_id: format!("{bank}-low"),
            target_id: format!("{bank}-high"),
            assoc_kind: AssocKind::Explicit,
            relationship: Some(TEXT.into()),
            weight: 0.5,
            last_updated_at: LATER.into(),
        })
        .unwrap();
    (bank, id)
}

/// The id of a stored edge holds nothing an erasure destroyed. The id of any other edge
/// loses its relationship, and an id that is text a caller chose goes.
fn a_conflict_keeps_the_id_of_a_stored_edge_alone(store: &impl EraseStore) {
    let (bank, id) = stored_edge(store);
    let left =
        |name: &str, kind: &str, entity: &str| stored_conflict(store, &bank, name, [kind, entity]);
    let whole = [id.clone(), format!("local:{id}")];
    assert_eq!(left("stored", "assoc_edge", &id), whole);
    let other = id.replace("\u{1f}low\u{1f}", "\u{1f}other\u{1f}");
    let bare = other.rsplit_once('\u{1f}').unwrap().0;
    let cut = [bare.to_owned(), format!("local:{bare}")];
    assert_eq!(left("other", "assoc_edge", &other), cut);
    for kind in ["persona", "task", "failure"] {
        let [entity, winner] = left(kind, kind, TEXT);
        assert_eq!(entity, "[erased]", "{kind}");
        assert!(!winner.contains(TEXT), "{kind}: {winner}");
    }
}

/// One change can lose over two edges, and the list keeps the conflict it stored first. That
/// row keeps the id of its own edge, also when the bank does not store the edge.
fn a_repeated_conflict_keeps_the_id_of_the_first_edge(store: &impl EraseStore) {
    let (bank, stored) = stored_edge(store);
    let missing = |item: &str| stored.replace("\u{1f}low\u{1f}", &format!("\u{1f}{item}\u{1f}"));
    let (first, second) = (missing("first"), missing("second"));
    for edge in [first.as_str(), "an edge id of another form"] {
        let left =
            |edge: &str, name: &str| stored_conflict(store, &bank, name, ["assoc_edge", edge]);
        let kept = left(edge, edge);
        assert_eq!(left(&second, edge), kept);
        assert!(!kept[0].contains(TEXT), "{kept:?}");
    }
}

#[test]
fn sqlite_a_repeated_conflict_keeps_the_id_of_the_first_edge() {
    on_sqlite(|open| a_repeated_conflict_keeps_the_id_of_the_first_edge(&open()));
}

#[test]
fn postgres_a_repeated_conflict_keeps_the_id_of_the_first_edge() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    a_repeated_conflict_keeps_the_id_of_the_first_edge(&schema.open());
}

#[test]
fn sqlite_a_conflict_keeps_the_id_of_a_stored_edge_alone() {
    on_sqlite(|open| a_conflict_keeps_the_id_of_a_stored_edge_alone(&open()));
}

#[test]
fn postgres_a_conflict_keeps_the_id_of_a_stored_edge_alone() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    a_conflict_keeps_the_id_of_a_stored_edge_alone(&schema.open());
}
