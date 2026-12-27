// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that `maintenance_status` and `stats` do not report a
//! hygiene count as complete when the scan skipped rows.
//!
//! ## Owns
//! - Test-only. Never compiled into production builds.
//!
//! ## Does not own
//! - Which rows the audit skips (`clio-hygiene`)
//! - A scan cut short by its budget (see `pressure_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the reports change; they never change them.
//!
//! Keep this module focused on counts over skipped rows.

use super::pressure_tests::{BANK, NOW, state_for_bank};
use clio_store::SubjectEraseSpec;
use clio_types::{EpistemicKind, ItemKind, MemoryItem, SemanticCategory};
use serde_json::{Value, json};

fn item(id: &str) -> MemoryItem {
    MemoryItem {
        id: id.into(),
        bank_id: BANK.into(),
        subject_id: format!("subj-{id}"),
        kind: ItemKind::Semantic,
        category: Some(SemanticCategory::Schema),
        episodic_type: None,
        epistemic_kind: EpistemicKind::Fact,
        source_type: None,
        confidence: Some(0.8),
        admission_score: Some(0.5),
        source_ref: Some(format!("turn-{id}")),
        snapshot: None,
        gist: Some("scratch note".into()),
        valid_from: NOW.into(),
        valid_until: None,
        tx_from: NOW.into(),
        tx_until: None,
        created_at: NOW.into(),
        updated_at: NOW.into(),
        context: None,
    }
}

#[test]
fn counts_over_skipped_rows_are_not_reported_as_complete() {
    let s = state_for_bank(BANK);
    for id in ["erased", "kept"] {
        s.store
            .create_memory_item(&item(id), "agent")
            .expect("item");
    }
    let args = json!({"bank": BANK, "timestamp": NOW});
    let call =
        |tool: &str| -> Value { crate::read_tools::dispatch(&s, tool, &args).expect("report") };
    let archive = |status: Value| status["pressure"]["archive_candidates"].clone();

    assert_eq!(
        archive(call("maintenance_status"))["incomplete"],
        json!(false)
    );
    let whole = call("stats").to_string();
    for count in ["\"flagged\"", "\"archive candidates\""] {
        assert!(whole.contains(count), "{count}: {whole}");
    }

    s.compliance
        .erase_subject(&SubjectEraseSpec {
            bank_id: BANK,
            subject_id: "subj-erased",
            request_id: "req-1",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: NOW,
            salt: b"test-salt",
            slot: None,
            banks: None,
        })
        .expect("erase");

    assert_eq!(
        archive(call("maintenance_status"))["incomplete"],
        json!(true)
    );
    let partial = call("stats").to_string();
    for count in ["\"flagged\"", "\"archive candidates\""] {
        assert!(!partial.contains(count), "{count}: {partial}");
    }
}
