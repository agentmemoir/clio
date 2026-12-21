// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the `correct` tool and the `validate` `update`
//! route pass new text through the admission gates, as a discrete `update`
//! does, and that the new revision reports no source or score of the prior one.
//!
//! ## Owns
//! - The exact-duplicate refusal on both routes, with nothing written
//! - The provenance and score of an admitted correction
//!
//! ## Does not own
//! - The gate itself (`clio-write` `update_gate`)
//! - Correction routing and previews (`mutator_tools_correct_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::runtime::{McpOpenOptions, McpState};
use clio_types::MemoryItem;
use serde_json::{Value, json};

const BANK: &str = "bank-correct-gate";
const PRIOR_TEXT: &str = "the staging database host is db-stage-01";
const OTHER_TEXT: &str = "release notes are published every friday";

fn state() -> McpState {
    McpState::open_with_effective(&McpOpenOptions::default(), &json!({}))
        .expect("state")
        .as_ref()
        .clone()
}

fn call(state: &McpState, name: &str, args: &Value) -> Value {
    crate::write_tools::dispatch(state, name, args)
}

fn item(state: &McpState, id: &str) -> MemoryItem {
    state
        .store
        .get_memory_item(BANK, id)
        .expect("read")
        .expect("present")
}

/// Two stored items: the prior one cites evidence, the other one holds the
/// text a correction will try to copy.
fn seeded() -> McpState {
    let s = state();
    for (id, gist, evidence) in [
        ("itm-prior", PRIOR_TEXT, Some("turn-7")),
        ("itm-other", OTHER_TEXT, None),
    ] {
        let mut args = json!({
            "item": {"id": id, "subject_id": id, "gist": gist},
            "category": "tool_config", "epistemic_kind": "fact", "bank": BANK
        });
        if let Some(evidence) = evidence {
            args["evidence_ref"] = json!(evidence);
        }
        let out = call(&s, "store", &args);
        assert_eq!(out["ok"], json!(true), "{out}");
    }
    s
}

fn assert_refused_as_duplicate(s: &McpState, out: &Value) {
    assert_eq!(out["ok"], json!(false), "{out}");
    assert!(
        out["message"]
            .as_str()
            .unwrap_or_default()
            .contains("exact_duplicate"),
        "{out}"
    );
    assert!(
        item(s, "itm-prior").tx_until.is_none(),
        "the prior revision stays open: nothing was written"
    );
    let trail = call(
        s,
        "audit_trail",
        &json!({"item_id": "itm-prior", "bank": BANK}),
    );
    assert!(
        !trail.to_string().contains("corrects_item_id\":\"itm-prior"),
        "no corrected revision exists: {trail}"
    );
}

#[test]
fn correct_to_an_exact_duplicate_is_refused_and_writes_nothing() {
    let s = seeded();
    let out = call(
        &s,
        "correct",
        &json!({"item_id": "itm-prior", "new_value": OTHER_TEXT, "reason": "typo",
                "confirm": true, "bank": BANK}),
    );
    assert_refused_as_duplicate(&s, &out);
}

#[test]
fn validate_update_to_an_exact_duplicate_is_refused_and_writes_nothing() {
    let s = seeded();
    let out = call(
        &s,
        "validate",
        &json!({"item_id": "itm-prior", "action": "update", "note": "review",
                "new_content": OTHER_TEXT, "bank": BANK}),
    );
    assert_refused_as_duplicate(&s, &out);
}

#[test]
fn an_admitted_correction_cites_no_prior_source_and_carries_its_own_score() {
    let s = seeded();
    let prior = item(&s, "itm-prior");
    assert_eq!(prior.source_ref.as_deref(), Some("turn-7"));
    let out = call(
        &s,
        "correct",
        &json!({"item_id": "itm-prior",
                "new_value": "the staging database host is db-stage-02 behind the bastion",
                "reason": "host moved", "confirm": true, "bank": BANK}),
    );
    assert_eq!(out["ok"], json!(true), "{out}");
    let new_id = out["correction"]["new_item_id"]
        .as_str()
        .expect("new id")
        .to_owned();
    let corrected = item(&s, &new_id);
    assert_eq!(
        corrected.source_ref, None,
        "new text must not cite the prior revision's evidence"
    );
    assert!(
        corrected.admission_score.is_some(),
        "the gate scores the new text"
    );
    assert!(
        item(&s, "itm-prior").tx_until.is_some(),
        "the prior is closed"
    );
}
