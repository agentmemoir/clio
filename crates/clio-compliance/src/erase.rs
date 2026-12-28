// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the verified compliance erasure workflow
//! (`erase_request`): authorization, confirmation gating, DEK
//! destruction, derived-structure propagation, and the audit outcome.
//!
//! ## Owns
//! - `erase_request` argument validation and the harness authorisation gate
//! - The confirm gate (unconfirmed calls never mutate)
//! - Orchestrating the store crypto-shred transaction and `MemTree` propagation
//! - Recording the durable denial in the owner-only erasure journal strictly
//!   before the store can destroy the subject key
//! - Holding the journal's placement lock across the denial and the key
//!   destruction, so a restore placement cannot interleave between them
//! - Content-free erasure telemetry, carrying the presenting credential's label
//!   when a credential presented the request
//!
//! ## Does not own
//! - The persistence transaction itself (`clio-store::ComplianceStore`)
//! - Dirty-path refresh algorithm (`clio-write::MemTreeMaint`)
//! - The journal's model, checks, or owner-only file mechanics
//!   (`erasure_journal`, `erasure_journal_file`)
//! - MCP argument decoding and schema publication (`clio-mcp`)
//!
//! ## Boundary
//!
//! Changes to the erasure workflow or its outcome shape should normally require
//! changes here. Changes to backend SQL or `MemTree` refresh should not.
//!
//! Keep this module focused on the compliance erasure workflow.

use crate::erase_slots::erase_covered;
use clio_store::{ComplianceStore, DeniedSlot, SubjectEraseSpec, sha256_hex};
use clio_types::{Actor, AmError, ErrorCode, OpContext};
use clio_write::MemTreeMaint;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Default machine reason code recorded on every compliance tombstone.
pub const DEFAULT_REASON_CODE: &str = "COMPLIANCE_CRYPTO_SHRED";

/// Inputs for the in-process `erase_request` tool.
pub struct EraseArgs<'a> {
    /// Compliance persistence boundary.
    pub store: &'a dyn ComplianceStore,
    /// Owner-only erasure-journal path: the durable denial of the subject key
    /// is recorded here before any key loss. Never a path a restore replaces.
    pub journal_path: &'a Path,
    /// Live `MemTree` engine for derived-summary propagation (optional).
    pub maint: Option<&'a Arc<MemTreeMaint>>,
    /// Bank / actor context (actor must be privileged).
    pub ctx: &'a OpContext,
    /// Data-subject id whose DEK is destroyed.
    pub subject_id: &'a str,
    /// Legal basis for the request.
    pub legal_basis: &'a str,
    /// Caller compliance tracking id.
    pub request_id: &'a str,
    /// Optional machine reason code (defaults to [`DEFAULT_REASON_CODE`]).
    pub reason_code: Option<&'a str>,
    /// `true` performs the erasure; `false` is rejected (no dry-run path).
    pub confirm: bool,
    /// Whether an erasure whose subject owns nothing in the bank takes the persona
    /// rows and attribute values of the bank. They name no subject. An erasure whose
    /// subject owns something there takes them without it.
    pub allow_unknown_subject: bool,
    /// Deployment salt for the one-way tombstone hashes. It must be at least
    /// 32 bytes, as the deployment salt resolver returns it.
    pub salt: &'a [u8],
    /// Erasure timestamp (UTC text).
    pub timestamp: &'a str,
    /// Content-free telemetry sink.
    pub sink: &'a dyn EraseSink,
}

/// Content-free erasure telemetry (never carries plaintext subject or item ids).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EraseEvent {
    /// Always `compliance_erase`.
    pub operation: String,
    /// Bank isolation key.
    pub bank: String,
    /// Privileged actor that authorized the erasure.
    pub actor: String,
    /// Label of the credential that presented the erasure; absent when no
    /// credential did. Never a secret and never a digest of one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
    /// Erasure timestamp.
    pub timestamp: String,
    /// Caller request id.
    pub request_id: String,
    /// One-way subject hash.
    pub subject_hash: String,
    /// Number of items erased.
    pub item_count: usize,
    /// Machine reason code.
    pub reason_code: String,
    /// Legal basis.
    pub legal_basis: String,
}

/// Sink for erasure telemetry.
pub trait EraseSink: std::fmt::Debug {
    /// Record one event.
    fn emit(&self, event: EraseEvent);
}

/// The credential label an event carries, or `None` on an unbound transport.
///
/// Recorded as the label was resolved, so an event names the credential and
/// derives nothing from its secret.
fn principal_label(ctx: &OpContext) -> Option<String> {
    ctx.principal().map(|label| label.as_str().to_owned())
}

#[cfg(test)]
#[path = "erase_tests.rs"]
pub(crate) mod erase_tests;

#[cfg(test)]
#[path = "erase_failure_tests.rs"]
mod erase_failure_tests;

#[cfg(test)]
#[path = "erase_lost_session_pg_tests.rs"]
pub(crate) mod erase_lost_session_pg_tests;

/// In-memory sink for tests.
#[derive(Debug, Default)]
pub struct EraseVecSink {
    events: Mutex<Vec<EraseEvent>>,
}

impl EraseVecSink {
    /// Snapshot of recorded events.
    #[must_use]
    pub fn events(&self) -> Vec<EraseEvent> {
        self.events.lock().expect("erase sink poisoned").clone()
    }
}

impl EraseSink for EraseVecSink {
    fn emit(&self, event: EraseEvent) {
        self.events.lock().expect("erase sink poisoned").push(event);
    }
}

/// Structured erasure status response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EraseOutcome {
    /// `COMPLETED` (all derived structures purged) or `PROCESSING` (key
    /// destroyed but propagation must be retried).
    pub status: String,
    /// Caller request id.
    pub request_id: String,
    /// One-way subject hash.
    pub subject_hash: String,
    /// Erasure timestamp.
    pub shredded_at: String,
    /// Number of erased items.
    pub item_count: usize,
    /// Tombstone rows written.
    pub tombstones_written: usize,
    /// Dense vector rows purged.
    pub vectors_purged: usize,
    /// Association edges purged.
    pub assoc_edges_purged: usize,
    /// Derived `MemTree` nodes refreshed after detaching erased leaves.
    pub memtree_nodes_refreshed: usize,
    /// SPO triple rows deleted, with the sync-journal and dead-letter payload
    /// copies of the same triples. A triple row keeps its plaintext
    /// `subject` + `predicate` identity key after the DEK is destroyed, so the
    /// erasure is only complete once the row is gone.
    pub triples_purged: usize,
    /// Derived hub-distilled items purged because they referenced erased data.
    pub derived_items_purged: usize,
    /// Persona rows deleted and persona sync copies blanked by this erasure
    /// (persona content is bank-scoped; 0 when unknown during `PROCESSING`).
    pub persona_context_rows_purged: usize,
    /// The error that stopped a `PROCESSING` run after a key was destroyed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unfinished_reason: Option<String>,
    /// The code of `unfinished_reason`. It is not serialized.
    #[serde(skip)]
    pub unfinished_code: Option<ErrorCode>,
    /// The covered banks whose key this run destroyed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub erased_banks: Vec<String>,
    /// Why the persona rows and attribute values of the bank were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_values_kept: Option<String>,
}

impl EraseOutcome {
    /// This outcome as unfinished work that `err` stopped.
    pub(crate) fn stopped_by(self, err: &AmError) -> Self {
        Self {
            status: "PROCESSING".into(),
            unfinished_reason: Some(err.to_string()),
            unfinished_code: Some(err.code),
            ..self
        }
    }
}

/// In-process `erase_request(subject_id, legal_basis, request_id, confirm)`.
///
/// AUTHORISATION: only `harness` or `system` actors may run this; agent/user
/// callers get [`ErrorCode::Forbidden`]. Confirmation is mandatory: without
/// `confirm=true` the call is rejected with zero writes and no key destruction.
///
/// The store commits the derived-structure purge and the shred marker before it
/// destroys the DEK, so a crash in that window leaves the subject closed for
/// later writes with its key still live, never a destroyed key and no marker.
/// A store failure after the destroy reports `status: PROCESSING` instead of a
/// false `COMPLETED`. The denial is durably recorded in the owner-only journal
/// strictly before the store can destroy the key: a failed journal write aborts
/// with no store effect and no key loss. The denial and the key destruction run
/// under the journal's exclusive placement lock, so a restore placement cannot
/// interleave between them.
///
/// The call covers the bank of `args.ctx`: it erases the key slot that bank uses,
/// and every slot of the subject when no other bank holds it. It has no confirmed
/// bank set, so it erases a shared slot for every bank on it.
///
/// # Errors
/// Validation, authorisation, confirmation, journal, DEK, or storage failures.
pub fn erase_request(args: &EraseArgs<'_>) -> Result<EraseOutcome, AmError> {
    erase_covered(args, &[args.ctx.bank.as_str().to_owned()], None)
}

/// Durably deny one key slot of the subject for `banks`: the slot of `bank`, or the
/// shared one. `text_mark` is denied like the subject id, so the restore check finds
/// an archived sync copy whose recorded owner holds only that mark.
///
/// # Errors
/// A journal failure.
pub(crate) fn deny(
    args: &EraseArgs<'_>,
    text_mark: Option<&str>,
    bank: Option<&str>,
    banks: &[String],
) -> Result<(), AmError> {
    for name in text_mark.into_iter().chain([args.subject_id]) {
        let hash = sha256_hex(args.salt, name);
        crate::erasure_journal::record_denial(args.journal_path, &hash, bank, banks)?;
    }
    Ok(())
}

/// Record the denial of one key slot, then erase it as the bank of `args` uses
/// it. The caller has checked `args` and the bank name, and holds the journal's
/// placement lock.
///
/// The caller has asked [`ComplianceStore::check_erasure`] and
/// [`ComplianceStore::check_found`] about the slot. The
/// denial names the bank for a slot of that bank alone, and no bank for the
/// shared slot ([`deny`]). `banks` are the covered banks on the slot: the denial lists them,
/// and the derived structures of each are refreshed. The store refuses the
/// erasure when a bank outside `confirmed` is on the slot by then.
///
/// # Errors
/// A journal, DEK, or storage failure.
pub(crate) fn erase_slot(
    args: &EraseArgs<'_>,
    slot: DeniedSlot<'_>,
    text_mark: Option<&str>,
    banks: &[String],
    confirmed: Option<&[String]>,
) -> Result<EraseOutcome, AmError> {
    let bank = args.ctx.bank.as_str();
    let denied_bank = (slot.slot != args.subject_id).then_some(bank);
    let reason_code = args.reason_code.unwrap_or(DEFAULT_REASON_CODE);
    let spec = SubjectEraseSpec {
        bank_id: bank,
        subject_id: args.subject_id,
        request_id: args.request_id,
        legal_basis: args.legal_basis,
        reason_code,
        deleted_at: args.timestamp,
        salt: args.salt,
        slot: Some(slot),
        banks: confirmed,
    };
    // Denial precedes key loss: the journal write fsyncs the file and its
    // directory, and a failure here aborts before `erase_subject` runs.
    crate::bank_value_denial::deny_bank_values(args, slot.value_banks)?;
    deny(args, text_mark, denied_bank, banks)?;
    let subject_hash = sha256_hex(args.salt, args.subject_id);
    let mut key_destroyed = false;
    match args
        .store
        .erase_subject_noting_key(&spec, &mut key_destroyed)
    {
        Ok(outcome) => {
            let refreshed = propagate(args.maint, banks, &outcome.item_ids);
            args.sink.emit(EraseEvent {
                operation: "compliance_erase".into(),
                bank: spec.bank_id.into(),
                actor: args.ctx.actor.as_str().into(),
                principal: principal_label(args.ctx),
                timestamp: args.timestamp.into(),
                request_id: spec.request_id.into(),
                subject_hash: outcome.subject_hash.clone(),
                item_count: outcome.item_ids.len(),
                reason_code: reason_code.into(),
                legal_basis: spec.legal_basis.into(),
            });
            Ok(EraseOutcome {
                status: "COMPLETED".into(),
                request_id: spec.request_id.into(),
                subject_hash: outcome.subject_hash,
                shredded_at: spec.deleted_at.into(),
                item_count: outcome.item_ids.len(),
                tombstones_written: outcome.tombstones_written,
                vectors_purged: outcome.vectors_purged,
                assoc_edges_purged: outcome.assoc_edges_purged,
                memtree_nodes_refreshed: refreshed,
                triples_purged: outcome.triples_purged,
                derived_items_purged: outcome.derived_items_purged,
                persona_context_rows_purged: outcome.persona_context_rows_purged,
                unfinished_reason: None,
                unfinished_code: None,
                erased_banks: banks.to_vec(),
                bank_values_kept: None,
            })
        }
        Err(err) => {
            // Partial completion: the DEK may already be destroyed (irreversible).
            // Never report a false failure that invites a second subject-wide
            // rewrite; surface PROCESSING so the caller retries propagation.
            // The erasure's own report comes first: the probe reads the store,
            // which may be the part that failed.
            if key_destroyed
                || args
                    .store
                    .subject_dek_destroyed(spec.bank_id, args.subject_id)
                    .unwrap_or(false)
            {
                args.sink.emit(EraseEvent {
                    operation: "compliance_erase".into(),
                    bank: spec.bank_id.into(),
                    actor: args.ctx.actor.as_str().into(),
                    principal: principal_label(args.ctx),
                    timestamp: args.timestamp.into(),
                    request_id: spec.request_id.into(),
                    subject_hash: subject_hash.clone(),
                    item_count: 0,
                    reason_code: reason_code.into(),
                    legal_basis: spec.legal_basis.into(),
                });
                Ok(EraseOutcome {
                    status: "PROCESSING".into(),
                    request_id: spec.request_id.into(),
                    subject_hash,
                    shredded_at: spec.deleted_at.into(),
                    item_count: 0,
                    tombstones_written: 0,
                    vectors_purged: 0,
                    assoc_edges_purged: 0,
                    memtree_nodes_refreshed: 0,
                    triples_purged: 0,
                    derived_items_purged: 0,
                    persona_context_rows_purged: 0,
                    unfinished_reason: Some(err.to_string()),
                    unfinished_code: Some(err.code),
                    erased_banks: banks.to_vec(),
                    bank_values_kept: None,
                })
            } else {
                Err(err)
            }
        }
    }
}

/// Detach erased leaves and recompute `MemTree` ancestors through the existing
/// dirty-path engine, in each of `banks`; returns the number of refreshed nodes.
///
/// Shared with the confirmed-erasure retry path, which runs it alone when the
/// destructive steps are already done.
pub(crate) fn propagate(
    maint: Option<&Arc<MemTreeMaint>>,
    banks: &[String],
    item_ids: &[String],
) -> usize {
    let Some(maint) = maint else {
        return 0;
    };
    banks
        .iter()
        .map(|bank_id| {
            maint.detach_erased(bank_id, item_ids);
            maint.refresh_bank(bank_id).len()
        })
        .sum()
}

/// Only harness/system actors carry compliance erasure privilege.
///
/// The confirmed-erasure retry entry calls this before its durable intent, and
/// the workflow calls it again before its effect, so both gates share one
/// privilege table.
pub(crate) fn authorize(actor: Actor) -> Result<(), AmError> {
    if actor.is_privileged() {
        return Ok(());
    }
    Err(AmError::new(
        ErrorCode::Forbidden,
        "erase_request requires a harness or system actor with compliance privilege",
    ))
}

pub(crate) fn validate(args: &EraseArgs<'_>) -> Result<(), AmError> {
    if args.ctx.bank.as_str().is_empty() {
        return Err(AmError::new(ErrorCode::MissingBank, "bank is required"));
    }
    clio_types::validate_erasure_subject_id(args.subject_id)?;
    if args.legal_basis.trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "legal_basis is required",
        ));
    }
    if args.request_id.trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "request_id is required",
        ));
    }
    Ok(())
}
