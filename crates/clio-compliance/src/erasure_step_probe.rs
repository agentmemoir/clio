// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the durable step probes of a confirmed
//! erasure: the per-step state a retry starts from and the reads that decide
//! which destructive steps are still outstanding.
//!
//! ## Owns
//! - `ErasureStepStatus` and `ErasureSteps`, the durable step state of one key
//!   slot and of every slot a confirmed erasure covers
//! - `probe_erasure_steps`, the durable negative-DEK and tombstone probes
//! - The subject an erasure intent records, and the check of a retry against it
//! - The effect counts a retry reports for the banks of its request
//!
//! ## Does not own
//! - The retry flow that consumes the probe (`erasure_retry.rs`)
//! - The store's tombstone and DEK reads and their SQL (`clio-store`)
//! - The erasure workflow (`erase.rs`)
//!
//! ## Boundary
//!
//! Changes to what a retry probes, or to how it reads it, should normally
//! require changes here. Changes to the retry flow or the erasure workflow
//! should not.
//!
//! Keep this module focused on the erasure step probes.

use crate::erase::EraseArgs;
use crate::erase_slots::bank_ctx;
use crate::subject_request::RequestScope;
use crate::subject_request_events::ProtectedAction;
use clio_store::{ComplianceStore, SubjectBankSlot, sha256_hex};
use clio_types::AmError;

/// The durable step state of one key slot of a confirmed erasure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ErasureStepStatus {
    /// The content key in the slot has been destroyed; this step is irreversible.
    pub(crate) key_destruction_done: bool,
    /// The store work committed: this request's erasure tombstones are
    /// present, so the erase transaction that wrote them committed.
    pub(crate) sql_work_done: bool,
    /// The committed purge names the probed subject: one of the request's
    /// tombstones carries its one-way subject hash. Meaningful only when
    /// `sql_work_done` is true; a purge that names only other subjects is
    /// another subject's committed work.
    pub(crate) purge_names_subject: bool,
}

impl ErasureStepStatus {
    /// True when this request erased the slot for this subject.
    pub(crate) fn finished(self) -> bool {
        self.key_destruction_done && self.sql_work_done && self.purge_names_subject
    }
}

/// The durable step state of every slot one confirmed erasure covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ErasureSteps {
    /// The slots, each with the bank that stands for it.
    pub(crate) slots: Vec<SubjectBankSlot>,
    /// The state of each slot, aligned with `slots`.
    pub(crate) states: Vec<ErasureStepStatus>,
    /// The shared slot is still to be closed before the slots are erased.
    pub(crate) close_shared: bool,
    /// An erasure of every slot destroyed the shared key already.
    pub(crate) shared_destroyed: bool,
}

impl ErasureSteps {
    /// The key of every slot has been destroyed.
    pub(crate) fn key_destruction_done(&self) -> bool {
        !self.close_shared && self.states.iter().all(|state| state.key_destruction_done)
    }

    /// The store work of every slot committed.
    pub(crate) fn sql_work_done(&self) -> bool {
        !self.close_shared && self.states.iter().all(|state| state.sql_work_done)
    }

    /// True when the destructive work is done and only the derived refresh
    /// remains before the settle.
    pub(crate) fn only_refresh_remains(&self) -> bool {
        self.key_destruction_done() && self.sql_work_done()
    }

    /// A key was destroyed, in any slot.
    pub(crate) fn key_lost(&self) -> bool {
        self.shared_destroyed || self.states.iter().any(|state| state.key_destruction_done)
    }

    /// A key was destroyed or a purge committed, in any slot.
    pub(crate) fn effect_seen(&self) -> bool {
        self.key_lost() || self.states.iter().any(|state| state.sql_work_done)
    }

    /// The committed purge of a slot names another subject.
    pub(crate) fn names_another_subject(&self) -> bool {
        self.states
            .iter()
            .any(|state| state.sql_work_done && !state.purge_names_subject)
    }

    /// The intent of the request does not show that it is for the subject of
    /// `args`. `recorded` is the scope text of that intent.
    ///
    /// The intent of a whole-bank request from an earlier version records no
    /// subject, so only a purge that names the subject shows it.
    pub(crate) fn intent_names_another_subject(
        &self,
        recorded: &str,
        scope: &RequestScope,
        args: &EraseArgs<'_>,
    ) -> bool {
        recorded != intent_scope(scope, args)
            && !self.states.iter().any(|state| state.purge_names_subject)
    }
}

/// The scope text of the intent for an erasure of the subject of `args`.
///
/// The record of a whole-bank request names no subject, so its intent carries
/// the one-way subject hash that the request's tombstones carry too, and never
/// the id. It is written before any effect, so an attempt that left no
/// tombstones still has its subject on record.
pub(crate) fn intent_scope(scope: &RequestScope, args: &EraseArgs<'_>) -> String {
    let producer = ProtectedAction::Erasure.producer_id();
    match scope {
        RequestScope::Bank { .. } => {
            format!("{producer}:{}", sha256_hex(args.salt, args.subject_id))
        }
        RequestScope::Subject { .. } => producer.to_owned(),
    }
}

/// Read the durable step state a retry starts from, for a request that covers
/// `banks`.
///
/// # Errors
/// A plan that does not cover `banks`, or a store probe failure, so an unknown
/// state never skips work.
pub(crate) fn probe_erasure_steps(
    args: &EraseArgs<'_>,
    banks: &[String],
) -> Result<ErasureSteps, AmError> {
    let plan = args
        .store
        .erasure_plan(args.ctx.bank.as_str(), args.subject_id, banks)?;
    let states = plan
        .slots
        .iter()
        .map(|held| {
            let ctx = bank_ctx(args, held);
            probe_slot(&EraseArgs { ctx: &ctx, ..*args })
        })
        .collect::<Result<_, _>>()?;
    Ok(ErasureSteps {
        slots: plan.slots,
        states,
        close_shared: plan.close_shared,
        shared_destroyed: plan.shared_destroyed,
    })
}

/// Read the durable step state of the slot the bank of `args` uses.
///
/// The key probe is the store's negative DEK probe. The store-work probe reads
/// the committed fact: the request's erasure tombstones were written inside
/// the erase transaction, just before it commits, so a rolled-back attempt
/// left none however far it got, and present tombstones mean the purge
/// committed. Each tombstone carries the one-way hash of the subject its purge
/// ran for, so the same read reports whether the evidence names the probed
/// subject.
///
/// # Errors
/// A store probe failure.
pub(crate) fn probe_slot(args: &EraseArgs<'_>) -> Result<ErasureStepStatus, AmError> {
    let bank_id = args.ctx.bank.as_str();
    let key_destruction_done = args.store.subject_dek_destroyed(bank_id, args.subject_id)?;
    let tombstones = args.store.read_tombstones(bank_id, args.request_id)?;
    let subject_hash = sha256_hex(args.salt, args.subject_id);
    Ok(ErasureStepStatus {
        key_destruction_done,
        sql_work_done: !tombstones.is_empty(),
        purge_names_subject: tombstones
            .iter()
            .any(|tombstone| tombstone.subject_hash == subject_hash),
    })
}

/// The committed erasure tombstones of one request in `banks`.
///
/// # Errors
/// Storage failures.
pub(crate) fn committed_effects(
    store: &dyn ComplianceStore,
    banks: &[String],
    request_id: &str,
) -> Result<usize, AmError> {
    banks.iter().try_fold(0, |count, bank| {
        Ok(count + store.read_tombstones(bank, request_id)?.len())
    })
}

/// The banks among `banks` whose key for the subject is destroyed.
///
/// # Errors
/// Storage or key-store failures.
pub(crate) fn erased_banks(
    store: &dyn ComplianceStore,
    banks: &[String],
    subject_id: &str,
) -> Result<Vec<String>, AmError> {
    let mut erased = Vec::new();
    for bank in banks {
        if store.subject_dek_destroyed(bank, subject_id)? {
            erased.push(bank.clone());
        }
    }
    Ok(erased)
}

#[cfg(test)]
#[path = "erasure_step_probe_tests.rs"]
mod erasure_step_probe_tests;

#[cfg(test)]
#[path = "erasure_step_probe_subject_tests.rs"]
pub(crate) mod erasure_step_probe_subject_tests;
