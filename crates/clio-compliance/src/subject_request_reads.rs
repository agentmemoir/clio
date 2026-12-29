// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the reads an operator screen needs over the
//! subject requests and erasures of one bank.
//!
//! ## Owns
//! - `report`: the status of one request with its copies, legal bases, and times
//! - `list_requests`, `list_erasures`, `list_subjects`, and `list_subject_banks`:
//!   the paged reads, each behind the privileged actor gate
//! - The rows those reads answer with
//!
//! ## Does not own
//! - The status fold itself (`subject_request_report.rs`)
//! - The request verbs that change a request (`subject_request_service.rs`)
//! - The bank grant of the caller, which the binding resolves
//! - The SQL behind each read (`clio-store`)
//!
//! ## Boundary
//!
//! Changes to what these reads answer should normally require changes here.
//! Changes to how a request moves, or to what an erasure writes, should not.
//!
//! Keep this module focused on reads; nothing here writes request state.

use crate::local_review::authorize;
use crate::subject_request::{
    RequestKind, RequestScope, RequestState, SubjectRequestRecord, VerificationResult,
};
use crate::subject_request_report::{RequestStatusReport, report_of};
use crate::subject_request_service::{SubjectRequestEnv, scoped};
use crate::subject_request_store_wiring::row_to_record;
use clio_store::{
    BankScopeStore, ComplianceStore, CopyInventoryRow, DurableRequestStore, SubjectItemCount,
    SyncStore,
};
use clio_types::{AmError, OpContext};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// One copy record of a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestCopy {
    /// The stable copy id.
    pub copy_id: String,
    /// The custody class of the copy.
    pub custody: String,
    /// The owner of the copy.
    pub owner: String,
    /// The action still required for this copy.
    pub required_action: String,
    /// The current copy state.
    pub state: String,
    /// Why the copy has no result yet, when it is an open gap.
    pub exception_reason: Option<String>,
    /// The last update time, UTC.
    pub updated_at: String,
}

impl From<CopyInventoryRow> for RequestCopy {
    fn from(row: CopyInventoryRow) -> Self {
        Self {
            copy_id: row.copy_id,
            custody: row.custody,
            owner: row.owner,
            required_action: row.required_action,
            state: row.state,
            exception_reason: row.exception_reason,
            updated_at: row.updated_at,
        }
    }
}

/// The status of one request with the facts only a status read carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestDetail {
    /// The separated status every request verb reports.
    #[serde(flatten)]
    pub report: RequestStatusReport,
    /// The copy records of the request, by copy id.
    pub copies: Vec<RequestCopy>,
    /// The distinct legal bases of the erasure records the request left in the
    /// bank; empty when it erased nothing there.
    pub legal_bases: BTreeSet<String>,
    /// When the request was opened, UTC; `None` when the row predates this fact.
    pub opened_at: Option<String>,
    /// When the request finished, UTC; `None` until then.
    pub finished_at: Option<String>,
}

/// One stored request in the bank-wide list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestSummary {
    /// The durable request id.
    pub request_id: String,
    /// The kind of work the request covers.
    pub kind: RequestKind,
    /// The immutable scope the id is bound to.
    pub scope: RequestScope,
    /// The current request state.
    pub state: RequestState,
    /// The operator's identity-verification decision, once recorded.
    pub verification: Option<VerificationResult>,
    /// The operator-supplied deadline, once recorded.
    pub deadline: Option<String>,
    /// When the request was opened, UTC; `None` when the row predates this fact.
    pub opened_at: Option<String>,
    /// When the request finished, UTC; `None` until then.
    pub finished_at: Option<String>,
}

impl From<SubjectRequestRecord> for RequestSummary {
    fn from(record: SubjectRequestRecord) -> Self {
        Self {
            request_id: record.request_id,
            kind: record.kind,
            scope: record.scope,
            state: record.state,
            verification: record.verification,
            deadline: record.deadline,
            opened_at: record.opened_at,
            finished_at: record.finished_at,
        }
    }
}

/// One past erasure of the bank, folded from its content-free records. It names
/// the data subject only by the one-way hash those records hold, and no item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErasureSummary {
    /// The request id that authorized the erasure.
    pub request_id: String,
    /// The one-way hash of the data-subject id.
    pub subject_hash: String,
    /// The legal basis recorded for the erasure.
    pub legal_basis: String,
    /// The deletion reason code.
    pub reason_code: String,
    /// The last time a record of this erasure was written, UTC.
    pub erased_at: String,
    /// How many items were erased.
    pub item_count: usize,
    /// The distinct semantic categories of the erased items.
    pub categories: BTreeSet<String>,
}

/// One page of `all`, with the number of rows before paging.
fn page<T>(all: Vec<T>, limit: usize, offset: usize) -> (Vec<T>, usize) {
    let total = all.len();
    (all.into_iter().skip(offset).take(limit).collect(), total)
}

/// Report one stored request of the caller's bank, with its copy records and the
/// legal bases of its erasure records.
///
/// # Errors
/// An unknown request, a request of another bank, or storage failures.
pub fn report(
    env: &SubjectRequestEnv<'_>,
    erasures: &dyn ComplianceStore,
    ctx: &OpContext,
    request_id: &str,
) -> Result<RequestDetail, AmError> {
    let record = scoped(env, ctx, request_id, "subject_request_status")?;
    let mut copies: Vec<RequestCopy> = env
        .copies
        .load_all()?
        .into_iter()
        .filter(|row| row.request_id == request_id)
        .map(RequestCopy::from)
        .collect();
    copies.sort_by(|a, b| a.copy_id.cmp(&b.copy_id));
    let legal_bases = erasures
        .read_tombstones(ctx.bank.as_str(), request_id)?
        .into_iter()
        .map(|row| row.legal_basis)
        .collect();
    Ok(RequestDetail {
        report: report_of(env, &record)?,
        copies,
        legal_bases,
        opened_at: record.opened_at,
        finished_at: record.finished_at,
    })
}

/// One page of the stored requests of the caller's bank, by request id.
///
/// A row that does not decode names no bank it can be trusted to belong to, so
/// it is left out and fails no other row.
///
/// # Errors
/// A non-privileged actor, or storage failures.
pub fn list_requests(
    durable: &dyn DurableRequestStore,
    ctx: &OpContext,
    limit: usize,
    offset: usize,
) -> Result<(Vec<RequestSummary>, usize), AmError> {
    authorize(ctx.actor)?;
    let mut requests: Vec<RequestSummary> = durable
        .load_all()?
        .iter()
        .filter_map(|row| row_to_record(row).ok())
        .filter(|record| {
            let (RequestScope::Bank { bank_id } | RequestScope::Subject { bank_id, .. }) =
                &record.scope;
            bank_id == ctx.bank.as_str()
        })
        .map(RequestSummary::from)
        .collect();
    requests.sort_by(|a, b| a.request_id.cmp(&b.request_id));
    Ok(page(requests, limit, offset))
}

/// One page of the past erasures of the caller's bank, newest first.
///
/// # Errors
/// A non-privileged actor, or storage failures.
pub fn list_erasures(
    store: &dyn ComplianceStore,
    ctx: &OpContext,
    limit: usize,
    offset: usize,
) -> Result<(Vec<ErasureSummary>, usize), AmError> {
    authorize(ctx.actor)?;
    let mut folded = BTreeMap::new();
    for row in store.list_tombstones(ctx.bank.as_str())? {
        let key = (
            row.request_id.clone(),
            row.subject_hash.clone(),
            row.legal_basis.clone(),
            row.reason_code.clone(),
        );
        let erasure = folded.entry(key).or_insert_with(|| ErasureSummary {
            request_id: row.request_id,
            subject_hash: row.subject_hash,
            legal_basis: row.legal_basis,
            reason_code: row.reason_code,
            erased_at: String::new(),
            item_count: 0,
            categories: BTreeSet::new(),
        });
        erasure.erased_at = std::mem::take(&mut erasure.erased_at).max(row.deleted_at);
        // A subject-level row names no item.
        erasure.item_count += usize::from(row.item_id_hash.is_some());
        erasure.categories.extend(row.category);
    }
    let mut erasures: Vec<ErasureSummary> = folded.into_values().collect();
    // The sort is stable, so equal times keep the order of the fold's key.
    erasures.sort_by(|a, b| b.erased_at.cmp(&a.erased_at));
    Ok(page(erasures, limit, offset))
}

/// One page of the data subjects that hold items in the caller's bank.
///
/// # Errors
/// A non-privileged actor, or storage failures.
pub fn list_subjects(
    store: &dyn BankScopeStore,
    ctx: &OpContext,
    limit: usize,
    offset: usize,
) -> Result<(Vec<SubjectItemCount>, usize), AmError> {
    authorize(ctx.actor)?;
    store.subject_item_counts(ctx.bank.as_str(), limit, offset)
}

/// One page of the banks that hold `subject_id`, among those `granted` accepts.
///
/// A bank outside the grant is dropped before anything else is read about it, so
/// the answer is the same whether or not such a bank holds the subject. An
/// erasure leaves rows that name the subject and hold nothing, so an erased bank
/// is not listed, unless a sync copy under the shared key slot remains: the store
/// then names the bank a second time.
///
/// # Errors
/// A non-privileged actor, or storage or key-store failures.
pub fn list_subject_banks(
    store: &dyn BankScopeStore,
    markers: &dyn SyncStore,
    ctx: &OpContext,
    subject_id: &str,
    granted: &dyn Fn(&str) -> bool,
    limit: usize,
    offset: usize,
) -> Result<(Vec<String>, usize), AmError> {
    authorize(ctx.actor)?;
    let mut slots: BTreeMap<String, usize> = BTreeMap::new();
    for held in store.subject_bank_slots(subject_id)? {
        if granted(&held.bank_id) {
            *slots.entry(held.bank_id).or_default() += 1;
        }
    }
    let mut banks = Vec::with_capacity(slots.len());
    for (bank, slots) in slots {
        if slots > 1 || !markers.subject_is_shredded(&bank, subject_id)? {
            banks.push(bank);
        }
    }
    Ok(page(banks, limit, offset))
}

#[cfg(test)]
#[path = "subject_request_reads_tests.rs"]
mod subject_request_reads_tests;

#[cfg(test)]
#[path = "subject_request_reads_pg_tests.rs"]
mod subject_request_reads_pg_tests;
