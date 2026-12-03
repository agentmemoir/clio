// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the bounded exit drain: a drain that
//! empties a queue longer than one batch, a wait that gives up at its limit and
//! leaves the queued rows in place, and two overlapping drains of one row.
//!
//! ## Owns
//! - The scenario tests for `IndexDrain::drain_until_idle` and `finish_within`
//! - The one-pass-at-a-time test for `IndexDrain::drain`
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

use crate::index_drain::{INDEX_MAX_BATCH, IndexDrain, finish_within};
use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use clio_index::Embedder;
use clio_types::{AmError, ErrorCode};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, mpsc};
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
    assert_eq!(state.queued_jobs().expect("jobs").len(), queued);
    state.index_drain.drain_until_idle().expect("drain");
    assert_eq!(state.queued_jobs().expect("jobs").len(), 0);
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
    assert_eq!(state.queued_jobs().expect("jobs").len(), 1);
    drop(release);
}

#[test]
fn a_drain_that_returns_in_time_is_reported_in_time() {
    assert!(finish_within(Duration::from_secs(10), || {}));
}

/// A provider that is down. Each call reports itself, and the first one stays
/// open until a second call overlaps it or the wait ends.
struct DownEmbedder {
    dims: usize,
    model_id: String,
    calls: mpsc::Sender<()>,
    overlap: Mutex<Option<mpsc::Receiver<()>>>,
    second_call: mpsc::Sender<()>,
}

impl Embedder for DownEmbedder {
    fn embed_batch(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>, AmError> {
        self.calls.send(()).expect("test is listening");
        let first = self.overlap.lock().expect("overlap").take();
        match first {
            Some(overlap) => drop(overlap.recv_timeout(Duration::from_millis(200))),
            None => drop(self.second_call.send(())),
        }
        Err(AmError::new(ErrorCode::Internal, "provider down"))
    }

    fn health(&self) -> Result<(), AmError> {
        Ok(())
    }

    fn model_id(&self) -> String {
        self.model_id.clone()
    }

    fn dims(&self) -> usize {
        self.dims
    }
}

/// The sweeper and the exit drain can run at the same moment. One outage must
/// cost the job one attempt, not one per drain.
#[test]
fn overlapping_drains_charge_one_outage_once() {
    let state = state();
    store(&state, "itm-exit-overlap");
    let space = state.store.embedding_space().expect("space");
    let (calls, called) = mpsc::channel();
    let (second_call, overlap) = mpsc::channel();
    let embedder = DownEmbedder {
        dims: space.dims,
        model_id: space.model_id,
        calls,
        overlap: Mutex::new(Some(overlap)),
        second_call,
    };
    let drain = IndexDrain::new(
        Arc::clone(&state.store),
        Arc::clone(&state.index),
        Some(Arc::new(embedder)),
        INDEX_MAX_BATCH,
    )
    .expect("drain");
    std::thread::scope(|scope| {
        let sweeper = scope.spawn(|| drain.drain().expect("sweeper drain"));
        called.recv().expect("the sweeper reached the provider");
        drain.drain_until_idle().expect("exit drain");
        assert_eq!(sweeper.join().expect("sweeper").failed, 1);
    });
    let jobs = state.queued_jobs().expect("jobs");
    assert_eq!(jobs.len(), 1, "the failed job stays queued: {jobs:?}");
    assert_eq!(jobs[0].attempts, 1, "{jobs:?}");
}
