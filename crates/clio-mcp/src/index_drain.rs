// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the runtime index drain: the bounded outbox
//! sweep, its cadence bounds, and the PII-safe pipeline snapshot.
//!
//! ## Owns
//! - `IndexDrain`: a bounded `drain` entry plus `status` over one store backend
//! - `INDEX_MAX_BATCH` / `INDEX_SWEEP_INTERVAL` runtime cadence bounds
//! - The exit drain: `IndexDrain::drain_until_idle` and `McpState::drain_at_exit`
//! - `McpState::queued_jobs`: every unfinished outbox row, for reporting
//!
//! ## Does not own
//! - Outbox processing semantics (`clio_index::IndexCoordinator`)
//! - Provider resolution or MCP tool dispatch (see `ops_embedder` / `runtime`)
//!
//! ## Boundary
//!
//! Changes to runtime drain batching or cadence should normally require changes
//! here. Changes to outbox processing policy should not require changes here.
//!
//! Keep this module focused on the runtime drain wrapper.
//!
//! # Why the drain lives here
//!
//! The store writes the `index_pending` outbox transactionally, so the write
//! response never waits on embedding. This wrapper runs the existing
//! `IndexCoordinator` off the response path in bounded batches; a lexical-only
//! coordinator is used when no embedder is configured, so a no-provider install
//! still indexes lexically instead of leaving retrieval silently empty.

use crate::runtime::McpState;
use clio_index::{DEFAULT_MAX_ATTEMPTS, Embedder, IndexCoordinator, IndexStatus, ProcessReport};
use clio_store::{IndexJob, IndexStore, Store};
use clio_types::AmError;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

/// Max outbox jobs drained per tick (documented backpressure bound).
pub const INDEX_MAX_BATCH: usize = clio_index::DEFAULT_JOB_BATCH;
/// Periodic sweep cadence; a post-write nudge drains sooner than this.
pub const INDEX_SWEEP_INTERVAL: Duration = Duration::from_millis(500);
/// Longest the exit drain waits after stdin closes. The Python and TypeScript
/// MCP SDKs wait 2.0 s before they terminate a stdio server, so this stays below it.
const EXIT_DRAIN_LIMIT: Duration = Duration::from_millis(1500);

/// Bounded, testable drain over the durable index outbox.
pub struct IndexDrain {
    coordinator: IndexCoordinator,
    batch: usize,
    pass: Mutex<()>,
}

impl IndexDrain {
    /// Build a drain; `None` selects the lexical-only coordinator so a
    /// no-embedder install still writes lexical docs.
    ///
    /// # Errors
    /// Embedder dims mismatch against the active space, or storage failures.
    pub fn new(
        store: Arc<dyn Store>,
        index: Arc<dyn IndexStore>,
        embedder: Option<Arc<dyn Embedder>>,
        batch: usize,
    ) -> Result<Self, AmError> {
        let coordinator = match embedder {
            Some(embedder) => IndexCoordinator::new(store, index, embedder, DEFAULT_MAX_ATTEMPTS)?,
            None => IndexCoordinator::new_lexical_only(store, index, DEFAULT_MAX_ATTEMPTS)?,
        };
        Ok(Self {
            coordinator,
            batch: batch.max(1),
            pass: Mutex::new(()),
        })
    }

    /// `true` when a dense embedder is configured for this drain.
    #[must_use]
    pub fn dense_available(&self) -> bool {
        self.coordinator.dense_available()
    }

    /// Max jobs processed per `drain` call.
    #[must_use]
    pub fn batch_size(&self) -> usize {
        self.batch
    }

    /// Process one bounded batch of due jobs without blocking any response.
    ///
    /// One pass runs at a time. The sweeper and the exit drain would otherwise
    /// pick the same rows, embed them twice and charge one outage as two attempts.
    ///
    /// # Errors
    /// Queue read/write failures (per-job failures land on the job row).
    pub fn drain(&self) -> Result<ProcessReport, AmError> {
        let _pass = self.pass.lock().unwrap_or_else(PoisonError::into_inner);
        self.coordinator.process_pending(self.batch)
    }

    /// Process the pending job for one `(bank, item)`, if it is still queued.
    ///
    /// A one-shot write uses this so the item it just stored is searchable before
    /// the process exits, even when an older backlog fills the bounded batch drain.
    ///
    /// # Errors
    /// Queue read/write failures (per-job failures land on the job row).
    pub fn drain_item(&self, bank_id: &str, item_id: &str) -> Result<ProcessReport, AmError> {
        self.coordinator.process_item(bank_id, item_id)
    }

    /// PII-safe pipeline snapshot for the requested scope.
    ///
    /// # Errors
    /// Coverage query failures.
    pub fn status(&self, bank: Option<&str>) -> Result<IndexStatus, AmError> {
        self.coordinator.index_status(bank)
    }

    /// Drain batches until a pass completes no job, which also covers an empty
    /// queue. A failed job stays queued with backoff and is not counted.
    ///
    /// # Errors
    /// Queue read/write failures (per-job failures land on the job row).
    pub fn drain_until_idle(&self) -> Result<(), AmError> {
        while completed(&self.drain()?) > 0 {}
        Ok(())
    }
}

/// Jobs one pass completed. Each leaves its queue row; a failed job keeps it.
fn completed(report: &ProcessReport) -> u32 {
    report.applied + report.lexical_only + report.skipped + report.unreadable + report.erased
}

/// Run `drain` on a worker thread and wait at most `limit` for it to return.
/// Returns `true` when it returned in time. A drain still running keeps going
/// on its own thread and is not joined.
pub(crate) fn finish_within(limit: Duration, drain: impl FnOnce() + Send + 'static) -> bool {
    let (done, returned) = mpsc::channel();
    std::thread::spawn(move || {
        drain();
        let _ = done.send(());
    });
    returned.recv_timeout(limit).is_ok()
}

impl McpState {
    /// Every unfinished index job: waiting, in retry backoff, or out of attempts.
    ///
    /// Reads the queue alone, because the coverage counts also scan the items
    /// and both indexes.
    ///
    /// # Errors
    /// Queue read failures.
    pub(crate) fn queued_jobs(&self) -> Result<Vec<IndexJob>, AmError> {
        // Half of `usize::MAX` is the largest limit both SQL backends accept.
        self.index
            .pending_index_jobs(usize::MAX / 2, None, u32::MAX)
    }

    /// Drain queued index jobs after stdin closes, for at most the exit limit.
    ///
    /// Returns the number of unfinished jobs when the wait ends. A drain still
    /// running at the limit keeps its rows, and the next `retrieve` reports them.
    ///
    /// # Errors
    /// Queue read failures for the returned count.
    pub fn drain_at_exit(self: &Arc<Self>) -> Result<usize, AmError> {
        let state = Arc::clone(self);
        finish_within(EXIT_DRAIN_LIMIT, move || {
            if let Err(error) = state.index_drain.drain_until_idle() {
                clio_config::log::warn(
                    "index_drain_failed",
                    &[("error_code", error.code.as_str())],
                );
            }
        });
        Ok(self.queued_jobs()?.len())
    }
}

#[cfg(test)]
#[path = "index_drain_tests.rs"]
mod index_drain_tests;

#[cfg(test)]
#[path = "index_drain_exit_tests.rs"]
mod index_drain_exit_tests;

#[cfg(test)]
#[path = "index_drain_hardening_tests.rs"]
mod index_drain_hardening_tests;
