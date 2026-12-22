// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests how the store-path write reads its arguments: an absent
//! gist stays absent, and a blank gist, an oversized `source_text` or an
//! oversized snapshot string is refused before anything is stored.
//!
//! ## Owns
//! - Assertions over `gist_of`, `source_text_arg` and `snapshot_arg`
//!
//! ## Does not own
//! - The store path itself (see `store_write`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use serde_json::json;

#[test]
fn an_absent_gist_stays_absent() {
    assert_eq!(gist_of(&json!({})).expect("absent gist"), None);
}

#[test]
fn a_non_blank_gist_is_kept_as_given() {
    assert_eq!(
        gist_of(&json!({"gist": "Tom walks on Fridays"})).expect("gist"),
        Some("Tom walks on Fridays".to_owned())
    );
}

#[test]
fn an_empty_or_whitespace_only_gist_is_refused() {
    for blank in ["", "   ", "\t\n"] {
        let error = gist_of(&json!({ "gist": blank })).expect_err("blank gist");
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{blank:?}");
        assert!(
            error
                .message
                .contains("must not be empty or whitespace-only"),
            "{blank:?}: {}",
            error.message
        );
    }
}

#[test]
fn an_item_needs_a_gist_or_a_snapshot() {
    let refused = require_content(&json!({"item": {"id": "itm-x"}})).expect_err("no content");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert!(
        refused.message.contains("item.gist is required"),
        "{}",
        refused.message
    );
    assert!(
        require_content(&json!({})).is_err(),
        "a call with no item has no content"
    );
    assert!(require_content(&json!({"item": {"snapshot": {"amount": 1}}})).is_ok());
}

#[test]
fn a_repeated_store_is_refused_as_not_ok_and_a_dry_run_keeps_its_verdict() {
    use crate::runtime::McpOpenOptions;
    let s = McpState::open_with_effective(&McpOpenOptions::default(), &serde_json::json!({}))
        .expect("state");
    let args = json!({
        "item": {
            "id": "itm-dup-1", "subject_id": "subj-dup", "gist": "terse dup answers",
            "snapshot": {"entity": "terse dup answers", "amount": 1, "date": "2024-01-01"}
        },
        "category": "persona", "epistemic_kind": "fact", "bank": "bank-a", "actor": "agent",
        "source_text": "The user prefers terse dup answers (1 note since 2024-01-01)."
    });
    let first = store_envelope(&s, &args);
    assert_eq!(first["ok"], json!(true), "{first}");
    let mut again = args;
    again["item"]["id"] = json!("itm-dup-2");
    let refused = store_envelope(&s, &again);
    assert_eq!(refused["ok"], json!(false), "{refused}");
    assert_eq!(refused["code"], json!("duplicate"), "{refused}");
    assert_eq!(refused["duplicate"], json!(true), "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("duplicate: nothing stored"),
        "{refused}"
    );
    let mut preview = again;
    preview["dry_run"] = json!(true);
    let verdict = store_envelope(&s, &preview);
    assert_eq!(verdict["ok"], json!(true), "{verdict}");
    assert_eq!(verdict["pass"], json!(false), "{verdict}");
}

#[test]
fn source_text_over_the_byte_cap_is_refused_untruncated() {
    let at_cap = "é".repeat(SOURCE_TEXT_MAX_BYTES / 2);
    assert_eq!(
        source_text_arg(&json!({ "source_text": at_cap })).expect("at cap"),
        Some(at_cap.as_str())
    );
    assert_eq!(source_text_arg(&json!({})).expect("absent"), None);
    let over = format!("{at_cap}x");
    let refused = source_text_arg(&json!({ "source_text": over })).expect_err("over cap");
    assert_eq!(refused.code, ErrorCode::OutOfRange);
    assert!(
        refused
            .message
            .contains("at most 65536 UTF-8 bytes, got 65537"),
        "{}",
        refused.message
    );
}

/// A store or preview with an oversized haystack is refused before the
/// verifier runs, so one call cannot ask for unbounded span-verify work.
#[test]
fn store_path_refuses_an_oversized_source_text() {
    let runtime = clio_config::Runtime::with_env(&|_: &str| None);
    let state = crate::runtime::McpState::open_with_runtime(
        &crate::runtime::McpOpenOptions::default(),
        runtime,
    )
    .expect("state");
    let args = json!({
        "bank": "verify-cap",
        "item": {"snapshot": {"amount": 5}},
        "category": "task_spec",
        "epistemic_kind": "fact",
        "source_text": "1".repeat(SOURCE_TEXT_MAX_BYTES + 1),
    });
    for refused in [admit_preview(&state, &args), store(&state, &args)] {
        let error = refused.expect_err("oversized source_text");
        assert_eq!(error.code, ErrorCode::OutOfRange);
        assert!(
            error.message.contains("source_text must be at most"),
            "{}",
            error.message
        );
    }
}

/// A store or preview whose snapshot holds an oversized string is refused; one
/// at the bound reaches the gates.
#[test]
fn store_path_refuses_an_oversized_snapshot_string() {
    let runtime = clio_config::Runtime::with_env(&|_: &str| None);
    let state = crate::runtime::McpState::open_with_runtime(
        &crate::runtime::McpOpenOptions::default(),
        runtime,
    )
    .expect("state");
    let args = |note: String| {
        json!({
            "bank": "snapshot-cap",
            "item": {"snapshot": {"note": note}},
            "category": "task_spec",
            "epistemic_kind": "fact",
            "source_text": "a short source",
        })
    };
    let at_cap = "x".repeat(clio_types::MAX_SNAPSHOT_STRING_BYTES);
    let scored = admit_preview(&state, &args(at_cap.clone())).expect("at the bound");
    assert_eq!(scored["pass"], json!(false), "the gates judged it");
    let over = args(at_cap + "x");
    for refused in [admit_preview(&state, &over), store(&state, &over)] {
        let error = refused.expect_err("oversized snapshot string");
        assert_eq!(error.code, ErrorCode::OutOfRange);
        assert!(
            error.message.contains("a string in snapshot must be"),
            "{}",
            error.message
        );
    }
}
