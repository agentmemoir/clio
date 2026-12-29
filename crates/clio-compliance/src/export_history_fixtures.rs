// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the task and failure record fixtures of the
//! export scenarios.
//!
//! ## Owns
//! - `task` and `failure`, each a history record with the item that carries it
//!
//! ## Does not own
//! - The other export fixtures and the export driver (see `export_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::export_tests::{T, item};
use clio_types::{EpisodicType, EpistemicKind, FailureRecord, MemoryItem, SourceType, TaskRecord};

pub(crate) fn task(bank: &str) -> (MemoryItem, TaskRecord) {
    let carrier = item(
        "task-1",
        bank,
        "sub-a",
        None,
        Some(EpisodicType::Task),
        None,
    );
    let record = TaskRecord {
        context: None,
        id: "task-rec-1".into(),
        bank_id: bank.into(),
        item_id: "task-1".into(),
        task_id: "build".into(),
        subject_id: "sub-a".into(),
        version: 1,
        definition: "definition".into(),
        steps: vec!["step one".into()],
        status: "done".into(),
        evidence_ref: None,
        assistant: None,
        source_memory_id: None,
        admission_score: 0.7,
        created_at: T.into(),
    };
    (carrier, record)
}

pub(crate) fn failure(bank: &str) -> (MemoryItem, FailureRecord) {
    let mut carrier = item(
        "fail-1",
        bank,
        "sub-a",
        None,
        Some(EpisodicType::Failure),
        None,
    );
    carrier.epistemic_kind = EpistemicKind::Belief;
    carrier.source_type = Some(SourceType::AgentInferred);
    let record = FailureRecord {
        context: None,
        id: "fail-rec-1".into(),
        bank_id: bank.into(),
        item_id: "fail-1".into(),
        task_id: "build".into(),
        subject_id: "sub-a".into(),
        attempt_n: 1,
        what_failed: "boom".into(),
        lesson: "slow down".into(),
        lesson_tokens: 2,
        evidence_ref: None,
        admission_score: 0.7,
        epistemic_kind: EpistemicKind::Belief,
        created_at: T.into(),
    };
    (carrier, record)
}
