// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for closing the durable request of an erasure
//! that found nothing of its subject.
//!
//! ## Owns
//! - The outcome of the erasure action and the terminal state of the request
//! - The order of those two writes, and the repeat of the second one
//!
//! ## Does not own
//! - When an erasure finds nothing (`clio-store`)
//! - The run that calls this close, and every other outcome (`erasure_retry.rs`)
//! - The request states and their transitions (`subject_request_transition.rs`)
//!
//! ## Boundary
//!
//! Changes to how a not-found erasure closes its request should normally
//! require changes here. Changes to any other end of an erasure should not.
//!
//! Keep this module focused on the close of a not-found erasure.

use crate::erasure_retry::{erasure_action_id, find_action};
use crate::subject_request::{RequestCommand, RequestState, SubjectRequestLedger};
use crate::subject_request_store_wiring::{row_to_record, save_record_if_current};
use clio_store::{DurableRequestStore, LocalEventStore};
use clio_types::AmError;

/// The outcome text of an erasure action that found nothing. It is also the
/// durable mark that the request must be closed.
pub(crate) const OUTCOME_NOT_FOUND: &str = "nothing found, nothing erased";

/// Close the request of an erasure that found nothing.
///
/// The action is settled first. A settled action is never resumed, so from
/// that write on no run starts an erasure under this request id, also when the
/// second write fails.
///
/// # Errors
/// A storage failure, or a request that changed while it was saved. A retry of
/// the same request id then repeats what is left of the close.
pub(crate) fn close_not_found(
    durable: &dyn DurableRequestStore,
    events: &dyn LocalEventStore,
    request_id: &str,
) -> Result<(), AmError> {
    events.record_outcome(&erasure_action_id(request_id), true, OUTCOME_NOT_FOUND)?;
    refuse_not_found(durable, events, request_id)
}

/// Move the request to its refused state when its erasure action ended with
/// [`OUTCOME_NOT_FOUND`]. An action with another outcome, such as one that a
/// concurrent run completed, and a request that is not in progress stay as they
/// are. No erasure runs for a request in any other state.
///
/// # Errors
/// As [`close_not_found`].
pub(crate) fn refuse_not_found(
    durable: &dyn DurableRequestStore,
    events: &dyn LocalEventStore,
    request_id: &str,
) -> Result<(), AmError> {
    let found_nothing = find_action(events, &erasure_action_id(request_id))?
        .is_some_and(|event| event.result.as_deref() == Some(OUTCOME_NOT_FOUND));
    if !found_nothing {
        return Ok(());
    }
    let Some(row) = durable.load(request_id)? else {
        return Ok(());
    };
    let open = row_to_record(&row)?;
    if open.state != RequestState::InProgress {
        return Ok(());
    }
    let mut ledger = SubjectRequestLedger::load(vec![open.clone()]);
    let state = ledger.apply(
        request_id,
        &RequestCommand::Refuse {
            rationale: OUTCOME_NOT_FOUND.to_owned(),
        },
    )?;
    let mut closed = open.clone();
    closed.state = state;
    save_record_if_current(durable, Some(&open), &closed)?;
    Ok(())
}

#[cfg(test)]
#[path = "erasure_not_found_tests.rs"]
pub(crate) mod erasure_not_found_tests;
