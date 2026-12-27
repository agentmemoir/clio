// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the SQLite association-edge write guard: an edge whose
//! endpoint belongs to an erased subject is refused.
//!
//! ## Owns
//! - Coverage for the erased-endpoint refusal in `put_assoc_edge_tx`
//! - The write lock of the edge write
//!
//! ## Does not own
//! - The other edge behaviors (`assoc_edge_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::dek::{DekProvider, LocalDevKms};
use crate::model::{AssocEdgeRecord, AssocKind};
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{on_sqlite, refused_step};
use clio_types::{EpistemicKind, ErrorCode, ItemKind, MemoryItem, SemanticCategory};
use std::sync::Arc;

fn item(id: &str, bank: &str, subject: &str) -> MemoryItem {
    MemoryItem {
        id: id.into(),
        bank_id: bank.into(),
        subject_id: subject.into(),
        kind: ItemKind::Semantic,
        category: Some(SemanticCategory::ToolConfig),
        episodic_type: None,
        epistemic_kind: EpistemicKind::Fact,
        source_type: None,
        confidence: Some(0.8),
        admission_score: Some(0.0),
        source_ref: Some("turn_9".into()),
        context: None,
        snapshot: Some(serde_json::json!({"id": id})),
        gist: Some("fixture item".into()),
        valid_from: "t0".into(),
        valid_until: None,
        tx_from: "t0".into(),
        tx_until: None,
        created_at: "t0".into(),
        updated_at: "t0".into(),
    }
}

fn edge(id: &str, bank: &str, source: &str, target: &str) -> AssocEdgeRecord {
    AssocEdgeRecord {
        id: id.into(),
        bank_id: bank.into(),
        source_id: source.into(),
        target_id: target.into(),
        assoc_kind: AssocKind::Explicit,
        relationship: Some("mentor".into()),
        weight: 0.5,
        last_updated_at: "t1".into(),
    }
}

/// Erasure keeps an erased subject's item rows as identity lineage, so an
/// edge write that only checks the endpoints exist would put the erased
/// relationship back. An edge with an erased endpoint on either side is
/// refused as the erased subject and nothing is stored; an edge between live
/// endpoints still lands.
fn an_edge_to_an_erased_subject_is_refused(store: &dyn Store, bank: &str, erased: &str) {
    for (id, subject) in [("live-a", "live"), ("live-b", "live"), ("gone", erased)] {
        store
            .create_memory_item(&item(&format!("{bank}-{id}"), bank, subject), "actor")
            .expect("seed an endpoint");
    }
    store
        .upsert_subject_key_ref(bank, erased, "shredded", "shredded")
        .expect("shred the subject");
    let (a, b, gone) = (
        format!("{bank}-live-a"),
        format!("{bank}-live-b"),
        format!("{bank}-gone"),
    );
    for (id, source, target) in [("e-src", &gone, &a), ("e-tgt", &a, &gone)] {
        let err = store
            .put_assoc_edge(&edge(id, bank, source, target))
            .expect_err("an edge to an erased subject is refused");
        assert_eq!(err.code, ErrorCode::ErasedSubject, "{id}: {}", err.message);
        assert!(
            !err.message.contains(erased),
            "the refusal names no subject: {}",
            err.message
        );
        assert!(
            store.get_assoc_edge(bank, id).expect("read").is_none(),
            "{id}"
        );
    }
    store
        .put_assoc_edge(&edge("e-live", bank, &a, &b))
        .expect("an edge between live endpoints lands");
    let err = store
        .reinforce_assoc_edge(bank, &a, &gone, 1_000, 0.5)
        .expect_err("a reinforce with an erased endpoint is refused");
    assert_eq!(err.code, ErrorCode::ErasedSubject, "{}", err.message);
}

#[test]
fn sqlite_refuses_an_edge_to_an_erased_subject() {
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let store = SqliteStore::open_in_memory(kms).expect("store");
    an_edge_to_an_erased_subject_is_refused(&store, "b-erased-edge", "s-erased");
}

/// The rest of the SQLite edge surface, so a change to this file is judged
/// against every path it holds: read, list, reinforce, delete, audit, and the
/// argument refusals.
#[test]
fn sqlite_edge_lifecycle_and_refusals() {
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let store = SqliteStore::open_in_memory(kms).expect("store");
    let bank = "b-edge-life";
    for id in ["n-a", "n-b"] {
        store
            .create_memory_item(&item(id, bank, "live"), "actor")
            .expect("seed an endpoint");
    }
    store
        .put_assoc_edge_impl(&edge("e-1", bank, "n-a", "n-b"))
        .expect("an edge lands");
    let got = store
        .get_assoc_edge_impl(bank, "e-1")
        .expect("read")
        .expect("present");
    assert_eq!(got.relationship.as_deref(), Some("mentor"));
    assert_eq!(
        store.list_assoc_edges_impl(bank, None).expect("list").len(),
        1
    );
    assert_eq!(
        store
            .list_assoc_edges_impl(bank, Some("n-b"))
            .expect("list")
            .len(),
        1
    );

    let reinforced = store
        .reinforce_assoc_edge_impl(bank, "n-a", "n-b", 1_000, 0.5)
        .expect("reinforce");
    let again = store
        .reinforce_assoc_edge_impl(bank, "n-b", "n-a", 2_000, 0.5)
        .expect("reinforce the same pair");
    assert_eq!(again.id, reinforced.id);
    assert!(again.weight > reinforced.weight);
    for (a, b, eta, code) in [
        ("", "n-b", 0.5, ErrorCode::InvalidArgument),
        ("n-a", "n-a", 0.5, ErrorCode::InvalidArgument),
        ("n-a", "n-b", 1.5, ErrorCode::OutOfRange),
    ] {
        let err = store
            .reinforce_assoc_edge_impl(bank, a, b, 3_000, eta)
            .expect_err("refused");
        assert_eq!(err.code, code, "{a:?} {b:?} {eta}");
    }

    let mut bad_edge = edge("", bank, "n-a", "n-b");
    assert_eq!(
        store.put_assoc_edge_impl(&bad_edge).unwrap_err().code,
        ErrorCode::InvalidArgument
    );
    bad_edge.id = "e-heavy".into();
    bad_edge.weight = 2.0;
    assert_eq!(
        store.put_assoc_edge_impl(&bad_edge).unwrap_err().code,
        ErrorCode::OutOfRange
    );

    let detail = serde_json::json!({"edges": 1});
    store
        .record_assoc_audit_impl(bank, "assoc_prune", Some("n-a"), "actor", &detail)
        .expect("assoc audit");
    assert_eq!(
        store
            .record_assoc_audit_impl(bank, "", None, "actor", &detail)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    store
        .record_audit_event_impl(bank, "workspace_note", None, "actor", &detail)
        .expect("audit event");

    assert!(store.delete_assoc_edge_impl(bank, "e-1").expect("delete"));
    assert!(
        !store
            .delete_assoc_edge_impl(bank, "e-1")
            .expect("delete again")
    );
    assert!(
        store
            .get_assoc_edge_impl(bank, "e-1")
            .expect("read")
            .is_none()
    );
}

#[test]
fn an_edge_write_takes_the_write_lock_before_it_reads() {
    on_sqlite(|open| {
        let (store, other) = (open(), open());
        let step = refused_step(&store, &other, || {
            store.put_assoc_edge(&edge("e-lock", "bank", "a", "b"))
        });
        assert_eq!(step, "assoc edge begin");
    });
}
