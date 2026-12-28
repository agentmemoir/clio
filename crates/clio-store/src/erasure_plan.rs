// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the slots one erasure destroys: the slot of
//! the requesting bank, or every slot of the subject when the erasure covers
//! every bank that holds it.
//!
//! ## Owns
//! - `ErasurePlan` and the choice between one slot and all of them
//! - The refusal when a bank outside the covered ones holds the subject
//! - The refusal when the slot changed after its denial was recorded
//!
//! ## Does not own
//! - The rows the choice is made from (`sqlite_erase_slot`, `postgres_erase::slot`)
//! - The erasure of one slot (`sqlite_erase`, `postgres_erase`)
//!
//! ## Boundary
//!
//! Changes to which slots one request reaches should normally require changes
//! here.
//!
//! Keep this module focused on choosing slots.

use crate::compliance_store::{SubjectBankSlot, SubjectEraseSpec};
use clio_types::{AmError, ErrorCode};
use std::collections::BTreeSet;

/// The key slots one erasure destroys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErasurePlan {
    /// One bank for each slot, the shared slot first. The erasure of that bank
    /// covers every bank on the slot.
    pub slots: Vec<SubjectBankSlot>,
    /// Whether the shared slot is still to be closed
    /// ([`crate::ComplianceStore::close_shared_slot`]) before the slots are
    /// erased.
    pub close_shared: bool,
    /// Whether an erasure of every slot finds the shared key destroyed already.
    pub shared_destroyed: bool,
    /// The mark a sync copy that holds the subject as the text name of a belief
    /// records ([`crate::CopyOwner::text_name`]). A denial of the subject names it too,
    /// because an archive of such a copy holds nothing else of the name.
    pub text_mark: Option<String>,
}

/// The key slot one step of a request erases.
#[derive(Debug, Clone, Copy)]
pub struct DeniedSlot<'a> {
    /// The slot the caller recorded a denial for.
    pub slot: &'a str,
    /// The banks whose persona rows and attribute values the erasure takes, from
    /// [`FoundContent::value_banks`].
    pub value_banks: &'a [String],
}

/// Why an erasure keeps the persona rows and attribute values of its bank.
pub const VALUES_KEPT: &str = "the subject id owns nothing in the bank, so the persona and \
     attribute rows of the bank were kept; to erase them too, check the id and use a new request \
     id with --allow-unknown-subject (allow_unknown_subject in the MCP tools)";

/// What an erasure as one bank would find now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundContent {
    /// There is nothing to erase.
    pub nothing: bool,
    /// The banks whose persona rows and attribute values the erasure takes, sorted:
    /// each bank that holds an item under the slot, and the bank of the request when
    /// the subject owns something there or the caller allowed an unknown subject.
    pub value_banks: Vec<String>,
    /// The bank of the request holds such rows and the erasure keeps them.
    pub values_kept: bool,
}

impl FoundContent {
    /// The answer to an erasure that finds nothing.
    ///
    /// # Errors
    /// [`ErrorCode::NotFound`] when there is nothing to erase. It names the way to
    /// erase the rows that are kept.
    pub fn require(self, subject_id: &str) -> Result<Self, AmError> {
        if !self.nothing {
            return Ok(self);
        }
        let mut err = not_found(subject_id);
        if self.values_kept {
            err.message = format!("{}; {VALUES_KEPT}", err.message);
        }
        Err(err)
    }
}

impl ErasurePlan {
    /// The erasure of one slot, as `bank_id` uses it.
    pub(crate) fn one(bank_id: &str, slot: &str) -> Self {
        Self {
            slots: vec![SubjectBankSlot {
                bank_id: bank_id.to_owned(),
                slot: slot.to_owned(),
            }],
            close_shared: false,
            shared_destroyed: false,
            text_mark: None,
        }
    }
}

/// The slots an erasure from `bank_id` that covers `banks` destroys.
///
/// `held` is every bank that holds the subject, and `own` the banks with a key
/// row. When a bank has a slot of its own and `banks` covers every holder, all
/// slots are erased: the shared slot is left to close, and each covered bank
/// brings the slot it uses. Else it is the slot of `bank_id` alone, and every one
/// of `banks` must use it.
///
/// # Errors
/// [`ErrorCode::Forbidden`] when one slot would leave a covered bank out.
pub(crate) fn plan(
    bank_id: &str,
    subject_id: &str,
    banks: &[String],
    held: &[SubjectBankSlot],
    own: &[SubjectBankSlot],
) -> Result<ErasurePlan, AmError> {
    let slot_of = |bank: &str| slot_of(subject_id, bank, own);
    let mut plan = ErasurePlan::one(bank_id, slot_of(bank_id));
    if own.iter().any(|row| row.slot != subject_id) && covers(banks, held) {
        plan.close_shared = true;
        for bank in banks {
            let slot = slot_of(bank);
            if plan.slots.iter().all(|used| used.slot != slot) {
                plan.slots.extend(ErasurePlan::one(bank, slot).slots);
            }
        }
        plan.slots.sort_by_key(|used| used.slot != subject_id);
    } else if banks.iter().any(|bank| slot_of(bank) != slot_of(bank_id)) {
        return Err(uncovered());
    }
    Ok(plan)
}

/// The slot `bank` uses, where `own` is the banks with a key row.
fn slot_of<'a>(subject_id: &'a str, bank: &str, own: &'a [SubjectBankSlot]) -> &'a str {
    own.iter()
        .find(|row| row.bank_id == bank)
        .map_or(subject_id, |row| row.slot.as_str())
}

/// Whether one of `banks` uses the shared slot.
pub(crate) fn shared_in_use(subject_id: &str, banks: &[String], own: &[SubjectBankSlot]) -> bool {
    banks
        .iter()
        .any(|bank| slot_of(subject_id, bank, own) == subject_id)
}

/// Whether every bank that holds the subject is one of `banks`.
fn covers(banks: &[String], held: &[SubjectBankSlot]) -> bool {
    held.iter().all(|holder| banks.contains(&holder.bank_id))
}

/// Refuse when one of the banks in `held` is not one of `banks`.
///
/// # Errors
/// [`ErrorCode::Forbidden`] as above.
pub(crate) fn require_covered(banks: &[String], held: &[SubjectBankSlot]) -> Result<(), AmError> {
    if covers(banks, held) {
        return Ok(());
    }
    Err(uncovered())
}

fn uncovered() -> AmError {
    AmError::new(
        ErrorCode::Forbidden,
        "another bank started to hold the subject, so the erasure does not cover every bank",
    )
}

/// The answer to an erasure that would find nothing. It is the same for an
/// unknown subject and for a subject that only another bank holds.
pub(crate) fn not_found(subject_id: &str) -> AmError {
    AmError::new(
        ErrorCode::NotFound,
        format!("no rows for subject `{subject_id}` in bank"),
    )
}

/// Whether the erasure of `spec` takes the persona rows and attribute values of its
/// bank. They name no subject, so the caller decides it ([`DeniedSlot::value_banks`]).
/// Without a denied slot the erasure takes them.
pub(crate) fn takes_values(spec: &SubjectEraseSpec<'_>) -> bool {
    spec.slot
        .is_none_or(|denied| denied.value_banks.iter().any(|bank| bank == spec.bank_id))
}

/// The banks whose persona rows and attribute values the erasure of `spec`
/// purges, sorted: those the caller decided, and every bank in `item_banks`, which
/// hold an item under the slot. A bank with only a belief or a key row of the subject
/// keeps its rows, because those belong to other subjects.
pub(crate) fn persona_banks(spec: &SubjectEraseSpec<'_>, item_banks: Vec<String>) -> Vec<String> {
    let named = [spec.bank_id.to_owned()];
    let decided = spec.slot.map_or(&named[..], |denied| denied.value_banks);
    item_banks
        .into_iter()
        .chain(decided.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Refuse to erase `slot` when the denial was recorded for another one.
///
/// # Errors
/// [`ErrorCode::Forbidden`] as above.
pub(crate) fn require_denied_slot(
    denied: Option<DeniedSlot<'_>>,
    slot: &str,
) -> Result<(), AmError> {
    if denied.is_none_or(|denied| denied.slot == slot) {
        return Ok(());
    }
    Err(AmError::new(
        ErrorCode::Forbidden,
        "the bank changed the key slot of the subject while the erasure started; retry it",
    ))
}

#[cfg(test)]
#[path = "erasure_plan_tests.rs"]
pub(crate) mod erasure_plan_tests;
