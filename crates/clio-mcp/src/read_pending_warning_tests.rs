// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the `retrieve` warning that reports
//! index jobs still queued for the queried bank.
//!
//! ## Owns
//! - The scenario tests for the queue warning: present while queued, during a
//!   drain and for a job out of attempts, gone after a drain, absent for
//!   another bank's queue, and present when the queue cannot be read
//!
//! ## Does not own
//! - The warning itself (`read_pending_warning`)
//! - The retrieve binding (`read_retrieve`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the pending-index warning.

use super::{QUEUE_WARNING_PREFIX, queue_warning};
use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use clio_index::{DEFAULT_MAX_ATTEMPTS, Embedder};
use clio_store::IndexStore;
use clio_types::{AmError, ErrorCode};
use serde_json::{Value, json};
use std::sync::Arc;

const BANK: &str = "pending-warning";

fn state() -> Arc<McpState> {
    let options = McpOpenOptions {
        default_bank: BANK.into(),
        ..McpOpenOptions::default()
    };
    McpState::open_with_effective(&options, &json!({})).expect("state")
}

/// Store one item in `bank`. No sweeper runs in these tests, so the job stays queued.
fn store(state: &McpState, bank: &str, id: &str) {
    let args = json!({
        "item": {
            "id": id,
            "subject_id": id,
            "gist": format!("pending gist {id}"),
            "snapshot": {"entity": format!("pending gist {id}"), "amount": 1, "date": "2024-01-01"}
        },
        "category": "persona",
        "epistemic_kind": "fact",
        "source_text": format!("pending gist {id} (1 note since 2024-01-01)."),
        "bank": bank,
        "actor": "agent"
    });
    let out: Value = dispatch(state, "store", &args);
    assert_eq!(out["ok"], json!(true), "{out}");
}

/// The queue warnings in a `retrieve` reply on `bank`. The explanation trace
/// must carry the same list as the reply.
fn queue_warnings(state: &McpState, bank: &str) -> Vec<String> {
    let out: Value = dispatch(
        state,
        "retrieve",
        &json!({"query": "pending gist", "bank": bank, "explain": true}),
    );
    assert_eq!(out["ok"], json!(true), "{out}");
    assert_eq!(out["warnings"], out["explanation"]["warnings"], "{out}");
    out["warnings"]
        .as_array()
        .expect("warnings list")
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| text.starts_with(QUEUE_WARNING_PREFIX))
        .map(str::to_owned)
        .collect()
}

#[test]
fn queued_jobs_for_the_bank_add_one_warning_that_names_the_count() {
    let state = state();
    store(&state, BANK, "itm-pending-a");
    store(&state, BANK, "itm-pending-b");
    let warnings = queue_warnings(&state, BANK);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("this bank: 2;"), "{warnings:?}");
}

#[test]
fn the_warning_is_gone_once_the_queue_drains() {
    let state = state();
    store(&state, BANK, "itm-pending-c");
    state.drain_index().expect("drain");
    assert_eq!(queue_warnings(&state, BANK), Vec::<String>::new());
}

#[test]
fn another_banks_queue_adds_no_warning() {
    let state = state();
    store(&state, "pending-other", "itm-pending-d");
    assert_eq!(queue_warnings(&state, BANK), Vec::<String>::new());
}

/// A query embedder that finishes one queued job while the search runs, as the
/// sweeper can.
struct FinishingEmbedder {
    index: Arc<dyn IndexStore>,
    dims: usize,
    model_id: String,
}

impl Embedder for FinishingEmbedder {
    fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, AmError> {
        let job = self
            .index
            .pending_index_job(BANK, "itm-pending-e", None, u32::MAX)?;
        job.map(|job| self.index.finish_index_job(&job))
            .transpose()?;
        Ok(vec![vec![1.0; self.dims]; texts.len()])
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

#[test]
fn a_job_that_finishes_during_the_search_is_still_reported() {
    let mut state = state();
    store(&state, BANK, "itm-pending-e");
    let space = state.store.embedding_space().expect("space");
    let embedder = FinishingEmbedder {
        index: Arc::clone(&state.index),
        dims: space.dims,
        model_id: space.model_id,
    };
    let runtime = Arc::get_mut(&mut state).expect("unique state");
    Arc::get_mut(&mut runtime.retriever)
        .expect("unique retriever")
        .set_embedder(Arc::new(embedder));
    assert_eq!(queue_warnings(&state, BANK).len(), 1);
    assert_eq!(queue_warnings(&state, BANK), Vec::<String>::new());
}

#[test]
fn a_job_out_of_attempts_is_still_reported() {
    let state = state();
    store(&state, BANK, "itm-pending-f");
    for _ in 0..DEFAULT_MAX_ATTEMPTS {
        let job = state
            .index
            .pending_index_job(BANK, "itm-pending-f", None, u32::MAX);
        state
            .index
            .fail_index_job(&job.expect("read").expect("job"), "provider down")
            .expect("fail");
    }
    state.drain_index().expect("drain");
    assert_eq!(queue_warnings(&state, BANK).len(), 1);
}

#[test]
fn a_queue_that_cannot_be_read_is_a_warning() {
    let error = AmError::new(ErrorCode::StorageBusy, "locked");
    let warning = queue_warning(BANK, Err(error)).expect("a warning");
    assert!(warning.starts_with(QUEUE_WARNING_PREFIX), "{warning}");
    assert!(warning.contains("storage_busy"), "{warning}");
}
