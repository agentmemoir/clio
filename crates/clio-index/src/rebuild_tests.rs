// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the rebuild hooks and their coverage
//! recovery behavior.
//!
//! ## Owns
//! - Dry-run versus confirmed apply, wipe recovery, orphan cleanup, paging, and scope selection
//!
//! ## Does not own
//! - Outbox worker retry behavior (see `worker_tests`)
//! - Backend index SQL (`clio_store::IndexStore`)
//!
//! ## Boundary
//!
//! Changes to rebuild policy should normally update tests here.
//! Changes to backend SQL should not require changes here.
//!
//! Keep this module focused on rebuild behavior.

use crate::embed_test_support::{
    FakeEmbedder, coordinator, fake_vector, leaf, restore_legacy_format_row, store,
};
use crate::report::RebuildTargets;
use clio_store::{
    AssocEdgeRecord, AssocKind, BatchStore, BatchWrite, ComplianceStore, EMBEDDING_DIMS,
    HUB_DISTILL_EDGE_RELATIONSHIP, IndexStore, OpaqueItemRecord, Store, SubjectEraseSpec,
    VectorSlot,
};
use clio_types::ErrorCode;
use std::sync::Arc;

/// Rebuild dry-run counts only; confirmed apply restores coverage after an
/// intentional wipe.
#[test]
fn t06_t07_rebuild_dry_run_then_apply_restores_wiped_coverage() {
    let store = store();
    let coordinator = coordinator(&store, Arc::new(FakeEmbedder::new()));
    let bank = "t07";
    for i in 0..3 {
        store
            .create_memory_item(&leaf(&format!("itm-{i}"), bank, "rebuild fixture"), "actor")
            .unwrap();
    }
    coordinator.process_pending(10).unwrap();
    assert_eq!(store.index_coverage(Some(bank)).unwrap().dense_rows, 3);

    // Intentional wipe of derived rows (rollback strategy: derived state only).
    for i in 0..3 {
        assert!(store.delete_vector(bank, &format!("itm-{i}")).unwrap());
        assert!(store.delete_lexical_doc(bank, &format!("itm-{i}")).unwrap());
    }
    assert_eq!(store.index_coverage(Some(bank)).unwrap().dense_rows, 0);

    // Dry-run reports counts without mutation.
    let dry = coordinator
        .rebuild_indexes(Some(bank), RebuildTargets::All, true, false)
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.indexable_items, 3);
    assert_eq!(dry.dense_missing, 3);
    assert_eq!(dry.dense_applied, 0);
    assert_eq!(store.index_coverage(Some(bank)).unwrap().dense_rows, 0);

    // Mutating rebuild without confirm fails closed.
    assert!(
        coordinator
            .rebuild_indexes(Some(bank), RebuildTargets::All, false, false)
            .is_err()
    );

    // Confirmed apply restores coverage.
    let apply = coordinator
        .rebuild_indexes(Some(bank), RebuildTargets::All, false, true)
        .unwrap();
    assert_eq!(apply.dense_applied, 3);
    assert_eq!(apply.lexical_applied, 3);
    // A clean sweep loses nothing.
    assert_eq!(apply.unreadable, 0, "{apply:?}");
    assert_eq!(apply.erased, 0, "{apply:?}");
    let cov = store.index_coverage(Some(bank)).unwrap();
    assert_eq!(cov.dense_rows, 3);
    assert_eq!(cov.lexical_rows, 3);
    // Search works again after rebuild.
    let query = fake_vector("rebuild fixture", EMBEDDING_DIMS);
    let dense = clio_store::IndexStore::dense_search(&*store, bank, &query, &[], 5).unwrap();
    assert_eq!(dense.len(), 3);

    // Whole-store scope + targets parsing.
    let parsed = RebuildTargets::parse("dense").unwrap();
    assert_eq!(parsed, RebuildTargets::Dense);
    assert!(RebuildTargets::parse("nope").is_err());
}

/// Rebuild clears orphans and reports the removal.
#[test]
fn rebuild_removes_orphan_derived_rows() {
    let store = store();
    let coordinator = coordinator(&store, Arc::new(FakeEmbedder::new()));
    let bank = "orph";
    store
        .create_memory_item(&leaf("itm-orphan", bank, "orphan fixture"), "actor")
        .unwrap();
    coordinator.process_pending(10).unwrap();
    let mut emb = vec![0.0_f32; EMBEDDING_DIMS];
    emb[3] = 1.0;
    store
        .upsert_vector(&VectorSlot {
            item_id: "gone-item".into(),
            bank_id: bank.into(),
            model_id: clio_store::DEFAULT_EMBEDDING_MODEL.into(),
            embedding: emb.clone(),
        })
        .unwrap();
    assert!(coordinator.enqueue_leaf(bank, "gone-item").unwrap());
    let apply = coordinator
        .rebuild_indexes(Some(bank), RebuildTargets::Dense, false, true)
        .unwrap();
    assert!(
        apply.orphans_removed >= 2,
        "vector + queue rows for gone-item: {apply:?}"
    );
    // No dense rows remain for vanished items; visible coverage intact.
    assert_eq!(store.index_coverage(Some(bank)).unwrap().dense_rows, 1);
}

/// Rebuild sweeps pages when the batch size is tiny (offset pagination works).
#[test]
fn rebuild_pages_through_many_items() {
    let store = store();
    let coordinator = coordinator(&store, Arc::new(FakeEmbedder::new()));
    let bank = "page";
    for i in 0..5 {
        store
            .create_memory_item(&leaf(&format!("itm-p{i}"), bank, "page fixture"), "actor")
            .unwrap();
    }
    let apply = coordinator
        .rebuild_indexes(Some(bank), RebuildTargets::Dense, false, true)
        .unwrap();
    assert_eq!(apply.dense_applied, 5);
    assert_eq!(store.index_coverage(Some(bank)).unwrap().dense_rows, 5);
}

/// Whole-store rebuild discovers scopes, lexical-only targets work, and
/// empty banks fail closed.
#[test]
fn rebuild_scope_and_target_variants() {
    let store = store();
    let coordinator = coordinator(&store, Arc::new(FakeEmbedder::new()));
    let bank = "scope";
    store
        .create_memory_item(&leaf("itm-s1", bank, "scope fixture"), "actor")
        .unwrap();
    store
        .create_memory_item(&leaf("itm-s2", bank, "scope fixture"), "actor")
        .unwrap();
    // Empty bank fails closed.
    assert_eq!(
        coordinator
            .rebuild_indexes(Some(""), RebuildTargets::All, false, true)
            .unwrap_err()
            .code,
        clio_types::ErrorCode::MissingBank
    );
    // Lexical-only rebuild fills only lexical rows.
    let lexical_only = coordinator
        .rebuild_indexes(Some(bank), RebuildTargets::Lexical, false, true)
        .unwrap();
    assert_eq!(lexical_only.lexical_applied, 2);
    assert_eq!(lexical_only.dense_applied, 0);
    let cov = store.index_coverage(Some(bank)).unwrap();
    assert_eq!(cov.lexical_rows, 2);
    assert_eq!(cov.dense_rows, 0);
    // Whole-store rebuild (bank=None) sweeps every bank's gaps.
    let all = coordinator
        .rebuild_indexes(None, RebuildTargets::All, false, true)
        .unwrap();
    assert!(all.indexable_items >= 2);
    assert_eq!(all.dense_applied, 2);
    let cov = store.index_coverage(None).unwrap();
    assert_eq!(cov.dense_rows, 2);
}

/// A row whose content cannot be opened is counted, not dropped in silence.
#[test]
fn an_unreadable_row_is_counted() {
    let store = store();
    let coordinator = coordinator(&store, Arc::new(FakeEmbedder::new()));
    let bank = "loss-damage";
    // A well-formed envelope for a subject that never got a DEK: the row
    // exists, so it is indexable, but its content cannot be opened.
    put_opaque_envelope(&*store, bank, "itm-damaged", "subj-with-no-key");
    let err = store
        .get_memory_item(bank, "itm-damaged")
        .expect_err("a row without a DEK must not open");
    assert_eq!(err.code, ErrorCode::Forbidden, "{err}");

    let report = coordinator
        .rebuild_indexes(Some(bank), RebuildTargets::All, false, true)
        .unwrap();
    assert_eq!(report.unreadable, 1, "{report:?}");
    assert_eq!(report.erased, 0, "{report:?}");
    assert_eq!(report.dense_applied, 0, "{report:?}");
    assert_eq!(report.lexical_applied, 0, "{report:?}");
}

/// A crypto-shredded subject is an expected loss, never counted as damage.
#[test]
fn an_erased_subject_counts_as_erased_not_damage() {
    let store = store();
    let coordinator = coordinator(&store, Arc::new(FakeEmbedder::new()));
    let bank = "loss-erased";
    let subject = "subj-erased";
    let mut item = leaf("itm-erased", bank, "erased fixture");
    item.subject_id = subject.into();
    store.create_memory_item(&item, "actor").unwrap();

    erase(store.as_ref(), bank, subject);
    let err = store
        .get_memory_item(bank, "itm-erased")
        .expect_err("an erased subject must not open");
    assert_eq!(err.code, ErrorCode::ErasedSubject, "{err}");

    let report = coordinator
        .rebuild_indexes(Some(bank), RebuildTargets::All, false, true)
        .unwrap();
    assert_eq!(report.erased, 1, "{report:?}");
    assert_eq!(report.unreadable, 0, "{report:?}");
    assert_eq!(report.dense_applied, 0, "{report:?}");
    assert_eq!(report.lexical_applied, 0, "{report:?}");
}

/// An erasure purges the content of an item derived from the erased subject. That
/// loss is expected too; stored content that does not open stays damage.
#[test]
fn a_purged_derived_item_counts_as_erased_beside_a_damaged_row() {
    let store = store();
    let coordinator = coordinator(&store, Arc::new(FakeEmbedder::new()));
    let bank = "loss-purged";
    for (id, subject) in [("itm-source", "subj-source"), ("itm-derived", "subj-own")] {
        let mut item = leaf(id, bank, "purge fixture");
        item.subject_id = subject.into();
        store.create_memory_item(&item, "actor").unwrap();
    }
    restore_legacy_format_row(&store, bank, "itm-damaged");
    store
        .put_assoc_edge(&AssocEdgeRecord {
            id: "edge".into(),
            bank_id: bank.into(),
            source_id: "itm-derived".into(),
            target_id: "itm-source".into(),
            assoc_kind: AssocKind::Explicit,
            relationship: Some(HUB_DISTILL_EDGE_RELATIONSHIP.into()),
            weight: 0.5,
            last_updated_at: "2026-01-01T00:00:00Z".into(),
        })
        .unwrap();
    erase(store.as_ref(), bank, "subj-source");
    for (id, code) in [
        ("itm-source", ErrorCode::ErasedSubject),
        ("itm-derived", ErrorCode::UnreadableContent),
        ("itm-damaged", ErrorCode::UnreadableContent),
    ] {
        let err = store.get_memory_item(bank, id).expect_err(id);
        assert_eq!(err.code, code, "{id}: {err}");
        store.enqueue_index_job(bank, id).unwrap();
    }

    let swept = coordinator.process_pending(10).unwrap();
    assert_eq!((swept.erased, swept.unreadable), (2, 1), "{swept:?}");
    for targets in [RebuildTargets::Dense, RebuildTargets::Lexical] {
        let report = coordinator
            .rebuild_indexes(Some(bank), targets, false, true)
            .unwrap();
        assert_eq!((report.erased, report.unreadable), (2, 1), "{report:?}");
    }
}

fn erase(store: &impl ComplianceStore, bank: &str, subject: &str) {
    // A fresh salt per run: no test asserts the tombstone hash value.
    let salt = rand::random::<[u8; 16]>();
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: bank,
            subject_id: subject,
            request_id: "req-erased",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-01-02T00:00:00Z",
            salt: &salt,
            slot: None,
            banks: None,
        })
        .unwrap();
}

/// Store one opaque item whose ciphertext is a well-formed envelope.
fn put_opaque_envelope(store: &dyn BatchStore, bank: &str, id: &str, subject: &str) {
    // 24 zero bytes as base64 (a valid nonce length) and 16 zero bytes of
    // ciphertext. The envelope decodes; the missing DEK is what fails the read.
    let envelope = clio_store::CiphertextEnvelope {
        subject_id: subject.into(),
        key_version: 1,
        nonce_b64: "A".repeat(32),
        ciphertext_b64: "A".repeat(24),
    };
    store
        .apply_batch(&[BatchWrite::PutOpaqueItem {
            item: OpaqueItemRecord {
                id: id.into(),
                bank_id: bank.into(),
                subject_id: subject.into(),
                kind: "episodic".into(),
                category: None,
                episodic_type: Some("temporal".into()),
                epistemic_kind: "fact".into(),
                source_type: None,
                confidence: None,
                admission_score: None,
                source_ref: None,
                valid_from: "2026-01-01T00:00:00Z".into(),
                valid_until: None,
                tx_from: "2026-01-01T00:00:00Z".into(),
                tx_until: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                content_cipher: envelope.to_storage_string(),
            },
            actor: "import".into(),
        }])
        .expect("opaque item write");
}
