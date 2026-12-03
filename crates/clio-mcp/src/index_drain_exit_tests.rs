// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the bounded exit drain: a drain that
//! empties a queue longer than one batch, and a wait that gives up at its
//! limit and leaves the queued rows in place.
//!
//! ## Owns
//! - The scenario tests for `IndexDrain::drain_until_idle` and `finish_within`
//!
//! ## Does not own
//! - Production drain behavior (`index_drain`)
//! - Outbox processing policy (`clio-index`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the exit drain.

use crate::index_drain::{INDEX_MAX_BATCH, finish_within};
use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use serde_json::{Value, json};
use std::sync::{Arc, mpsc};
use std::time::Duration;

fn state() -> Arc<McpState> {
    McpState::open_with_effective(&McpOpenOptions::default(), &json!({})).expect("state")
}

/// Store one item. No sweeper runs in these tests, so its job stays queued.
fn store(state: &McpState, id: &str) {
    let args = json!({
        "item": {
            "id": id,
            "subject_id": id,
            "gist": format!("exit drain gist {id}"),
            "snapshot": {"entity": format!("exit drain gist {id}"), "amount": 1, "date": "2024-01-01"}
        },
        "category": "persona",
        "epistemic_kind": "fact",
        "source_text": format!("exit drain gist {id} (1 note since 2024-01-01)."),
        "bank": "exit-bank",
        "actor": "agent"
    });
    let out: Value = dispatch(state, "store", &args);
    assert_eq!(out["ok"], json!(true), "{out}");
}

#[test]
fn drain_until_idle_empties_a_queue_longer_than_one_batch() {
    let state = state();
    let queued = INDEX_MAX_BATCH + 1;
    for n in 0..queued {
        store(&state, &format!("itm-exit-{n}"));
    }
    assert_eq!(
        state.index_drain.pending_jobs().expect("count"),
        queued as u64
    );
    state.index_drain.drain_until_idle().expect("drain");
    assert_eq!(state.index_drain.pending_jobs().expect("count"), 0);
}

#[test]
fn a_drain_that_outlasts_the_limit_is_left_running_and_its_rows_stay_queued() {
    let state = state();
    store(&state, "itm-exit-held");
    let (release, held) = mpsc::channel::<()>();
    let in_time = finish_within(Duration::from_millis(10), move || {
        let _ = held.recv();
    });
    assert!(!in_time, "a drain that never returns must miss the limit");
    assert_eq!(state.index_drain.pending_jobs().expect("count"), 1);
    drop(release);
}

#[test]
fn a_drain_that_returns_in_time_is_reported_in_time() {
    assert!(finish_within(Duration::from_secs(10), || {}));
}
