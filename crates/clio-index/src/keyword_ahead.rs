// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for keeping keyword indexing ahead of the
//! embedding provider: a provider call that stays open does not delay the
//! keyword document of a queued item.
//!
//! ## Owns
//! - The provider call that writes queued keyword documents while it waits
//!
//! ## Does not own
//! - Job completion, retries, and the dense leg (`worker`)
//! - Lexical text assembly (`embed`) and keyword storage (`clio_store`)
//!
//! ## Boundary
//!
//! Changes to when a queued item becomes keyword searchable should normally
//! require changes here. Changes to job outcomes or retry policy should not.
//!
//! Keep this module focused on keyword documents written during a provider call.

use crate::embed::{Embedder, lexical_text};
use crate::rebuild::{Fetched, fetch_indexable_item, requeue_if_changed};
use crate::worker::IndexCoordinator;
use clio_types::AmError;
use std::collections::HashSet;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Longest a queued item waits for its keyword document during a provider call.
const KEYWORD_INTERVAL: Duration = Duration::from_millis(500);

/// What the keyword passes of one coordinator remember between provider calls.
#[derive(Debug, Default)]
pub(crate) struct KeywordAhead {
    /// When the next pass is due; `None` before the first provider call.
    due: Option<Instant>,
    /// Queued jobs already written, as `(bank, item, job version)`.
    written: HashSet<(String, String, String)>,
}

impl IndexCoordinator {
    /// Embed `texts` on a second thread and write queued keyword documents
    /// while the provider has not answered.
    pub(crate) fn embed_with_keywords_ahead(
        &self,
        embedder: &dyn Embedder,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, AmError> {
        std::thread::scope(|scope| {
            let (send, answer) = mpsc::channel();
            scope.spawn(move || send.send(embedder.embed_batch(texts)));
            loop {
                match answer.recv_timeout(self.write_keywords_if_due()) {
                    Err(RecvTimeoutError::Timeout) => {}
                    answered => return answered.expect("the embedding call panicked"),
                }
            }
        })
    }

    /// Run the keyword pass when it is due; returns the time to the next one.
    fn write_keywords_if_due(&self) -> Duration {
        let mut ahead = self.keywords.lock().expect("keyword state poisoned");
        let now = Instant::now();
        // Not at once: a provider that answers quickly needs no pass.
        let due = *ahead.due.get_or_insert(now + KEYWORD_INTERVAL);
        if let Some(left) = due.checked_duration_since(now) {
            return left;
        }
        self.write_queued_keywords(&mut ahead.written);
        ahead.due = Some(Instant::now() + KEYWORD_INTERVAL);
        KEYWORD_INTERVAL
    }

    /// Write the keyword document of every job that was never tried. A tried
    /// job got its document before its provider call.
    ///
    /// Best effort: a failure here writes nothing to the job row, and the job's
    /// own turn reports it.
    fn write_queued_keywords(&self, written: &mut HashSet<(String, String, String)>) {
        let Ok(jobs) = self.index.pending_index_jobs(usize::MAX / 2, None, 1) else {
            return;
        };
        let mut queued = HashSet::with_capacity(jobs.len());
        // Newest first, so a note just stored is not held behind a long backlog.
        for job in jobs.into_iter().rev() {
            let key = (job.bank_id, job.item_id, job.version);
            if written.contains(&key) || self.write_keywords(&key.0, &key.1).is_ok() {
                queued.insert(key);
            }
        }
        *written = queued;
    }

    fn write_keywords(&self, bank_id: &str, item_id: &str) -> Result<(), AmError> {
        let Fetched::Item(item) = fetch_indexable_item(&*self.store, bank_id, item_id)? else {
            return Ok(());
        };
        let Some(text) = lexical_text(&item) else {
            return Ok(());
        };
        self.index.put_lexical_doc(bank_id, item_id, &text)?;
        // Another process may have indexed an update since the read above.
        requeue_if_changed(&*self.store, &*self.index, &item)
    }
}

#[cfg(test)]
#[path = "keyword_ahead_tests.rs"]
mod keyword_ahead_tests;
