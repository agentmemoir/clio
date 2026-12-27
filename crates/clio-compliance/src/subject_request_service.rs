// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module sequences the ledger, the durable request store, the event
//! store, the peer store, and the copy store into the request verbs a binding
//! calls, and re-exports the separated status report folded from one record.
//!
//! ## Owns
//! - `SubjectRequestEnv` and the request verbs `open`, `report`,
//!   `apply_command`, `complete_path`, `close`, `retry_erasure`, `peer_retry`, `record_copy`,
//!   `record_exception`, `review_events`, `peer_report`, `peer_disposition`,
//!   `derive_peer_enablement`
//! - `load_record` and `save_record`
//!
//! ## Does not own
//! - The separated status report and its fold (`subject_request_report.rs`)
//! - The cross-bank scope gate and the refused-attempt audit row it writes
//!   (`subject_request_scope_gate.rs`)
//! - The request state table, commands, and ledger contracts
//!   (`subject_request.rs`)
//! - The record vocabulary and the record/row mapping
//!   (`subject_request_frozen.rs`, `subject_request_store_wiring.rs`)
//! - The state-machine storage on disk (`clio-store`) and any binding over it
//!
//! ## Boundary
//!
//! Changes to how the request verbs are sequenced should normally require
//! changes here; changes to the report fold, the state machine, the durable row
//! contracts, or a binding should not.
//!
//! Keep this module focused on the thin request-verb sequencing.

use crate::erase::EraseArgs;
use crate::erasure_reconcile::{ErasureRetryEnv, reconcile_request_actions};
use crate::local_review::{LocalReviewPage, LocalReviewQuery, authorize, review_local_events};
use crate::subject_peer::{derived_peer_states, record_disposition, snapshot_peers};
use crate::subject_request::{
    PathOwner, PathSlot, PathState, PeerEnablement, PeerState, RegisterOutcome, RequestCommand,
    RequestKind, RequestScope, RequestState, SubjectRequestLedger, SubjectRequestRecord,
    VerificationResult,
};
use crate::subject_request_events::{ClosureBlock, accept_closure};
use crate::subject_request_report::{
    read_retry, record_report, report_of, report_retry, report_written,
};
use crate::subject_request_scope_gate::{require_open_bank, require_scope_bank};
use crate::subject_request_store_wiring::{
    closure_inputs, copy_row_closure_facts, erase_from_durable_store, peer_row_closure_facts,
    record_copy_disposition, record_retention_exception, row_to_record, save_record_if_current,
};
use clio_store::{
    CopyInventoryRow, CopyInventoryStore, DurableRequestStore, LocalEventStore,
    PeerActionDisposition, PeerActionStore, Store,
};
use clio_types::{AmError, ErrorCode, OpContext};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub use crate::subject_request_report::{
    PendingOperatorAction, RequestOutcome, RequestStatusReport, RetryReport, TechnicalCompletion,
};

/// The borrowed store handles one request verb sequences over.
pub struct SubjectRequestEnv<'a> {
    /// The durable request store the record is loaded from and saved to.
    pub durable: &'a dyn DurableRequestStore,
    /// The local event store the review read and the erasure intent use.
    pub events: &'a dyn LocalEventStore,
    /// The per-peer action store the peer snapshot and rows use.
    pub peers: &'a dyn PeerActionStore,
    /// The copy-inventory store the copy rows are read from.
    pub copies: &'a dyn CopyInventoryStore,
    /// The store handle the refused-attempt audit row is written through.
    pub audit: &'a dyn Store,
}

/// Open a request, or find the stored one that the same call opened, then report it.
///
/// The operator's verification decision and optional deadline are recorded on
/// a new request; a replayed id keeps its stored terms. A foreign-bank scope
/// refuses; a replay still in `Received` (an interrupted open) applies `Begin`.
// Ten inputs mirror the bound scope, peer set, and terms the caller holds.
#[allow(clippy::too_many_arguments)]
pub fn open(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    kind: RequestKind,
    scope: &RequestScope,
    enablement: PeerEnablement,
    peers: &[&str],
    peer_banks: &[&str],
    verification: Option<VerificationResult>,
    deadline: Option<String>,
) -> Result<RequestStatusReport, AmError> {
    require_open_bank(env.audit, env.durable, scope, request_id, ctx)?;
    // Only this request is read, so a row that cannot be decoded blocks no other.
    let stored = env.durable.load(request_id)?;
    let known = stored.as_ref().map(row_to_record).transpose()?;
    let mut ledger = SubjectRequestLedger::load(known.into_iter().collect());
    let outcome = ledger.register_with_terms(
        request_id,
        kind,
        scope,
        enablement,
        peers,
        peer_banks,
        verification,
        deadline,
    )?;
    if matches!(outcome, RegisterOutcome::Opened) {
        save_record(env, &ledger, request_id, None)?;
    }
    let mut record = load_record(env, request_id)?;
    snapshot_peers(env.peers, &record)?;
    if record.state == RequestState::Received {
        ledger = SubjectRequestLedger::load(vec![record.clone()]);
        ledger.apply(request_id, &RequestCommand::Begin)?;
        record = save_record(env, &ledger, request_id, Some(&record))?;
    }
    Ok(report_written(env, record))
}

/// Report the separated status of one stored request of the caller's bank.
pub fn report(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
) -> Result<RequestStatusReport, AmError> {
    let record = scoped(env, ctx, request_id, "subject_request_status")?;
    report_of(env, &record)
}

/// Apply one command to a request of the caller's bank, as a privileged actor.
pub fn apply_command(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    command: &RequestCommand,
) -> Result<RequestStatusReport, AmError> {
    authorize(ctx.actor)?;
    let expected = load_record(env, request_id)?;
    require_scope_bank(env.audit, &expected, ctx, "subject_request_apply_command")?;
    let mut ledger = SubjectRequestLedger::load(vec![expected.clone()]);
    ledger.apply(request_id, command)?;
    let written = save_record(env, &ledger, request_id, Some(&expected))?;
    Ok(report_written(env, written))
}

/// Record a privileged caller's verified completion of a product-controlled path.
pub fn complete_path(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    product_path: &str,
) -> Result<RequestStatusReport, AmError> {
    authorize(ctx.actor)?;
    if product_path.trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "a product path is required",
        ));
    }
    let expected = load_record(env, request_id)?;
    let mut record = expected.clone();
    require_scope_bank(env.audit, &record, ctx, "subject_request_path_complete")?;
    if matches!(
        record.state,
        RequestState::Final(_) | RequestState::Refused { .. }
    ) {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            "a terminal request cannot change paths",
        ));
    }
    if record
        .paths
        .get(product_path)
        .is_some_and(|slot| slot.owner != PathOwner::Clio)
    {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            "only a product-controlled path can be completed",
        ));
    }
    record.paths.insert(
        product_path.to_owned(),
        PathSlot {
            owner: PathOwner::Clio,
            state: PathState::Done,
        },
    );
    save_record_if_current(env.durable, Some(&expected), &record)?;
    Ok(report_written(env, record))
}

/// Close a request of the caller's bank, as a privileged actor: accept, finalize.
pub fn close(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    product_path: &str,
) -> Result<RequestStatusReport, AmError> {
    authorize(ctx.actor)?;
    let record = load_record(env, request_id)?;
    require_scope_bank(env.audit, &record, ctx, "subject_request_close")?;
    if record.paths.is_empty() {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            "request closure refused: no product path is recorded on this request",
        ));
    }
    let copy_rows = env.copies.load_all()?;
    let peer_rows = env.peers.load_for_request(request_id)?;
    let base = closure_inputs(&record, product_path);
    let copy_facts = copy_row_closure_facts(&record, &copy_rows, product_path)?;
    let peer_facts = peer_row_closure_facts(&record, &peer_rows, product_path);
    let mut inputs = copy_facts.inputs;
    inputs.open_copy_actions += peer_facts
        .inputs
        .open_copy_actions
        .saturating_sub(base.open_copy_actions);
    let outcome = accept_closure(&inputs).map_err(closure_refusal)?;
    let mut ledger = SubjectRequestLedger::load(vec![record.clone()]);
    ledger.apply(request_id, &RequestCommand::MarkTechnicalComplete)?;
    ledger.apply(request_id, &RequestCommand::AwaitOperator)?;
    ledger.apply(request_id, &RequestCommand::Finalize { outcome })?;
    let written = save_record(env, &ledger, request_id, Some(&record))?;
    Ok(report_written(env, written))
}

/// Retry a confirmed erasure and report the effect counts it moved.
///
/// `effects_before`/`effects_after` are committed erasure tombstones of
/// `live_banks` read around the retry; `action_id` names the action while it was pending.
/// A failure after a key is destroyed is a report with an `unfinished_reason`.
/// A status that cannot be read never stops the erasure: it is the
/// `report_unread_reason` of the report.
pub fn retry_erasure(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    args: &EraseArgs<'_>,
    live_banks: &[String],
) -> Result<RetryReport, AmError> {
    authorize(ctx.actor)?;
    let record = scoped(env, ctx, request_id, "subject_request_retry")?;
    let status = report_of(env, &record).unwrap_or_else(|_| record_report(&record));
    let before = read_retry(env, status, args, live_banks)?;
    let outcome = erase_from_durable_store(
        env.durable,
        env.events,
        env.peers,
        request_id,
        args,
        live_banks,
    )?;
    let after = load_record(env, request_id)
        .and_then(|record| report_of(env, &record))
        .and_then(|status| read_retry(env, status, args, live_banks));
    report_retry(before, outcome, after)
}

/// Reconcile the pending actions a restart left for this request, then report it.
pub fn peer_retry(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    retry: &ErasureRetryEnv<'_>,
) -> Result<RequestStatusReport, AmError> {
    authorize(ctx.actor)?;
    let record = scoped(env, ctx, request_id, "subject_request_peer_retry")?;
    reconcile_request_actions(env.durable, env.events, retry, &|_| None, request_id)?;
    Ok(report_written(env, record))
}

/// Record one copy disposition and report the request it names.
pub fn record_copy(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    row: &CopyInventoryRow,
) -> Result<RequestStatusReport, AmError> {
    authorize(ctx.actor)?;
    let record = scoped(env, ctx, &row.request_id, "subject_request_copy")?;
    record_copy_disposition(ctx, env.copies, row)?;
    Ok(report_written(env, record))
}

/// Record a request-level retention exception and report it.
pub fn record_exception(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    reason: &str,
) -> Result<RequestStatusReport, AmError> {
    authorize(ctx.actor)?;
    let mut record = scoped(env, ctx, request_id, "subject_request_exception")?;
    record_retention_exception(ctx, env.durable, request_id, reason)?;
    record.exception = Some(reason.to_owned());
    Ok(report_written(env, record))
}

/// Read one content-free page of the local events bound to one request.
pub fn review_events(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    limit: usize,
    cursor: Option<&str>,
) -> Result<LocalReviewPage, AmError> {
    authorize(ctx.actor)?;
    scoped(env, ctx, request_id, "subject_request_events")?;
    let query = LocalReviewQuery {
        limit,
        cursor: cursor.map(str::to_owned),
        request_id: Some(request_id.to_owned()),
    };
    review_local_events(ctx, env.events, &query)
}

/// The peer state slots derived from the durable rows of one request.
pub fn peer_report(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
) -> Result<BTreeMap<String, PeerState>, AmError> {
    let record = scoped(env, ctx, request_id, "subject_request_peer_status")?;
    let rows = env.peers.load_for_request(request_id)?;
    Ok(derived_peer_states(&record, &rows))
}

/// Record one peer disposition, as a privileged actor, and report the request.
pub fn peer_disposition(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    peer_id: &str,
    disposition: PeerActionDisposition,
    proof_ref: Option<&str>,
) -> Result<RequestStatusReport, AmError> {
    authorize(ctx.actor)?;
    let record = scoped(env, ctx, request_id, "subject_request_peer_disposition")?;
    record_disposition(env.peers, request_id, peer_id, disposition, proof_ref)?;
    Ok(report_written(env, record))
}

/// Derive the deployment's peer-enablement fact from its enabled records.
pub fn derive_peer_enablement(
    _effective: &Value,
    get: &dyn Fn(&str) -> Option<String>,
    single_host: bool,
) -> Result<(PeerEnablement, Vec<String>, BTreeSet<String>), AmError> {
    if single_host {
        return Ok((PeerEnablement::NotApplicable, Vec::new(), BTreeSet::new()));
    }
    let path =
        clio_config::auth_tokens::resolve_token_store_path_with(None, get).ok_or_else(|| {
            AmError::new(
                ErrorCode::ConfigCorrupt,
                "no credential store path could be resolved",
            )
        })?;
    let records = clio_config::auth_tokens::load_auth_tokens(&path)?;
    let mut labels = Vec::with_capacity(records.len());
    let mut banks = BTreeSet::new();
    for record in records {
        labels.push(record.label);
        banks.extend(record.banks);
    }
    if labels.is_empty() {
        return Ok((PeerEnablement::NotApplicable, labels, banks));
    }
    Ok((PeerEnablement::Required, labels, banks))
}

/// Load one record from the durable store, refusing when it is absent.
pub(crate) fn load_record(
    env: &SubjectRequestEnv<'_>,
    request_id: &str,
) -> Result<SubjectRequestRecord, AmError> {
    let row = env.durable.load(request_id)?.ok_or_else(|| {
        AmError::new(
            ErrorCode::NotFound,
            format!("no durable request {request_id}"),
        )
    })?;
    row_to_record(&row)
}

/// Load one record and refuse it unless it belongs to the caller's bank.
fn scoped(
    env: &SubjectRequestEnv<'_>,
    ctx: &OpContext,
    request_id: &str,
    operation: &str,
) -> Result<SubjectRequestRecord, AmError> {
    let record = load_record(env, request_id)?;
    require_scope_bank(env.audit, &record, ctx, operation)?;
    Ok(record)
}

/// Save the ledger's record of the request and return it.
fn save_record(
    env: &SubjectRequestEnv<'_>,
    ledger: &SubjectRequestLedger,
    request_id: &str,
    expected: Option<&SubjectRequestRecord>,
) -> Result<SubjectRequestRecord, AmError> {
    let record = ledger
        .record(request_id)
        .ok_or_else(|| AmError::new(ErrorCode::NotFound, format!("no request {request_id}")))?;
    save_record_if_current(env.durable, expected, record)?;
    Ok(record.clone())
}

fn closure_refusal(block: ClosureBlock) -> AmError {
    AmError::new(
        ErrorCode::Forbidden,
        format!("request closure refused: {block:?}"),
    )
}

#[cfg(test)]
#[path = "subject_request_service_tests.rs"]
mod subject_request_service_tests;

#[cfg(test)]
#[path = "subject_request_service_pg_tests.rs"]
mod subject_request_service_pg_tests;

#[cfg(test)]
#[path = "subject_request_service_lost_session_pg_tests.rs"]
mod subject_request_service_lost_session_pg_tests;

#[cfg(test)]
#[path = "subject_request_service_facade_tests.rs"]
mod subject_request_service_facade_tests;

#[cfg(test)]
#[path = "subject_request_service_path_tests.rs"]
mod subject_request_service_path_tests;

#[cfg(test)]
#[path = "subject_request_scope_verbs_tests.rs"]
mod subject_request_scope_verbs_tests;
