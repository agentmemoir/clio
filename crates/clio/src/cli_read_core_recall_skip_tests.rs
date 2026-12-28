// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the recall-path regression tests at the
//! CLI/MCP entry point: an item of an erased subject (its DEK destroyed) is
//! skipped without a warning, content that is damaged and that no erasure took
//! is skipped with a single warning, neither aborts the query, a direct read of
//! an erased id still fails, and text-mode recall shows hit content.
//!
//! ## Owns
//! - Assertions over `recall`/`get` for an erased and a damaged candidate
//!   through `run_with_state` (the same seam the CLI uses)
//!
//! ## Does not own
//! - The retrieval skip policy (`clio-retrieve::hybrid`) or the text renderer
//!   (`cli_read_render`), which are only exercised here
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::cli_read_test_support::{TS, call, json_of, run_state};
use crate::setup_support_tests::temp_dir;
use clio_mcp::runtime::{McpOpenOptions, McpState};
use clio_store::{LocalDevKms, SqliteStore};
use serde_json::{Value, json};
use std::process::ExitCode;
use std::sync::Arc;

/// Store one admitted item under an explicit subject id and register its
/// lexical doc, so a test can shred exactly one candidate's DEK.
fn seed_subject(state: &McpState, bank: &str, id: &str, gist: &str, subject: &str) {
    let stored = call(
        state,
        "store",
        json!({
            "item": {
                "id": id,
                "subject_id": subject,
                "gist": gist,
                "snapshot": {"entity": gist, "amount": 1, "date": "2024-01-01"}
            },
            "category": "task_spec",
            "epistemic_kind": "fact",
            "source_text": format!("The user prefers {gist} (1 note since 2024-01-01)."),
            "bank": bank,
            "actor": "agent",
            "timestamp": TS
        }),
    );
    assert_eq!(stored["ok"], json!(true), "seed {id}: {stored}");
    state
        .index
        .put_lexical_doc(bank, id, gist)
        .expect("lexical doc");
}

/// In-memory state with one readable and one crypto-shredded candidate.
fn state_with_shredded_candidate() -> Arc<McpState> {
    shredded_candidate_state(&McpOpenOptions::default())
}

/// The same two candidates in the database that `options` names.
fn shredded_candidate_state(options: &McpOpenOptions) -> Arc<McpState> {
    let state = McpState::open_with_effective(options, &serde_json::json!({})).expect("state");
    seed_subject(&state, "bank-a", "itm-ok", "alpha readable", "subj-ok");
    seed_subject(
        &state,
        "bank-a",
        "itm-shred",
        "alpha shredded",
        "subj-shred",
    );
    let slot = clio_store::subject_bank_slot(state.kms.as_ref(), "bank-a", "subj-shred");
    state
        .kms
        .destroy_dek(&slot.expect("slot"))
        .expect("destroy DEK");
    state
}

/// Recall `alpha` and return the hit ids and the warnings.
fn recall_alpha(state: &Arc<McpState>) -> (Vec<String>, Vec<String>) {
    let (code, out, err) = run_state("recall", &["alpha", "--bank", "bank-a"], state, false);
    assert_eq!(code, ExitCode::from(0));
    assert!(err.is_empty(), "stderr: {err}");
    let value = json_of(&out);
    assert_eq!(value["ok"], json!(true), "payload: {value}");
    let text = |v: &Value| v.as_str().expect("string").to_owned();
    let hits = value["hits"].as_array().expect("hits");
    let warnings = value["warnings"].as_array().expect("warnings");
    (
        hits.iter().map(|h| text(&h["item_id"])).collect(),
        warnings.iter().map(text).collect(),
    )
}

#[test]
fn recall_skips_an_erased_candidate_without_a_warning() {
    let (ids, warnings) = recall_alpha(&state_with_shredded_candidate());
    assert_eq!(ids, ["itm-ok"]);
    assert!(
        !warnings
            .iter()
            .any(|w| w.contains("unreadable") || w.contains("itm-shred")),
        "warnings: {warnings:?}"
    );
}

#[test]
fn recall_skips_damaged_content_with_one_warning() {
    let dir = temp_dir("recall-damaged");
    let db = dir.join("clio.db");
    let state = shredded_candidate_state(&McpOpenOptions {
        database_url: db.to_str().expect("utf8 path").to_owned(),
        ..McpOpenOptions::default()
    });
    seed_subject(
        &state,
        "bank-a",
        "itm-damaged",
        "alpha damaged",
        "subj-damaged",
    );
    // The store's own connection: the schema refuses a write from any other.
    SqliteStore::open(&db, Arc::new(LocalDevKms::new()))
        .expect("open the store")
        .test_execute(
            "UPDATE items SET content_ciphertext = 'not an envelope' WHERE id = 'itm-damaged'",
        )
        .expect("damage");

    let (ids, warnings) = recall_alpha(&state);
    assert_eq!(ids, ["itm-ok"]);
    let skips: Vec<&String> = warnings
        .iter()
        .filter(|w| w.contains("unreadable"))
        .collect();
    assert_eq!(skips.len(), 1, "warnings: {warnings:?}");
    assert!(skips[0].contains("itm-damaged"), "warning: {}", skips[0]);
}

#[test]
fn direct_get_of_an_erased_candidate_still_errors() {
    let state = state_with_shredded_candidate();
    let (code, out, err) = run_state("get", &["itm-shred", "--bank", "bank-a"], &state, false);
    assert_ne!(code, ExitCode::from(0));
    assert!(out.is_empty(), "stdout: {out}");
    let envelope = json_of(&err);
    assert_eq!(envelope["ok"], json!(false));

    // The readable sibling still reads fine.
    let (code, out, _) = run_state("get", &["itm-ok", "--bank", "bank-a"], &state, false);
    assert_eq!(code, ExitCode::from(0));
    assert_eq!(json_of(&out)["id"], json!("itm-ok"));
}

#[test]
fn text_mode_recall_shows_hit_content() {
    let state = state_with_shredded_candidate();
    let (code, out, _) = run_state("recall", &["alpha", "--bank", "bank-a"], &state, true);
    assert_eq!(code, ExitCode::from(0));
    assert!(out.contains("alpha readable"), "{out}");
    assert!(!out.contains("itm-shred"), "{out}");
}
