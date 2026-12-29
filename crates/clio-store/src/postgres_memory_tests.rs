// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres memory-item repository bodies.
//!
//! ## Owns
//! - The Postgres item writers, getters, snapshot/gist access, and the
//!   shredded-subject probe
//!
//! ## Does not own
//! - Domain validation or the SQLite twin
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::audit_model::CorrectionSpec;
use crate::batch_model::{BatchStore, BatchWrite};
use crate::erase_test_support::opaque_write;
use crate::migrate::IntoAmError;
use crate::postgres_belief::postgres_belief_context_tests::open_pg;
use crate::sqlite::sqlite_history_tests::{item, task_draft};
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::{EpisodicType, ErrorCode};

/// Sync breaks a timestamp tie on the admission score, so every item writer
/// keeps all of its digits.
#[test]
fn postgres_item_writes_keep_the_admission_score_they_received() {
    let (_guard, store, _kms) = open_pg();
    let bank = unique("pg-score");
    let sum: f64 = 0.1 + 0.2;
    let scored = |id: &str| {
        let mut scored = item(id, &bank, EpisodicType::Task, false);
        scored.admission_score = Some(sum);
        scored
    };
    let held = |id: &str| -> u64 {
        let kept: f64 = store
            .with_client(|client| {
                client
                    .query_one(
                        "SELECT admission_score::float8 FROM items WHERE id = $1",
                        &[&id],
                    )
                    .am("test read")
            })
            .unwrap()
            .get(0);
        kept.to_bits()
    };

    let created = unique("pg-score-created");
    store
        .create_memory_item(&scored(&created), "agent")
        .unwrap();
    assert_eq!(held(&created), sum.to_bits(), "create");

    let updated = unique("pg-score-updated");
    let mut low = scored(&updated);
    low.admission_score = Some(0.5);
    store.create_memory_item(&low, "agent").unwrap();
    store
        .update_memory_item(&scored(&updated), "agent")
        .unwrap();
    assert_eq!(held(&updated), sum.to_bits(), "update");

    let corrected = unique("pg-score-corrected");
    store
        .correct_item(&CorrectionSpec {
            bank_id: bank.clone(),
            prior_item_id: created,
            new_item: scored(&corrected),
            reason: "digits".into(),
            actor: "agent".into(),
            timestamp: "2026-06-02T00:00:00Z".into(),
        })
        .unwrap();
    assert_eq!(held(&corrected), sum.to_bits(), "correct");

    let carrier = unique("pg-score-carrier");
    store
        .commit_task_upsert_impl(&scored(&carrier), &task_draft(&bank, &carrier), "agent")
        .unwrap();
    assert_eq!(held(&carrier), sum.to_bits(), "history carrier");

    let opaque = unique("pg-score-opaque");
    let mut write = opaque_write(&bank, &opaque, "subject-1", "body");
    let BatchWrite::PutOpaqueItem { item: record, .. } = &mut write else {
        unreachable!("an opaque write");
    };
    record.admission_score = Some(sum);
    store.apply_batch(&[write]).unwrap();
    assert_eq!(held(&opaque), sum.to_bits(), "opaque");
}

#[test]
#[allow(clippy::too_many_lines)]
fn postgres_memory_item_round_trip_and_bank_isolation() {
    let (_guard, store, _kms) = open_pg();
    let bank = unique("pg-memory");
    let item_id = unique("pg-memory-item");
    let mut a = item(&item_id, &bank, EpisodicType::Task, false);
    a.snapshot = Some(serde_json::json!({"k": "a"}));
    a.gist = Some("gist-a".into());
    a.context = Some("ctx-a".into());
    store.create_memory_item_impl(&a, "agent").unwrap();

    let read = store
        .get_memory_item_impl(&bank, &item_id)
        .unwrap()
        .expect("stored item");
    assert_eq!(read.snapshot, Some(serde_json::json!({"k": "a"})));
    assert_eq!(read.gist.as_deref(), Some("gist-a"));
    assert_eq!(read.context.as_deref(), Some("ctx-a"));
    assert_eq!(
        store.get_snapshot_impl(&bank, &item_id).unwrap(),
        Some(serde_json::json!({"k": "a"}))
    );
    assert_eq!(
        store.get_gist_impl(&bank, &item_id).unwrap().as_deref(),
        Some("gist-a")
    );
    assert!(
        store
            .get_memory_item_impl(&unique("other-bank"), &item_id)
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_snapshot_impl(&bank, &unique("missing"))
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_gist_impl(&bank, &unique("missing"))
            .unwrap()
            .is_none()
    );

    let mut updated = a.clone();
    updated.gist = Some("gist-b".into());
    updated.context = Some("ctx-b".into());
    store.update_memory_item_impl(&updated, "agent").unwrap();
    let reread = store
        .get_memory_item_impl(&bank, &item_id)
        .unwrap()
        .expect("updated item");
    assert_eq!(reread.gist.as_deref(), Some("gist-b"));
    assert_eq!(reread.context.as_deref(), Some("ctx-b"));

    let active = store
        .get_item_by_subject_impl(&bank, "subject-1", None)
        .unwrap()
        .expect("active by subject");
    assert_eq!(active.id, item_id);
    assert!(
        store
            .get_item_by_subject_impl(&bank, "subject-1", Some("2026-05-01T00:00:00Z"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn postgres_ciphertext_from_another_row_does_not_open() {
    let (_guard, store, _kms) = open_pg();
    let bank = unique("pg-memory-binding");
    let subject = unique("pg-memory-binding-subject");
    let first_id = unique("pg-memory-binding-a");
    let mut first = item(&first_id, &bank, EpisodicType::Task, false);
    first.subject_id.clone_from(&subject);
    store.create_memory_item_impl(&first, "agent").unwrap();

    let second_id = unique("pg-memory-binding-b");
    let mut second = first.clone();
    second.id.clone_from(&second_id);
    store.create_memory_item_impl(&second, "agent").unwrap();

    let cipher = store
        .inspect_content_ciphertext(&bank, &first_id)
        .unwrap()
        .expect("sealed body");
    store
        .test_execute(&format!(
            "UPDATE items SET content_ciphertext = '{cipher}' WHERE id = '{second_id}'"
        ))
        .unwrap();
    let err = store.get_memory_item_impl(&bank, &second_id).unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
}
