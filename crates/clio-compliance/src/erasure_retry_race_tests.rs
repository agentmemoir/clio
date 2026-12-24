// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the writes that race one confirmed erasure:
//! another caller that records the intent first, and a peer slot that appears
//! while the effect runs.
//!
//! ## Owns
//! - The racing telemetry sink and the racing intent writer
//! - The two race assertions over the durable SQLite store
//!
//! ## Does not own
//! - The retry contract (`erasure_retry.rs`)
//! - The shared fixtures (`erasure_retry_tests.rs`,
//!   `subject_request_store_wiring_tests.rs`)
//! - The Postgres twin (`erasure_retry_race_pg_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when an erasure refuses a concurrent winner or completes
//! over a peer slot that was recorded during its effect.
//!
//! Test-only. Never compiled into production builds.

use super::super::subject_request_store_wiring_tests::{
    open_sqlite, persist, started_record, wiring_item,
};
use super::{Attempt, action_id, action_rows, live_set, persisted};
use crate::erase::{EraseEvent, EraseSink, EraseVecSink};
use crate::erasure_retry::{OUTCOME_COMPLETED, erase_confirmed_request};
use crate::subject_peer::{begin_denial, mark_acknowledged};
use crate::subject_request::PeerState;
use crate::subject_request_store_wiring::record_to_row;
use crate::test_unique::unique;
use clio_store::{
    DurableRequestRow, DurableRequestStore, LocalEventIntent, LocalEventState, LocalEventStore,
    LocalEventView, Store,
};
use clio_types::{AmError, ErrorCode};

/// A telemetry sink that lands a concurrent bank write before the settle.
struct RacingSink<'a> {
    durable: &'a dyn DurableRequestStore,
    row: DurableRequestRow,
}

impl std::fmt::Debug for RacingSink<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RacingSink")
    }
}

impl EraseSink for RacingSink<'_> {
    fn emit(&self, _event: EraseEvent) {
        self.durable.save(&self.row).expect("the peer write lands");
    }
}

/// A writer that loses the intent race: the row lands, then the write fails as a duplicate.
struct RacingIntent<'a> {
    inner: &'a dyn LocalEventStore,
}

impl LocalEventStore for RacingIntent<'_> {
    fn record_intent(&self, intent: &LocalEventIntent<'_>) -> Result<(), AmError> {
        self.inner.record_intent(intent)?;
        Err(AmError::new(
            ErrorCode::InvalidArgument,
            "injected duplicate intent",
        ))
    }

    fn record_outcome(&self, action_id: &str, denied: bool, result: &str) -> Result<(), AmError> {
        self.inner.record_outcome(action_id, denied, result)
    }

    fn pending_actions(&self) -> Result<Vec<String>, AmError> {
        self.inner.pending_actions()
    }

    fn list_events(&self) -> Result<Vec<LocalEventView>, AmError> {
        self.inner.list_events()
    }

    fn prune_completed_before(&self, cutoff: &str) -> Result<usize, AmError> {
        self.inner.prune_completed_before(cutoff)
    }
}

/// A concurrent caller that wins the intent write is resumed, not refused.
#[test]
fn a_racing_intent_write_resumes_instead_of_refusing() {
    let (attempt, store) = persisted();
    store
        .create_memory_item(&wiring_item(&attempt.bank, &attempt.subject), "tester")
        .expect("seed the subject item");
    let ctx = attempt.ctx();
    let sink = EraseVecSink::default();
    let args = attempt.args(&store, &ctx, &sink);
    let live = live_set(&attempt, &store);
    let outcome = erase_confirmed_request(
        &store,
        &RacingIntent { inner: &store },
        &store,
        &attempt.request_id,
        &args,
        &live,
    )
    .expect("the raced intent resumes the flow");
    assert_eq!(outcome.status, "COMPLETED");
    let rows = action_rows(&store, &action_id(&attempt));
    assert_eq!(rows.len(), 1, "one event row for the action");
    assert_eq!(rows[0].state, LocalEventState::Allowed);
    assert_eq!(rows[0].result.as_deref(), Some(OUTCOME_COMPLETED));
}

/// A peer slot recorded mid-effect keeps the event pending as PROCESSING, even
/// though the peers confirmed before it already carry durable evidence: the
/// gate re-reads the record's slots, so the new slot alone keeps completion
/// open.
#[test]
fn a_peer_recorded_before_the_settle_keeps_completion_pending() {
    let attempt = Attempt::new();
    let peer_bank = unique("peer-bank");
    let mut started = started_record(&attempt.request_id, &attempt.scope);
    started
        .peers
        .insert(peer_bank.clone(), PeerState::Acknowledged);
    started.peer_banks.insert(peer_bank.clone());
    {
        let store = open_sqlite(&attempt.store_path());
        persist(&store, &started);
        store
            .create_memory_item(&wiring_item(&attempt.bank, &attempt.subject), "tester")
            .expect("seed the subject item");
        // The confirmed peer's own durable acknowledgement, so it settles by
        // evidence rather than by a missing row; only the mid-effect slot is
        // left without one.
        begin_denial(&store, &attempt.request_id, &peer_bank).expect("the peer row begins");
        mark_acknowledged(&store, &attempt.request_id, &peer_bank, "deletion-9")
            .expect("the peer acknowledges");
    }
    let store = open_sqlite(&attempt.store_path());
    let mut joined = started.clone();
    joined
        .peers
        .insert(unique("joined-bank"), PeerState::Pending);
    let sink = RacingSink {
        durable: &store,
        row: record_to_row(&joined),
    };
    let ctx = attempt.ctx();
    let args = attempt.args(&store, &ctx, &sink);
    let live = vec![attempt.bank.clone(), peer_bank];
    let outcome =
        erase_confirmed_request(&store, &store, &store, &attempt.request_id, &args, &live)
            .expect("the effect completes");
    assert_eq!(
        outcome.status, "PROCESSING",
        "a pending peer slot keeps completion pending"
    );
    assert_eq!(
        store.pending_actions().expect("pending"),
        vec![action_id(&attempt)],
        "the event stays pending"
    );
    let rows = action_rows(&store, &action_id(&attempt));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, LocalEventState::Pending);
    assert!(rows[0].result.is_none(), "no outcome is written");
}
