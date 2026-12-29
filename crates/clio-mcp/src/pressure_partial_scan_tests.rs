// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests which skipped rows make `maintenance_status` and `stats`
//! hold back a hygiene count: not those an erasure erased or purged, but those
//! whose stored content cannot be opened.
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

use super::pressure_tests::{BANK, NOW};
use crate::runtime::{McpOpenOptions, McpState};
use clio_store::{DistilledUnitRecord, SqliteStore, SubjectEraseSpec};
use clio_types::{EpistemicKind, ItemKind, MemoryItem, SemanticCategory};
use serde_json::{Value, json};
use std::sync::Arc;

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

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
fn counts_are_held_back_for_damaged_rows_but_not_for_erased_or_purged_ones() {
    // A file database, so a second handle can damage a row.
    let dir = std::env::temp_dir().join(format!("clio-partial-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let db = dir.join("store.db");
    let options = McpOpenOptions {
        database_url: db.display().to_string(),
        default_bank: BANK.into(),
        ..McpOpenOptions::default()
    };
    let s = McpState::open_with_effective(&options, &json!({})).expect("state");
    for id in ["erased", "kept"] {
        s.store
            .create_memory_item(&item(id), "agent")
            .expect("item");
    }
    let args = json!({"bank": BANK, "timestamp": NOW});
    let call =
        |tool: &str| -> Value { crate::read_tools::dispatch(&s, tool, &args).expect("report") };
    let archive = || call("maintenance_status")["pressure"]["archive_candidates"].clone();
    let erase = |subject_id: &str| {
        s.compliance
            .erase_subject(&SubjectEraseSpec {
                bank_id: BANK,
                subject_id,
                request_id: subject_id,
                legal_basis: "GDPR_ART_17",
                reason_code: "COMPLIANCE_CRYPTO_SHRED",
                deleted_at: NOW,
                salt: &SALT[..],
                slot: None,
                banks: None,
            })
            .expect("erase");
    };
    let assert_counts = |reported: bool| {
        let entry = archive();
        assert_eq!(entry["incomplete"], json!(!reported), "{entry}");
        assert!(entry["count"].is_u64(), "{entry}");
        let stats = call("stats").to_string();
        for count in ["\"flagged\"", "\"archive candidates\""] {
            assert_eq!(stats.contains(count), reported, "{count}: {stats}");
        }
    };

    assert_counts(true);

    erase("subj-erased");
    assert_counts(true);

    // A derived item whose source is erased is purged, though its own subject
    // is not erased.
    let unit_id = "hub-distill:unit";
    let mut unit = item(unit_id);
    unit.source_ref = Some("hub_distilled".into());
    unit.snapshot = Some(json!({
        "hub_id": "kept",
        "neighbor_ids": ["source"],
        "neighbor_count": 1,
    }));
    s.store
        .create_memory_item(&item("source"), "agent")
        .expect("source");
    let record = DistilledUnitRecord::new(
        BANK,
        unit_id,
        "kept",
        ["source".to_owned()],
        "hub_distilled",
        NOW,
    );
    s.store
        .commit_distilled_unit(&unit, &record, "agent")
        .expect("unit");
    erase("subj-source");
    assert_counts(true);

    SqliteStore::open(&db, Arc::clone(&s.kms))
        .expect("second handle")
        .test_execute("UPDATE items SET content_ciphertext = 'damaged' WHERE id = 'kept'")
        .expect("damage");
    assert_counts(false);
    std::fs::remove_dir_all(dir).expect("remove the test dir");
}
