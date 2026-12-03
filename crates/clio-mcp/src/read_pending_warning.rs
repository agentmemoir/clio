// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `retrieve` warning that tells the caller
//! when the queried bank still has index jobs waiting.
//!
//! ## Owns
//! - `queue_warning`: the text of one entry in the reply's `warnings`
//! - `QUEUE_WARNING_PREFIX`: how a caller recognises that entry
//!
//! ## Does not own
//! - The retrieve binding (`read_retrieve`)
//! - The index queue and the read of its rows (`index_drain`)
//!
//! ## Boundary
//!
//! Changes to how `retrieve` reports a waiting queue should normally require
//! changes here. Changes to the drain should not.
//!
//! Keep this module focused on the pending-index warning.

use clio_store::IndexJob;
use clio_types::AmError;

/// How every queue warning starts. The text view of the command line keeps the
/// warnings that start with it on an empty page.
pub const QUEUE_WARNING_PREFIX: &str = "index queue";

/// The warning for `bank`, or `None` when none of `queued` belongs to it. A
/// queue that cannot be read is a warning too, so the read itself never fails here.
///
/// Read `queued` before the search: a job that finishes while the search runs may
/// still be missing from its hits.
pub(crate) fn queue_warning(bank: &str, queued: Result<Vec<IndexJob>, AmError>) -> Option<String> {
    match queued {
        Ok(jobs) => {
            let unfinished = jobs.iter().filter(|job| job.bank_id == bank).count();
            (unfinished > 0).then(|| {
                format!(
                    "{QUEUE_WARNING_PREFIX} holds unfinished jobs for this bank: {unfinished}; \
                     results may omit their items"
                )
            })
        }
        Err(error) => Some(format!(
            "{QUEUE_WARNING_PREFIX} could not be read ({}); results may omit queued items",
            error.code
        )),
    }
}

#[cfg(test)]
#[path = "read_pending_warning_tests.rs"]
mod read_pending_warning_tests;
