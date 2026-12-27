// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that `hygiene_audit` (`audit.rs`) completes over a bank
//! holding rows whose content an erasure removed.
//!
//! ## Owns
//! - Coverage for the skipped-row count over erased subjects and over derived
//!   rows that an erasure purged
//! - The read failures that still fail the audit
//!
//! ## Does not own
//! - Which read errors mean "this row is unavailable" (`clio-store`)
//! - The erasure itself (`clio-store`, `clio-compliance`)
//!
//! ## Boundary
//!
//! Tests here break when the audit scan changes; they never change it.
//!
//! Keep this module focused on `hygiene_audit` over unreadable rows.

use crate::audit::{AuditArgs, AuditReport, DEFAULT_MAX_SCAN, hygiene_audit};
use crate::clean::clean_test_support::{faulty_store, item, store};
use clio_config::ranking::HygieneWeights;
use clio_store::{
    ComplianceStore, DekProvider, DistilledUnitRecord, LocalDevKms, SqliteStore, Store,
    SubjectEraseSpec, subject_bank_slot,
};
use clio_types::{AmError, ErrorCode};
use serde_json::{Value, json};
use std::sync::Arc;

const BANK: &str = "bank-erased";

fn erase(store: &SqliteStore, subject_id: &str) {
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: BANK,
            subject_id,
            request_id: "req-1",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-09-19T00:00:00Z",
            salt: b"test-salt",
            slot: None,
            banks: None,
        })
        .unwrap();
}

/// The whole report as a caller receives it, every candidate included.
fn audit(store: &SqliteStore) -> Value {
    serde_json::to_value(try_audit(store).unwrap()).unwrap()
}

fn try_audit(store: &SqliteStore) -> Result<AuditReport, AmError> {
    hygiene_audit(&AuditArgs {
        store,
        bank: BANK,
        now: "2026-09-20T00:00:00Z",
        min_score: 0.0,
        limit: 50,
        offset: 0,
        weights: &HygieneWeights::default(),
        stale_half_life_days: 90.0,
        max_scan: DEFAULT_MAX_SCAN,
    })
}

#[test]
fn the_audit_completes_and_counts_the_rows_of_an_erased_subject() {
    let s = store();
    for id in ["itm-erased", "itm-kept"] {
        s.create_memory_item(&item(id, BANK, "scratch note"), "actor")
            .unwrap();
    }
    let whole = audit(&s);
    assert_eq!(whole.get("unreadable"), None, "nothing is skipped yet");
    assert_eq!(whole["incomplete"], json!(false), "{whole}");

    erase(&s, "subj-itm-erased");

    let report = audit(&s);
    assert_eq!(report["scanned"], json!(1), "{report}");
    assert_eq!(report["unreadable"], json!(1), "{report}");
    assert_eq!(report["incomplete"], json!(false), "no content is left out");
    assert_eq!(report["candidates"][0]["item_id"], json!("itm-kept"));
    assert!(!report.to_string().contains("subj-itm-erased"), "{report}");
}

#[test]
fn the_audit_completes_over_a_derived_row_that_an_erasure_purged() {
    let s = store();
    for id in ["hub", "source"] {
        s.create_memory_item(&item(id, BANK, "scratch note"), "actor")
            .unwrap();
    }
    let unit_id = "hub-distill:bank-erased:hub";
    let mut unit = item(unit_id, BANK, "unit gist");
    unit.source_ref = Some("hub_distilled".into());
    unit.snapshot = Some(json!({
        "hub_id": "hub",
        "neighbor_ids": ["source"],
        "neighbor_count": 1,
    }));
    let record = DistilledUnitRecord::new(
        BANK,
        unit_id,
        "hub",
        ["source".to_owned()],
        "hub_distilled",
        "2026-06-01T00:00:00Z",
    );
    s.commit_distilled_unit(&unit, &record, "actor").unwrap();

    erase(&s, "subj-source");

    let report = audit(&s);
    assert_eq!(
        report["scanned"],
        json!(1),
        "only the hub is readable: {report}"
    );
    assert_eq!(report["unreadable"], json!(2), "source and unit: {report}");
    // The purged unit reads like a damaged row: its own subject is not erased.
    assert_eq!(report["incomplete"], json!(true), "{report}");
    assert!(!report.to_string().contains("subj-"), "{report}");
}

#[test]
fn a_damaged_row_marks_the_report_incomplete_beside_an_erased_one() {
    let s = faulty_store("itm-damaged", ErrorCode::UnreadableContent);
    for id in ["itm-damaged", "itm-erased"] {
        s.create_memory_item(&item(id, BANK, "scratch note"), "actor")
            .unwrap();
    }

    erase(&s, "subj-itm-erased");

    let report = audit(&s);
    assert_eq!(report["unreadable"], json!(2), "{report}");
    assert_eq!(report["incomplete"], json!(true), "{report}");
}

#[test]
fn a_missing_key_fails_the_audit_with_its_message() {
    let kms = Arc::new(LocalDevKms::new());
    let s = SqliteStore::open_in_memory(kms.clone()).unwrap();
    s.create_memory_item(&item("itm-1", BANK, "scratch note"), "actor")
        .unwrap();
    let slot = subject_bank_slot(kms.as_ref(), BANK, "subj-itm-1").unwrap();
    kms.forget_dek(&slot).unwrap();

    let refused = try_audit(&s).unwrap_err();

    assert_eq!(refused.code, ErrorCode::Forbidden, "{refused}");
    assert!(
        refused.message.starts_with("no DEK for subject"),
        "{refused}"
    );
}

#[test]
fn a_backend_failure_fails_the_audit() {
    let s = faulty_store("itm-1", ErrorCode::Internal);
    s.create_memory_item(&item("itm-1", BANK, "scratch note"), "actor")
        .unwrap();

    assert_eq!(try_audit(&s).unwrap_err().code, ErrorCode::Internal);
}
