// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing `temporal_history` with an `item:` target
//! over the tool surface, on SQLite and Postgres.
//!
//! ## Owns
//! - Chain, field, ending, point-in-time, not-found and erasure assertions
//!
//! ## Does not own
//! - The chain SQL (`clio-store`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::read_history;
use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use clio_store::CorrectionSpec;
use clio_types::{
    Actor, AmError, EpistemicKind, ErrorCode, ItemKind, MemoryItem, SemanticCategory,
};
use serde_json::{Value, json};
use std::sync::Arc;

const START: &str = "2026-01-01T00:00:00Z";
const SECOND: &str = "2026-02-01T00:00:00Z";
const THIRD: &str = "2026-03-01T00:00:00Z";
/// When the first version was true, earlier than when it was recorded.
const TRUE_FROM: &str = "2025-06-01T00:00:00Z";

fn history(state: &McpState, bank: &str, target: &str, extra: &Value) -> Result<Value, AmError> {
    let mut args = json!({"bank": bank, "target": target});
    for (key, value) in extra.as_object().expect("object") {
        args[key] = value.clone();
    }
    read_history::dispatch(state, "temporal_history", &args).expect("read tool routed")
}

fn item(id: &str, bank: &str, subject: &str, text: &str, at: &str) -> MemoryItem {
    MemoryItem {
        id: id.into(),
        bank_id: bank.into(),
        subject_id: subject.into(),
        kind: ItemKind::Semantic,
        category: Some(SemanticCategory::ToolConfig),
        episodic_type: None,
        epistemic_kind: EpistemicKind::Fact,
        source_type: None,
        confidence: None,
        admission_score: Some(0.8),
        source_ref: None,
        snapshot: None,
        gist: Some(text.into()),
        context: None,
        valid_from: at.into(),
        valid_until: None,
        tx_from: at.into(),
        tx_until: None,
        created_at: at.into(),
        updated_at: at.into(),
    }
}

/// The ids and endings of the versions a payload lists.
fn ends(payload: &Value) -> Vec<(String, String)> {
    let text = |v: &Value, key: &str| v[key].as_str().expect("string").to_owned();
    let versions = payload["versions"].as_array().expect("versions");
    versions
        .iter()
        .map(|v| (text(v, "item_id"), text(v, "ended")))
        .collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(id, ended)| ((*id).to_owned(), (*ended).to_owned()))
        .collect()
}

fn correct(state: &McpState, prior: &str, next: MemoryItem, at: &str) {
    state
        .store
        .correct_item(&CorrectionSpec {
            bank_id: next.bank_id.clone(),
            prior_item_id: prior.into(),
            new_item: next,
            reason: "moved".into(),
            actor: "agent".into(),
            timestamp: at.into(),
        })
        .expect("correct");
}

/// Stamps that tie, or run against the chain, do not reorder it, with or
/// without `as_of` on either axis.
fn check_pointer_order(state: &McpState, run: &str) {
    let bank = format!("history-order-{run}");
    let subject = format!("order-subject-{run}");
    let row = |id: &str, at: &str| item(id, &bank, &subject, "desk by the window", at);
    let store_row = |id: &str| {
        let first = row(id, START);
        state
            .store
            .create_memory_item(&first, "agent")
            .expect("row");
    };

    // Two corrections in one second, under ids that sort against the chain.
    let [old, mid, new] = ["c", "b", "a"].map(|n| format!("{n}-same-{run}"));
    store_row(&old);
    correct(state, &old, row(&mid, START), START);
    correct(state, &mid, row(&new, START), START);
    let same_second = pairs(&[(&old, "corrected"), (&mid, "corrected"), (&new, "current")]);

    // A correction that says it was true before the version it corrects.
    let [stated, backdated] = ["stated", "backdated"].map(|n| format!("{n}-{run}"));
    store_row(&stated);
    let mut next = row(&backdated, SECOND);
    next.valid_from = TRUE_FROM.into();
    correct(state, &stated, next, SECOND);
    let backwards = pairs(&[(&stated, "corrected"), (&backdated, "current")]);

    for (named, expected) in [(&mid, &same_second), (&stated, &backwards)] {
        for extra in [
            json!({}),
            json!({"as_of": THIRD}),
            json!({"as_of": THIRD, "time_axis": "transaction"}),
        ] {
            let target = format!("item:{named}");
            let read = history(state, &bank, &target, &extra).expect("chain");
            assert_eq!(&ends(&read), expected, "{extra} {read}");
        }
    }
}

fn check(state: &McpState, backend: &str) {
    // Unique per run: the Postgres database and the erasure journal outlive it.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let run = format!("{backend}-{nanos}");
    check_pointer_order(state, &run);
    let bank = format!("history-item-{run}");
    let subject = format!("history-subject-{run}");
    let [a, b, c, lone, gone] = ["a", "b", "c", "lone", "gone"].map(|n| format!("{n}-{run}"));
    let mut first = item(&a, &bank, &subject, "office in Boston", START);
    first.valid_from = TRUE_FROM.into();
    state.store.create_memory_item(&first, "agent").expect("a");
    for (prior, next, text, at) in [
        (&a, &b, "office in Denver", SECOND),
        (&b, &c, "office in Austin", THIRD),
    ] {
        state
            .store
            .correct_item(&CorrectionSpec {
                bank_id: bank.clone(),
                prior_item_id: prior.clone(),
                new_item: item(next, &bank, &subject, text, at),
                reason: "moved".into(),
                actor: "agent".into(),
                timestamp: at.into(),
            })
            .expect("correct");
    }
    for id in [&lone, &gone] {
        let row = item(id, &bank, &subject, "parking is free", START);
        state.store.create_memory_item(&row, "agent").expect("row");
    }
    state
        .store
        .invalidate_item(&bank, &lone, SECOND, SECOND, None, "agent")
        .expect("invalidate");
    state
        .store
        .discard_item(&bank, &gone, "cleanup", SECOND, "agent")
        .expect("discard");

    // Any version names the same chain, oldest first.
    let chain = pairs(&[(&a, "corrected"), (&b, "corrected"), (&c, "current")]);
    for named in [&a, &b, &c] {
        let read = history(state, &bank, &format!("item:{named}"), &json!({})).expect("chain");
        assert_eq!(read["target_kind"], "item", "{read}");
        assert_eq!(ends(&read), chain, "{read}");
        assert_eq!(
            read["versions"][0],
            json!({
                "item_id": a, "text": "office in Boston", "valid_from": TRUE_FROM,
                "valid_until": SECOND, "recorded_at": START, "ended": "corrected",
                "discarded": false
            })
        );
    }
    for (id, ended) in [(&lone, "invalidated"), (&gone, "discarded")] {
        let read = history(state, &bank, &format!("item:{id}"), &json!({})).expect("single");
        assert_eq!(ends(&read), pairs(&[(id, ended)]), "{read}");
    }

    // `as_of` keeps the versions that had started on the chosen axis.
    let target = format!("item:{c}");
    let at = |as_of: &str, axis: &str| {
        let extra = json!({"as_of": as_of, "time_axis": axis});
        let read = history(state, &bank, &target, &extra).expect("as of");
        assert_eq!(read["as_of"], as_of, "{read}");
        assert_eq!(read["time_axis"], axis, "{read}");
        ends(&read).len()
    };
    assert_eq!(at(SECOND, "valid"), 2);
    assert_eq!(at(SECOND, "transaction"), 2);
    assert_eq!(at("2025-12-01T00:00:00Z", "valid"), 1);
    assert_eq!(at("2025-12-01T00:00:00Z", "transaction"), 0);

    // Another bank's id and an unknown id get one answer.
    let unknown = format!("unknown-{run}");
    for (in_bank, id) in [(format!("elsewhere-{run}"), &a), (bank.clone(), &unknown)] {
        let error = history(state, &in_bank, &format!("item:{id}"), &json!({})).unwrap_err();
        assert_eq!(error.code, ErrorCode::ItemNotFound, "{error:?}");
        assert_eq!(error.message, format!("item `{id}` not found in bank"));
    }

    let erased = dispatch(
        state,
        "erase_request",
        &json!({"bank": bank, "subject_id": subject, "legal_basis": "GDPR_ART_17",
                "request_id": format!("request-{run}"), "confirm": true}),
    );
    assert_eq!(erased["ok"], json!(true), "{erased}");
    let read = history(state, &bank, &target, &json!({})).expect("erased chain");
    assert_eq!(ends(&read), chain, "{read}");
    let versions = read["versions"].as_array().expect("versions");
    assert!(versions.iter().all(|v| v["text"].is_null()), "{read}");
}

/// A harness actor, which may run the erasure the last step needs.
fn open(mut options: McpOpenOptions) -> Arc<McpState> {
    options.default_actor = Actor::Harness;
    McpState::open_with_effective(&options, &json!({})).expect("state")
}

#[test]
fn item_history_on_sqlite() {
    check(&open(McpOpenOptions::default()), "sqlite");
}

#[test]
fn item_history_on_postgres() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the item history test") else {
        return;
    };
    let _guard = clio_store::lock_pg_test();
    let options = McpOpenOptions {
        backend: "postgres".into(),
        database_url: url,
        ..McpOpenOptions::default()
    };
    check(&open(options), "pg");
}
