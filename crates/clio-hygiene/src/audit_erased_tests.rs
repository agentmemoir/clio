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

use crate::audit::{AuditArgs, DEFAULT_MAX_SCAN, hygiene_audit};
use crate::clean::clean_test_support::{item, store};
use clio_config::ranking::HygieneWeights;
use clio_store::{ComplianceStore, DistilledUnitRecord, SqliteStore, Store, SubjectEraseSpec};
use serde_json::{Value, json};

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
    let report = hygiene_audit(&AuditArgs {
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
    .unwrap();
    serde_json::to_value(&report).unwrap()
}

#[test]
fn the_audit_completes_and_counts_the_rows_of_an_erased_subject() {
    let s = store();
    for id in ["itm-erased", "itm-kept"] {
        s.create_memory_item(&item(id, BANK, "scratch note"), "actor")
            .unwrap();
    }
    assert_eq!(audit(&s).get("unreadable"), None, "nothing is skipped yet");

    erase(&s, "subj-itm-erased");

    let report = audit(&s);
    assert_eq!(report["scanned"], json!(1), "{report}");
    assert_eq!(report["unreadable"], json!(1), "{report}");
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
    assert!(!report.to_string().contains("subj-"), "{report}");
}
