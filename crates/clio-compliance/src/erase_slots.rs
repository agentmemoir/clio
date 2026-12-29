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

use crate::bank_value_denial::{record_choice, recorded_choice};
use crate::erase::{EraseArgs, EraseOutcome, authorize, deny, erase_slot, propagate, validate};
use crate::erasure_retry::STATUS_COMPLETED;
use crate::erasure_step_probe::{ErasureStepStatus, probe_slot};
use clio_store::{DeniedSlot, ErasurePlan, FoundContent, SubjectBankSlot, VALUES_KEPT, sha256_hex};
use clio_types::{AmError, Bank, ErrorCode, OpContext};

/// Erase the subject for a request that covers `banks`.
///
/// Each slot gets its own denial, marker, key destruction and ledger rows, and the
/// store is asked about every slot before the first denial, so an erasure that is
/// refused or finds nothing leaves the journal as it was. A slot
/// this request already finished is not erased again. A failure stops the run:
/// the finished slots stay finished, and the outcome is `PROCESSING` when there
/// is one, or when a key is lost already, so the caller retries. The
/// store refuses a slot that a bank outside `banks` is on by then.
///
/// # Errors
/// Validation, authorisation, confirmation, journal, DEK, or storage failures
/// before any key is destroyed.
pub(crate) fn erase_banks(args: &EraseArgs<'_>, banks: &[String]) -> Result<EraseOutcome, AmError> {
    erase_covered(args, banks, Some(banks))
}

/// [`erase_banks`], where `confirmed` is `None` for a call without a confirmed
/// bank set.
///
/// # Errors
/// As [`erase_banks`].
pub(crate) fn erase_covered(
    args: &EraseArgs<'_>,
    banks: &[String],
    confirmed: Option<&[String]>,
) -> Result<EraseOutcome, AmError> {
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
    // A denial cannot be taken back, so what the store would refuse or not find now
    // is answered before the first one. The store checks again when it erases.
    let shared = plan.close_shared.then_some((args.subject_id, Some(banks)));
    let slots = plan
        .slots
        .iter()
        .map(|held| (held.slot.as_str(), confirmed));
    let earlier = recorded_choice(args);
    let checked = shared
        .into_iter()
        .chain(slots)
        .try_for_each(|(slot, banks)| args.store.check_erasure(args.subject_id, slot, banks))
        .and_then(|()| {
            // An erasure of every slot marks the shared one, so it always has one
            // to erase. A request that took the rows of its bank before has
            // something to finish.
            let decided = plan.close_shared || earlier == Some(true);
            let allow = earlier.unwrap_or(args.allow_unknown_subject);
            let found = |held: &SubjectBankSlot| {
                let bank = held.bank_id.as_str();
                let found =
                    args.store
                        .check_found(bank, args.subject_id, args.ctx.bank.as_str(), allow)?;
                if decided {
                    return Ok(found);
                }
                found.require(args.subject_id)
            };
            plan.slots.iter().map(found).collect::<Result<Vec<_>, _>>()
        })
        .and_then(|found| {
            let kept = found.iter().any(|slot| slot.values_kept);
            record_choice(args, earlier, kept)?;
            Ok((found, kept))
        });
    let (found, values_kept) = match checked {
        Ok(checked) => checked,
        Err(err) => return unfinished(args, None, key_lost(args, &plan), err),
    };
    let mut outcome = erase_plan(args, banks, confirmed, &plan, &found)?;
    outcome.bank_values_kept = values_kept.then(|| VALUES_KEPT.to_owned());
    Ok(outcome)
}

/// Erase every slot of `plan` that is not finished, in order. `found` holds what the
/// store found for each of them.
///
/// # Errors
/// As [`erase_banks`].
fn erase_plan(
    args: &EraseArgs<'_>,
    banks: &[String],
    confirmed: Option<&[String]>,
    plan: &ErasurePlan,
    found: &[FoundContent],
) -> Result<EraseOutcome, AmError> {
    let text_mark = plan.text_mark.as_deref();
    let mut lost = plan.shared_destroyed;
    if plan.close_shared {
        deny(args, text_mark, None, banks)?;
        let closed =
            args.store
                .close_shared_slot(args.subject_id, banks, args.timestamp, &mut lost);
        if let Err(err) = closed {
            return unfinished(args, None, lost, err);
        }
    }
    let mut total: Option<EraseOutcome> = None;
    for (held, content) in plan.slots.iter().zip(found) {
        let ctx = bank_ctx(args, held);
        let args = EraseArgs { ctx: &ctx, ..*args };
        let on_slot = banks_on(args.subject_id, held, &plan.slots, banks);
        let finished = if plan.slots.len() > 1 {
            probe_slot(&args).map(ErasureStepStatus::finished)
        } else {
            Ok(false)
        };
        let erased = match finished {
            Ok(true) => {
                lost = true;
                refresh_slot(&args, &on_slot)
            }
            Ok(false) => {
                let denied = DeniedSlot {
                    slot: &held.slot,
                    value_banks: &content.value_banks,
                };
                erase_slot(&args, denied, text_mark, &on_slot, confirmed)
            }
            Err(err) => Err(err),
        };
        let outcome = match (erased, total.take()) {
            (Ok(outcome), None) => outcome,
            (Ok(outcome), Some(done)) => fold(&done, outcome),
            (Err(err), done) => return unfinished(&args, done, lost, err),
        };
        if outcome.status != STATUS_COMPLETED {
            return Ok(outcome);
        }
        total = Some(outcome);
    }
    Ok(total.unwrap_or_else(|| completed_outcome(args, 0)))
}

/// Whether a key of `plan` is destroyed already, by an earlier run.
fn key_lost(args: &EraseArgs<'_>, plan: &ErasurePlan) -> bool {
    let lost = |held: &SubjectBankSlot| {
        args.store
            .subject_dek_destroyed(&held.bank_id, args.subject_id)
            .unwrap_or(false)
    };
    plan.shared_destroyed || plan.slots.iter().any(lost)
}

/// What a run that stopped at `err` answers: `PROCESSING` with `err` as its cause
/// once a slot is finished or a key is lost, because an error would deny that loss.
///
/// # Errors
/// `err` when no key is destroyed.
fn unfinished(
    args: &EraseArgs<'_>,
    done: Option<EraseOutcome>,
    key_lost: bool,
    err: AmError,
) -> Result<EraseOutcome, AmError> {
    let done = match done {
        Some(done) => done,
        None if key_lost => completed_outcome(args, 0),
        None => return Err(err),
    };
    Ok(done.stopped_by(&err))
}

/// The covered banks on the slot of `held`: its bank alone for a slot of one
/// bank, else every one of `banks` that brings no slot of its own to `slots`.
fn banks_on(
    subject_id: &str,
    held: &SubjectBankSlot,
    slots: &[SubjectBankSlot],
    banks: &[String],
) -> Vec<String> {
    if held.slot != subject_id {
        return vec![held.bank_id.clone()];
    }
    let own = |bank: &String| {
        slots
            .iter()
            .any(|other| other.slot != subject_id && other.bank_id == *bank)
    };
    banks.iter().filter(|bank| !own(bank)).cloned().collect()
}

/// Refresh the derived structures of every slot of a finished erasure of `banks`,
/// and repeat no destructive step.
///
/// # Errors
/// Storage failures.
pub(crate) fn refresh_banks(
    args: &EraseArgs<'_>,
    slots: &[SubjectBankSlot],
    banks: &[String],
) -> Result<EraseOutcome, AmError> {
    let mut total = completed_outcome(args, 0);
    for held in slots {
        let on_slot = banks_on(args.subject_id, held, slots, banks);
        total = fold(&total, refresh_slot(args, &on_slot)?);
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

/// Detach the erased items of the banks on one slot and refresh their derived
/// structures. The purge keeps the identity rows of the erased items, so they are
/// read back here.
fn refresh_slot(args: &EraseArgs<'_>, banks: &[String]) -> Result<EraseOutcome, AmError> {
    let mut item_ids = Vec::new();
    for bank_id in banks {
        let items = args.store.list_subject_items(bank_id, args.subject_id)?;
        item_ids.extend(items.into_iter().map(|identity| identity.item_id));
    }
    Ok(completed_outcome(
        args,
        propagate(args.maint, banks, &item_ids),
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
        unfinished_reason: None,
        unfinished_code: None,
        erased_banks: Vec::new(),
        bank_values_kept: None,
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
        erased_banks: [done.erased_banks.as_slice(), &next.erased_banks].concat(),
        ..next
    }
}

#[cfg(test)]
#[path = "erase_slots_tests.rs"]
mod erase_slots_tests;
