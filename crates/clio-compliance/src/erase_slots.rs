// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for running one erasure slot by slot: the shared
//! key slot first, then the slot of each covered bank that has its own.
//!
//! ## Owns
//! - The order of the slots and the closing of the shared slot before them
//! - Which slots a repeat still erases, and the derived refresh of the others
//! - The one outcome folded from the slots
//!
//! ## Does not own
//! - Which slots an erasure reaches (`clio_store::ErasurePlan`)
//! - The denial and the erasure of one slot (`erase`)
//! - The durable intent and the settle of a request (`erasure_retry`)
//!
//! ## Boundary
//!
//! Changes to how one request moves from slot to slot should normally require
//! changes here.
//!
//! Keep this module focused on the sequence of slots.

use crate::erase::{EraseArgs, EraseOutcome, authorize, erase_slot, propagate, validate};
use crate::erasure_retry::{STATUS_COMPLETED, STATUS_PROCESSING};
use crate::erasure_step_probe::probe_slot;
use clio_store::{SubjectBankSlot, sha256_hex};
use clio_types::{AmError, Bank, ErrorCode, OpContext};

/// Erase the subject for a request that covers `banks`.
///
/// Each slot gets its own denial, marker, key destruction and ledger rows. A slot
/// this request already finished is not erased again. A failure stops the run:
/// the finished slots stay finished, and the outcome is `PROCESSING` when there
/// is one, so the caller retries.
///
/// # Errors
/// Validation, authorisation, confirmation, journal, DEK, or storage failures
/// before any slot is finished.
pub(crate) fn erase_banks(args: &EraseArgs<'_>, banks: &[String]) -> Result<EraseOutcome, AmError> {
    validate(args)?;
    authorize(args.ctx.actor)?;
    if !args.confirm {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            "erase_request requires confirm=true; unconfirmed calls never mutate",
        ));
    }
    // Hold the placement/erasure coordination lock across every denial and key
    // destruction, so a restore placement cannot interleave between them. A
    // lock-acquire failure fails closed. The hold drops with this scope.
    let _hold = crate::restore_guard::JournalHold::acquire(args.journal_path)?;
    let plan = args
        .store
        .erasure_plan(args.ctx.bank.as_str(), args.subject_id, banks)?;
    // The denial of a slot of one bank names the bank, so a blank name would deny
    // no bank at all.
    let own = |held: &&SubjectBankSlot| held.slot != args.subject_id;
    if plan
        .slots
        .iter()
        .filter(own)
        .any(|held| held.bank_id.trim().is_empty())
    {
        return Err(AmError::new(
            ErrorCode::MissingBank,
            "a key slot of one bank cannot be erased without the name of the bank",
        ));
    }
    if plan.close_shared {
        crate::erasure_journal::record_denial(
            args.journal_path,
            &sha256_hex(args.salt, args.subject_id),
            None,
            banks,
        )?;
        args.store
            .close_shared_slot(args.subject_id, banks, args.timestamp)?;
    }
    let mut total: Option<EraseOutcome> = None;
    for held in &plan.slots {
        let ctx = bank_ctx(args, held);
        let args = EraseArgs { ctx: &ctx, ..*args };
        let finished = plan.slots.len() > 1 && probe_slot(&args)?.finished();
        let erased = if finished {
            refresh_slot(&args)
        } else {
            erase_slot(&args, &held.slot)
        };
        let outcome = match (erased, total.take()) {
            (Ok(outcome), None) => outcome,
            (Ok(outcome), Some(done)) => fold(&done, outcome),
            (Err(err), None) => return Err(err),
            (Err(_), Some(done)) => EraseOutcome {
                status: STATUS_PROCESSING.into(),
                ..done
            },
        };
        if outcome.status != STATUS_COMPLETED {
            return Ok(outcome);
        }
        total = Some(outcome);
    }
    Ok(total.unwrap_or_else(|| completed_outcome(args, 0)))
}

/// Refresh the derived structures of every slot of a finished erasure, and repeat
/// no destructive step.
///
/// # Errors
/// Storage failures.
pub(crate) fn refresh_banks(
    args: &EraseArgs<'_>,
    slots: &[SubjectBankSlot],
) -> Result<EraseOutcome, AmError> {
    let mut total = completed_outcome(args, 0);
    for held in slots {
        let ctx = bank_ctx(args, held);
        total = fold(&total, refresh_slot(&EraseArgs { ctx: &ctx, ..*args })?);
    }
    Ok(total)
}

/// The context of `args`, in the bank that stands for one slot.
pub(crate) fn bank_ctx(args: &EraseArgs<'_>, held: &SubjectBankSlot) -> OpContext {
    OpContext {
        bank: Bank::new(held.bank_id.clone()),
        ..args.ctx.clone()
    }
}

/// Detach the erased items of the bank and refresh its derived structures. The
/// purge keeps the identity rows of the erased items, so they are read back here.
fn refresh_slot(args: &EraseArgs<'_>) -> Result<EraseOutcome, AmError> {
    let bank_id = args.ctx.bank.as_str();
    let item_ids: Vec<String> = args
        .store
        .list_subject_items(bank_id, args.subject_id)?
        .into_iter()
        .map(|identity| identity.item_id)
        .collect();
    Ok(completed_outcome(
        args,
        propagate(args.maint, bank_id, &item_ids),
    ))
}

/// The outcome of a pass that ran only the derived refresh.
///
/// The store work already committed, so its per-step counts are not recovered
/// here and stay zero; the durable record remains the authority on the request
/// itself.
pub(crate) fn completed_outcome(
    args: &EraseArgs<'_>,
    memtree_nodes_refreshed: usize,
) -> EraseOutcome {
    EraseOutcome {
        status: STATUS_COMPLETED.into(),
        request_id: args.request_id.into(),
        subject_hash: sha256_hex(args.salt, args.subject_id),
        shredded_at: args.timestamp.into(),
        item_count: 0,
        tombstones_written: 0,
        vectors_purged: 0,
        assoc_edges_purged: 0,
        memtree_nodes_refreshed,
        triples_purged: 0,
        derived_items_purged: 0,
        persona_context_rows_purged: 0,
    }
}

/// Add the counts of the next slot to those of the slots before it. The status is
/// the one of the next slot, because a run goes on only after a finished slot.
fn fold(done: &EraseOutcome, next: EraseOutcome) -> EraseOutcome {
    EraseOutcome {
        item_count: done.item_count + next.item_count,
        tombstones_written: done.tombstones_written + next.tombstones_written,
        vectors_purged: done.vectors_purged + next.vectors_purged,
        assoc_edges_purged: done.assoc_edges_purged + next.assoc_edges_purged,
        memtree_nodes_refreshed: done.memtree_nodes_refreshed + next.memtree_nodes_refreshed,
        triples_purged: done.triples_purged + next.triples_purged,
        derived_items_purged: done.derived_items_purged + next.derived_items_purged,
        persona_context_rows_purged: done.persona_context_rows_purged
            + next.persona_context_rows_purged,
        ..next
    }
}

#[cfg(test)]
#[path = "erase_slots_tests.rs"]
mod erase_slots_tests;
