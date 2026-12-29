// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the task id of a stored item on SQLite and Postgres.
//!
//! ## Owns
//! - Each write that gives an item a task id, and the writes that keep or clear it
//!
//! ## Does not own
//! - The leaf that takes the task id (the `clio-mcp` tests)
//!
//! ## Boundary
//!
//! A new write of an item row that can carry a task id should add a case here.
//!
//! Test-only. Never compiled into production builds.

use super::ItemTaskStore;
use crate::audit_model::CorrectionSpec;
use crate::batch_model::{BatchStore, BatchWrite};
use crate::compliance_store::{ComplianceStore, SubjectEraseSpec};
use crate::erase_test_support::{local_kms, memory_item, opaque_write};
use crate::history_store::HistoryStore;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::sqlite::SqliteStore;
use crate::sqlite::sqlite_history_tests::{failure_draft, item, task_draft};
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::EpisodicType;
use std::collections::BTreeMap;

const STAMP: &str = "2026-06-02T00:00:00Z";

fn check_writes(
    store: &(impl Store + ItemTaskStore + BatchStore + HistoryStore + ComplianceStore),
) {
    let bank = unique("b-item-task");
    let subject = unique("s-item-task");
    let id = |name: &str| format!("{bank}:{name}");
    let memory = |name: &str| memory_item(&bank, &id(name), &subject);

    store
        .create_memory_item_in_task(&memory("created"), "tester", "t-created")
        .unwrap();
    store
        .create_memory_item(&memory("plain"), "tester")
        .unwrap();
    let staged = BatchWrite::CreateItem {
        item: memory("batched"),
        actor: "tester".into(),
    };
    let opaque = opaque_write(&bank, &id("opaque"), &subject, "sealed-elsewhere");
    store
        .apply_batch(&[
            staged.in_task(Some("t-batched")),
            opaque.clone().in_task(Some("t-opaque")),
        ])
        .unwrap();
    // A later opaque write of the row keeps the task the row has.
    store.apply_batch(&[opaque]).unwrap();

    let mut task = task_draft(&bank, &id("task"));
    task.subject_id.clone_from(&subject);
    let mut carrier = item(&id("task"), &bank, EpisodicType::Task, false);
    carrier.subject_id.clone_from(&subject);
    store.commit_task_upsert(&carrier, &task, "tester").unwrap();
    let mut failure = failure_draft(&bank, &id("failure"), 1);
    failure.subject_id.clone_from(&subject);
    failure.task_id = "t-failed".into();
    let mut carrier = item(&id("failure"), &bank, EpisodicType::Failure, true);
    carrier.subject_id.clone_from(&subject);
    store
        .commit_failure_record(&carrier, &failure, "tester")
        .unwrap();

    let mut corrected = memory("corrected");
    for stamp in [
        &mut corrected.valid_from,
        &mut corrected.tx_from,
        &mut corrected.created_at,
        &mut corrected.updated_at,
    ] {
        STAMP.clone_into(stamp);
    }
    store
        .correct_item(&CorrectionSpec {
            bank_id: bank.clone(),
            prior_item_id: id("created"),
            new_item: corrected,
            reason: "wrong".into(),
            actor: "tester".into(),
            timestamp: STAMP.into(),
        })
        .unwrap();

    let ids: Vec<String> = [
        "created",
        "plain",
        "batched",
        "opaque",
        "task",
        "failure",
        "corrected",
        "absent",
    ]
    .map(&id)
    .into();
    let expected: BTreeMap<String, String> = [
        ("created", "t-created"),
        ("batched", "t-batched"),
        ("opaque", "t-opaque"),
        ("task", "task-a"),
        ("failure", "t-failed"),
        ("corrected", "t-created"),
    ]
    .map(|(name, task)| (id(name), task.to_owned()))
    .into();
    assert_eq!(store.item_task_ids(&bank, &ids).unwrap(), expected);
    assert!(
        store
            .item_task_ids(&unique("b-other"), &ids)
            .unwrap()
            .is_empty()
    );

    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: &bank,
            subject_id: &subject,
            request_id: &unique("req-item-task"),
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: STAMP,
            salt: unique("salt").as_bytes(),
            slot: None,
            banks: None,
        })
        .unwrap();
    assert_eq!(store.item_task_ids(&bank, &ids).unwrap(), BTreeMap::new());
}

#[test]
fn sqlite_each_write_keeps_or_clears_the_task_id() {
    check_writes(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_each_write_keeps_or_clears_the_task_id() {
    let (_guard, store) = pg_store();
    check_writes(&store);
}

#[test]
fn a_task_id_needs_an_item_write() {
    let store = SqliteStore::open_in_memory(local_kms()).unwrap();
    let audit = BatchWrite::AuditEvent {
        bank_id: "b-item-task".into(),
        operation: "review".into(),
        item_id: None,
        actor: "tester".into(),
        detail: serde_json::json!({}),
    };
    let refused = store
        .apply_batch(&[audit.in_task(Some("t-1"))])
        .unwrap_err();
    assert_eq!(refused.code, clio_types::ErrorCode::InvalidArgument);
}
