// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that every entry point that walks JSON or text from a
//! caller takes time in step with the size of its input, whatever its shape.
//!
//! ## Owns
//! - `ENTRY_POINTS`, the walks; a new one is one line
//! - The shapes; a new one is one test
//!
//! ## Does not own
//! - What each entry point returns (the unit tests beside it)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use clio_compliance::audit_trail;
use clio_config::secret::{
    mask_string_secrets, masked_clone, scrub_inline_secrets, scrubbed_clone,
};
use clio_hygiene::detect_noise;
use clio_mcp::runtime::{McpOpenOptions, McpState};
use clio_mcp::write_tools::dispatch_in_scope;
use clio_types::MemoryItem;
use clio_write::telemetry::redact_preview;
use clio_write::{VerifyConfig, default_event_fields, verify_snapshot};
use serde_json::{Map, Value, json};
use std::hint::black_box;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Generous for a linear walk of these shapes in a debug build, so a busy
/// machine passes.
const BUDGET: Duration = Duration::from_secs(20);

const BANK: &str = "linear-walks";
const TS: &str = "2026-01-01T00:00:00Z";

type EntryPoint = (&'static str, fn(&Value));

const ENTRY_POINTS: &[EntryPoint] = &[
    ("masked_clone", |v| drop(black_box(masked_clone(v)))),
    ("scrubbed_clone", |v| drop(black_box(scrubbed_clone(v)))),
    ("mask_string_secrets", |v| {
        mask_string_secrets("index.api", &mut v.clone());
    }),
    ("scrub_inline_secrets", |v| {
        drop(black_box(scrub_inline_secrets(&v.to_string())));
    }),
    ("redact_preview", |v| {
        drop(black_box(redact_preview(Some(v), None, Some(v))));
    }),
    ("verify_snapshot", |v| {
        let fields = default_event_fields();
        let config = VerifyConfig::default();
        drop(black_box(verify_snapshot("Ada", v, &fields, &config)));
    }),
    ("detect_noise", |v| {
        drop(black_box(detect_noise(&v.to_string())));
    }),
    ("stored item reads", stored_item_reads),
];

/// The reads that mask what a bank holds: the audit trail, the inspector and
/// the hygiene audit, over one item that holds the document as its snapshot.
fn stored_item_reads(document: &Value) {
    let state = McpState::open_with_effective(
        &McpOpenOptions {
            default_bank: BANK.into(),
            ..McpOpenOptions::default()
        },
        &json!({ "mcp": { "tool_profile": "all" } }),
    )
    .expect("open the hermetic state");
    let item: MemoryItem = serde_json::from_value(json!({
        "id": "item-1", "bank_id": BANK, "subject_id": "subject-1",
        "kind": "semantic", "category": "task_spec", "epistemic_kind": "fact",
        "snapshot": document, "gist": "words",
        "valid_from": TS, "tx_from": TS, "created_at": TS, "updated_at": TS
    }))
    .expect("a memory item");
    state
        .store
        .create_memory_item(&item, "agent")
        .expect("store the item");
    audit_trail(state.store.as_ref(), BANK, "item-1").expect("audit trail");
    for tool in ["inspect", "hygiene_audit"] {
        let args = json!({"bank": BANK, "min_score": 0.0, "timestamp": TS});
        let result = dispatch_in_scope(&state, tool, &args, clio_mcp::ToolScope::Advertised);
        assert_eq!(result["ok"], json!(true), "{tool}");
    }
}

/// Run every entry point over `document`, each on its own thread so one that
/// is over the budget fails the test instead of holding it.
fn assert_linear(document: &Value) {
    let mut late = Vec::new();
    for (name, walk) in ENTRY_POINTS {
        let (done, finished) = mpsc::channel();
        let document = document.clone();
        std::thread::spawn(move || {
            walk(&document);
            // The receiver is gone once the budget has passed.
            let _ = done.send(());
        });
        let started = Instant::now();
        match finished.recv_timeout(BUDGET) {
            Ok(()) => println!("{name}: {:?}", started.elapsed()),
            Err(mpsc::RecvTimeoutError::Timeout) => late.push(*name),
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("{name} panicked"),
        }
    }
    assert!(late.is_empty(), "over {BUDGET:?}: {late:?}");
}

fn leaves(count: usize) -> Value {
    Value::Array(vec![json!("v"); count])
}

fn members(count: usize, prefix: &str) -> Value {
    let member = |i| (format!("{prefix}{i}"), json!("v"));
    Value::Object((0..count).map(member).collect::<Map<_, _>>())
}

#[test]
fn a_long_key_over_many_leaves() {
    assert_linear(&json!({ "n".repeat(1_000_000): members(8_000, "") }));
}

#[test]
fn a_long_array_name() {
    assert_linear(&json!({ "n".repeat(1_000_000): leaves(8_000) }));
}

#[test]
fn nested_long_keys() {
    let nest = |inner, _| json!({ "n".repeat(60_000): inner });
    assert_linear(&(0..16).fold(members(8_000, ""), nest));
}

#[test]
fn many_keys_that_mask_to_the_same_name() {
    assert_linear(&members(20_000, "-secret"));
}

#[test]
fn a_long_run_of_markers() {
    assert_linear(&json!({ "note": "api_key=secret:token ".repeat(15_000) }));
}

#[test]
fn a_long_run_of_known_prefixes() {
    assert_linear(&json!({ "note": "sk-ghp_".repeat(40_000) }));
}
