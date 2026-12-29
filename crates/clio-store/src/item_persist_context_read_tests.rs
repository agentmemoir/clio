// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a record read fails, and never
//! drops the context, when the key store cannot read the carrier body, on
//! SQLite and Postgres.
//!
//! ## Owns
//! - The task, failure, triple, and audit reads that attach a carrier context
//!
//! ## Does not own
//! - Persona and belief contexts (`persona_store_context_read_tests`)
//! - What an erasure does to a context (`sqlite_history_context_tests`)
//!
//! ## Boundary
//!
//! A new reader of a carrier context should add a step here.
//!
//! Test-only. Never compiled into production builds.

use crate::history_store::HistoryStore;
use crate::persona_store::persona_store_context_read_tests::{
    ContextLockedKms, assert_all_fail, pg, sqlite,
};
use crate::sqlite::sqlite_history_tests::{failure_draft, item, task_draft};
use crate::sqlite_history_triple::sqlite_history_triple_tests::edge;
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::{EpisodicType, MemoryItem, TimeAxis, TripleQuery};

fn carrier(bank: &str, episodic: EpisodicType) -> MemoryItem {
    let failure = episodic == EpisodicType::Failure;
    let mut carrier = item(&unique("carrier"), bank, episodic, failure);
    carrier.context = Some("why recorded".into());
    carrier
}

fn check_reads(store: &(impl Store + HistoryStore), kms: &ContextLockedKms) {
    let bank = unique("b-carrier");
    let task_carrier = carrier(&bank, EpisodicType::Task);
    let mut task = task_draft(&bank, &task_carrier.id);
    task.context.clone_from(&task_carrier.context);
    store.commit_task_upsert(&task_carrier, &task, "a").unwrap();
    let failed = carrier(&bank, EpisodicType::Failure);
    let mut draft = failure_draft(&bank, &failed.id, 1);
    draft.context.clone_from(&failed.context);
    let failure = store.commit_failure_record(&failed, &draft, "a").unwrap();
    let asserted = carrier(&bank, EpisodicType::Triple);
    let triple = edge(&bank, &asserted.id, "Alice");
    store
        .commit_triple_add(&asserted, &triple, false, "a")
        .unwrap();
    let query = TripleQuery {
        bank_id: bank.clone(),
        subject: None,
        predicate: None,
        object: None,
        as_of: None,
        time_axis: TimeAxis::Valid,
    };
    let (subject, predicate, as_of) = ("Alice", "lives_in", "2026-07-01T00:00:00Z");

    kms.lock(true);
    assert_all_fail(&[
        ("task", store.get_task(&bank, &task.task_id).map(drop)),
        (
            "task history",
            store.task_history(&bank, &task.task_id, 9).map(drop),
        ),
        ("task list", store.list_tasks(&bank, 9).map(drop)),
        ("failure", store.get_failure(&bank, &failure.id).map(drop)),
        (
            "failures of a task",
            store
                .failures_for_task_exact(&bank, &failure.task_id, 9)
                .map(drop),
        ),
        ("failure list", store.list_failures(&bank, 9).map(drop)),
        ("triple", store.get_triple(&bank, &triple.id).map(drop)),
        ("triple query", store.query_triples(&query).map(drop)),
        ("triple list", store.list_triples(&bank).map(drop)),
        (
            "triple history",
            store.triple_history(&bank, subject, predicate, 9).map(drop),
        ),
        (
            "triple history at",
            store
                .triple_history_at(&bank, subject, predicate, as_of, TimeAxis::Valid, 9)
                .map(drop),
        ),
        (
            "audit trail",
            store.audit_trail(&bank, &task_carrier.id).map(drop),
        ),
    ]);
}

#[test]
fn sqlite_record_reads_fail_on_a_context_the_key_store_cannot_read() {
    let (kms, store) = sqlite();
    check_reads(&store, &kms);
}

#[test]
fn postgres_record_reads_fail_on_a_context_the_key_store_cannot_read() {
    let (_schema, kms, store) = pg();
    check_reads(&store, &kms);
}
