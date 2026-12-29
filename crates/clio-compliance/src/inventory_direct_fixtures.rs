// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the direct-link class of the scope-ledger
//! fixture: rows that carry one data subject in a `subject_id` column.
//!
//! ## Owns
//! - `write_direct_link_class`
//!
//! ## Does not own
//! - The fixture store, its ids, and the other classes (see `inventory_fixtures.rs`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::inventory_fixture::{
    ACTOR, TS, carrier, fixture_id, semantic_item, write_fixture_triple,
};
use clio_store::{BeliefStore, HistoryStore, SqliteStore, Store};
use clio_types::{BeliefObject, EpisodicType, EpistemicKind, FailureRecord, TaskRecord};

/// An item, a task record, a failure record, and a belief that all carry one
/// data subject in a direct, non-null `subject_id` column.
pub(crate) fn write_direct_link_class(store: &SqliteStore, bank: &str, subject: &str) {
    let mut direct = semantic_item(&fixture_id(subject, "item"), bank, subject);
    direct.admission_score = Some(0.9);
    store
        .create_memory_item(&direct, ACTOR)
        .expect("write the fixture item");

    let task_item_id = fixture_id(subject, "task");
    let task_item = carrier(&task_item_id, bank, subject, EpisodicType::Task);
    let task = TaskRecord {
        context: None,
        id: fixture_id(subject, "task-record"),
        bank_id: bank.into(),
        item_id: task_item_id,
        task_id: fixture_id(subject, "task"),
        subject_id: subject.into(),
        version: 1,
        definition: "fix the build".into(),
        steps: vec!["edit".into()],
        status: "in_progress".into(),
        evidence_ref: None,
        assistant: None,
        source_memory_id: None,
        admission_score: 0.6,
        created_at: TS.into(),
    };
    store
        .commit_task_upsert(&task_item, &task, ACTOR)
        .expect("write the fixture task");

    let failure_item_id = fixture_id(subject, "failure");
    let mut failure_item = carrier(&failure_item_id, bank, subject, EpisodicType::Failure);
    failure_item.epistemic_kind = EpistemicKind::Belief;
    failure_item.source_type = Some(clio_types::SourceType::AgentInferred);
    let failure = FailureRecord {
        context: None,
        id: fixture_id(subject, "failure-record"),
        bank_id: bank.into(),
        item_id: failure_item_id,
        task_id: task.task_id,
        subject_id: subject.into(),
        attempt_n: 1,
        what_failed: "compile error".into(),
        lesson: "run the check first".into(),
        lesson_tokens: 5,
        evidence_ref: None,
        admission_score: 0.6,
        epistemic_kind: EpistemicKind::Belief,
        created_at: TS.into(),
    };
    store
        .commit_failure_record(&failure_item, &failure, ACTOR)
        .expect("write the fixture failure");

    let belief = BeliefObject {
        context: None,
        context_as_of: None,
        id: fixture_id(subject, "belief"),
        bank_id: bank.into(),
        subject_id: subject.into(),
        proposition: format!("the deploy runs the smoke task checklist for {subject}"),
        confidence_history: vec![crate::import_fixture::entry("2026-01-01", 0.7, "turn_1")],
        created_at: TS.into(),
        updated_at: TS.into(),
    };
    store
        .create_belief(&belief, ACTOR)
        .expect("write the fixture belief");

    // One SPO triple carried by its own item.
    write_fixture_triple(
        store,
        subject,
        bank,
        subject,
        "attribute",
        &format!("attribute-{subject}"),
        &format!("the {subject} attribute value"),
    );
}
