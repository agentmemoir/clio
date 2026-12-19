// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the Postgres association-edge write guard: an edge whose
//! endpoint belongs to an erased subject is refused.
//!
//! ## Owns
//! - Coverage for the erased-endpoint refusal in `put_assoc_edge_tx`
//!
//! ## Does not own
//! - The other edge behaviors (`postgres_assoc_edge_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::dek::{DekProvider, LocalDevKms};
use crate::erase_test_support::unique;
use crate::model::{AssocEdgeRecord, AssocKind};
use crate::postgres::PostgresStore;
use crate::store::Store;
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
        .upsert_subject_key_ref(erased, "shredded", "shredded")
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
}

#[test]
fn postgres_refuses_an_edge_to_an_erased_subject() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let url = crate::db_url::postgres_url_from_env();
    let store = match PostgresStore::open(url.as_str(), kms) {
        Ok(store) => store,
        Err(err) => {
            crate::pg_skip::unreachable_pg_or_skip("assoc erased endpoint", &err);
            return;
        }
    };
    an_edge_to_an_erased_subject_is_refused(&store, &unique("b-erased-edge"), &unique("s-erased"));
}
