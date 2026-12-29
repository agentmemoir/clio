// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing a bank summarize over rows
//! whose content an erasure removed.
//!
//! ## Owns
//! - The skip entry of an erased subject's row and of a purged derived row
//! - The failure on stored content that cannot be opened
//!
//! ## Does not own
//! - The other summarize reports (`summarize_tools_tests`)
//! - The purged rule itself (`clio_store::is_purged_content`)
//!
//! ## Boundary
//!
//! A new reason to skip a row without content should normally add a case here.
//! Test-only. Never compiled into production builds.

use super::*;
use crate::runtime::McpOpenOptions;
use clio_store::{
    AssocEdgeRecord, AssocKind, HUB_DISTILL_EDGE_RELATIONSHIP, SqliteStore, SubjectEraseSpec,
};
use clio_types::{EpistemicKind, ItemKind, SemanticCategory};
use clio_write::ExtractCandidate;

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

const BANK: &str = "bank-summarize-erased";
const TS: &str = "2026-01-01T00:00:00Z";

#[derive(Debug)]
struct FixedGist;

impl Extractor for FixedGist {
    fn extract(&self, _req: &ExtractRequest) -> Result<ExtractCandidate, AmError> {
        Ok(ExtractCandidate {
            snapshot: None,
            gist: Some("new gist".to_owned()),
            source_ref: "summarize-erased-test".to_owned(),
            diagnostic: None,
        })
    }
}

fn put_item(state: &McpState, id: &str) {
    let item = MemoryItem {
        id: id.into(),
        bank_id: BANK.into(),
        subject_id: format!("subj-{id}"),
        kind: ItemKind::Semantic,
        category: Some(SemanticCategory::Schema),
        episodic_type: None,
        epistemic_kind: EpistemicKind::Fact,
        source_type: None,
        confidence: None,
        admission_score: None,
        source_ref: None,
        snapshot: Some(json!({"entity": id})),
        gist: Some("old gist".into()),
        valid_from: TS.into(),
        valid_until: None,
        tx_from: TS.into(),
        tx_until: None,
        created_at: TS.into(),
        updated_at: TS.into(),
        context: None,
    };
    state.store.create_memory_item(&item, "agent").unwrap();
}

/// A bank of one kept item, one item of an erased subject, and one item derived
/// from it.
fn erased_bank(options: &McpOpenOptions) -> Arc<McpState> {
    let state = McpState::open_with_effective(options, &json!({})).expect("state");
    for id in ["kept", "source", "derived"] {
        put_item(&state, id);
    }
    state
        .store
        .put_assoc_edge(&AssocEdgeRecord {
            id: "edge".into(),
            bank_id: BANK.into(),
            source_id: "derived".into(),
            target_id: "source".into(),
            assoc_kind: AssocKind::Explicit,
            relationship: Some(HUB_DISTILL_EDGE_RELATIONSHIP.into()),
            weight: 0.5,
            last_updated_at: TS.into(),
        })
        .unwrap();
    let erased = state
        .compliance
        .erase_subject(&SubjectEraseSpec {
            bank_id: BANK,
            subject_id: "subj-source",
            request_id: "req",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: TS,
            salt: &SALT[..],
            slot: None,
            banks: None,
        })
        .unwrap();
    assert_eq!(erased.derived_items_purged, 1);
    state
}

fn summarize_the_bank(state: &McpState) -> Result<Value, AmError> {
    let args = json!({"scope": "bank", "bank": BANK});
    summarize_with_extractor(state, &args, &FixedGist)
}

#[test]
fn a_bank_summarize_skips_and_names_the_rows_an_erasure_emptied() {
    let state = erased_bank(&McpOpenOptions::default());

    let report = summarize_the_bank(&state).expect("report");

    assert_eq!(report["count"]["summarized"], json!(1), "{report}");
    assert_eq!(report["summarized"][0]["item_id"], json!("kept"));
    let mut skipped = report["skipped"].as_array().unwrap().clone();
    skipped.sort_by_key(ToString::to_string);
    assert_eq!(
        skipped,
        [
            skip_entry("derived", "erased"),
            skip_entry("source", "erased")
        ]
    );
}

#[test]
fn a_bank_summarize_fails_on_stored_content_that_cannot_be_opened() {
    // A file database, so a second handle can damage a row.
    let dir = std::env::temp_dir().join(format!("clio-summarize-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let db = dir.join("store.db");
    let state = erased_bank(&McpOpenOptions {
        database_url: db.display().to_string(),
        ..McpOpenOptions::default()
    });
    SqliteStore::open(&db, Arc::clone(&state.kms))
        .unwrap()
        .test_execute("UPDATE items SET content_ciphertext = 'damaged' WHERE id = 'kept'")
        .unwrap();

    let refused = summarize_the_bank(&state).expect_err("damage is reported");

    assert_eq!(refused.code, ErrorCode::UnreadableContent, "{refused}");
    std::fs::remove_dir_all(dir).expect("remove the test dir");
}
