// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the banks one erasure request reaches and for
//! the check of a caller's grant against them.
//!
//! ## Owns
//! - The choice between the banks on one key slot and every bank that holds the subject
//! - Recording the owners of the stored sync copies before the banks are read
//! - The one refusal a bound credential gets for a subject outside its grant
//!
//! ## Does not own
//! - The erasure tools (`mutator_tools`, `subject_request_tools`)
//! - Which banks hold a subject (`clio-store`)
//! - The comparison with the confirmed request (`clio-compliance`)
//!
//! ## Boundary
//!
//! Changes to how far one request reaches should normally require changes here.
//!
//! Keep this module focused on the scope of an erasure request.

use crate::runtime::McpState;
use crate::subject_request_tools::env;
use crate::sync_tools::custody_cipher;
use clio_compliance::EraseArgs;
use clio_compliance::subject_bank_coordination::started_erase_banks;
use clio_types::{AmError, ErrorCode, OpContext};
use std::collections::BTreeSet;

/// The one refusal a bound credential gets when its banks hold none of a
/// subject, or when another bank also holds it.
pub(crate) const ERASE_SCOPE_REFUSAL: &str = "this credential cannot erase this subject: its banks hold none of it, or another bank also holds it";

/// The banks the erasure of `args` from its bank covers: that bank, and
/// every bank [`reached_banks`] returns. An erasure of this request that already
/// started covers the banks it was confirmed for, as long as no other bank joined.
///
/// A bound privileged credential may erase only when its grant covers every bank
/// the erasure reaches and one of them holds the subject. Both refusals use one
/// fixed text and run before any request row is written, so the answer never tells
/// whether a bank outside the grant holds the subject. A later write can: full
/// cover also closes the shared slot, which then refuses the first write of the
/// subject in every other bank. It is closed all the same, because an open slot
/// would take an erased subject back. An unprivileged actor is
/// left to the request service, which refuses it with its own fixed text before
/// reading any subject data. An unbound (local owner) state keeps the full set.
///
/// # Errors
/// [`ErrorCode::Forbidden`] as above, or a storage failure.
pub(crate) fn granted_erase_banks(
    state: &McpState,
    args: &EraseArgs<'_>,
) -> Result<Vec<String>, AmError> {
    let ctx = args.ctx;
    let bank = ctx.bank.as_str();
    let mut banks = reached_banks(state, ctx, args.subject_id)?;
    if let Some(started) = started_erase_banks(&env(state), args)?
        && banks.iter().all(|bank| started.contains(bank))
    {
        banks = started;
    }
    if let Some(principal) = state.principal.as_deref()
        && ctx.actor.is_privileged()
        && (banks.is_empty() || !banks.iter().all(|bank| principal.covers_bank(bank)))
    {
        return Err(AmError::new(ErrorCode::Forbidden, ERASE_SCOPE_REFUSAL));
    }
    if !banks.iter().any(|held| held == bank) {
        banks.push(bank.to_owned());
        banks.sort();
    }
    Ok(banks)
}

/// Add every other bank an erasure reaches to the recorded `peer_banks`, when
/// the caller reaches all of them (the local owner, or a grant on each).
///
/// # Errors
/// A storage failure.
pub(crate) fn holding_erasure_banks(
    state: &McpState,
    ctx: &OpContext,
    subject_id: &str,
    banks: &mut BTreeSet<String>,
) -> Result<(), AmError> {
    let reached = reached_banks(state, ctx, subject_id)?;
    if covers(state, &reached) {
        banks.extend(reached.into_iter().filter(|b| b != ctx.bank.as_str()));
    }
    Ok(())
}

/// Every bank that holds the subject when the caller reaches all of them, sorted;
/// the request then erases every key slot of the subject and closes the shared
/// one. Else the banks that
/// hold it under the key slot of `ctx.bank`, which is erased alone.
fn reached_banks(
    state: &McpState,
    ctx: &OpContext,
    subject_id: &str,
) -> Result<Vec<String>, AmError> {
    if ctx.actor.is_privileged() {
        record_owners(state, subject_id, &|key| std::env::var(key).ok())?;
    }
    let holders: BTreeSet<String> = state
        .bank_scope
        .subject_bank_slots(subject_id)?
        .into_iter()
        .map(|held| held.bank_id)
        .collect();
    let holders: Vec<String> = holders.into_iter().collect();
    if covers(state, &holders) {
        return Ok(holders);
    }
    state
        .bank_scope
        .subject_bank_set(ctx.bank.as_str(), subject_id)
}

/// Record the owner of every sync copy this node can open. A bank whose only copy
/// of the subject names no owner is otherwise no holder, and the purge passes the
/// copy over.
///
/// # Errors
/// A storage failure, or a sync key store that cannot be read while a copy needs
/// it.
fn record_owners(
    state: &McpState,
    subject_id: &str,
    get: &dyn Fn(&str) -> Option<String>,
) -> Result<(), AmError> {
    let (sync, kms) = (state.sync.as_ref(), state.kms.as_ref());
    clio_sync::record_owners_before_erasure(sync, kms, subject_id, || custody_cipher(get))
}

/// Whether the caller reaches every one of `banks`.
fn covers(state: &McpState, banks: &[String]) -> bool {
    state
        .principal
        .as_deref()
        .is_none_or(|principal| banks.iter().all(|bank| principal.covers_bank(bank)))
}

#[cfg(test)]
#[path = "erase_scope_retry_tests.rs"]
mod erase_scope_retry_tests;

#[cfg(test)]
#[path = "erase_scope_tests.rs"]
mod erase_scope_tests;
