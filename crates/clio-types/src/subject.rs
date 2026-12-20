// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the one rule a data-subject id must meet
//! before anything is written or erased under it.
//!
//! ## Owns
//! - `validate_subject_id` and the reserved key-slot ids it refuses
//! - `validate_erasure_subject_id`, the wider rule an erasure follows
//! - `bank_key_slot`, the key-slot name of a bank's own key
//!
//! ## Does not own
//! - Which records carry a subject id (`item`, `history`, `belief`)
//! - The key slots themselves (`clio-store`'s key store)
//!
//! ## Boundary
//!
//! Changes to what a valid subject id is should normally require changes
//! here. Changes to where it is checked should not.
//!
//! Keep this module focused on the subject-id rule.

use crate::{AmError, ErrorCode};

/// The key-store slot that holds the lexical blind-index key. It is not a
/// subject, so creating or erasing a subject can never reach it.
///
/// Only this exact id is reserved: released stores may hold subjects that
/// merely share its prefix, and those stay writable and erasable.
pub const BLIND_INDEX_KEY_SUBJECT: &str = "__clio_lexical_blind_index_v1";

/// Prefix of every bank key-slot name. Bank-scoped content (persona records
/// and `MemTree` summary gists) is sealed under the slot this prefix, the key
/// store's bank-slot tag, and the bank id name, so a subject id never names a
/// bank's key, and erasing a subject never destroys one.
pub const BANK_KEY_SLOT_PREFIX: &str = "__clio_bank_key_v1:";

/// The key-slot name of one bank's own key in a key store whose bank-slot tag
/// is `tag`.
///
/// The tag is random per key store, so no subject id that an earlier build
/// accepted with this prefix can name a bank slot.
#[must_use]
pub fn bank_key_slot(tag: &str, bank_id: &str) -> String {
    format!("{BANK_KEY_SLOT_PREFIX}{tag}:{bank_id}")
}

/// True when `id` names a bank slot of the key store whose tag is `tag`, in
/// any letter case.
#[must_use]
pub fn names_bank_slot(tag: &str, id: &str) -> bool {
    let head = bank_key_slot(tag, "");
    id.get(..head.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(&head))
}

/// True when `id` starts with [`BANK_KEY_SLOT_PREFIX`] in any letter case, so
/// no subject id differs from a bank slot name by letter case alone.
fn has_bank_slot_prefix(id: &str) -> bool {
    id.get(..BANK_KEY_SLOT_PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(BANK_KEY_SLOT_PREFIX))
}

/// Refuse a key-slot name that is neither a valid subject id nor a bank slot.
///
/// A bank slot is the prefix, a tag that is not empty, `:`, and a bank id that
/// is not blank. Every other name must pass [`validate_subject_id`].
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] when the name is neither.
pub fn validate_key_slot(slot: &str) -> Result<(), AmError> {
    match slot
        .strip_prefix(BANK_KEY_SLOT_PREFIX)
        .and_then(|rest| rest.split_once(':'))
    {
        Some((tag, bank_id)) if !tag.is_empty() && !bank_id.trim().is_empty() => Ok(()),
        _ => validate_subject_id(slot),
    }
}

/// Refuse a subject id that no erasure could later address, or that names a
/// reserved key slot.
///
/// The same rule holds on every write and every erasure: an id that is empty
/// or only whitespace, which an erasure request refuses, is refused when data
/// is written under it too, so nothing is stored that cannot be erased.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] when the id is empty, only whitespace, is
/// [`BLIND_INDEX_KEY_SUBJECT`], or starts with [`BANK_KEY_SLOT_PREFIX`].
pub fn validate_subject_id(subject_id: &str) -> Result<(), AmError> {
    if subject_id.trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "subject_id is required",
        ));
    }
    if subject_id == BLIND_INDEX_KEY_SUBJECT || has_bank_slot_prefix(subject_id) {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "subject_id names a reserved key slot",
        ));
    }
    Ok(())
}

/// Refuse a subject id that no erasure may name.
///
/// An erasure accepts every id [`validate_subject_id`] accepts, and also an id
/// that starts with [`BANK_KEY_SLOT_PREFIX`]: an earlier build stored such
/// ids, and they must stay erasable. A bank slot carries its key store's
/// random tag, so such an id names no bank slot; the store refuses an id that
/// names one of its own bank slots.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] when the id is empty, only whitespace, or
/// is [`BLIND_INDEX_KEY_SUBJECT`].
pub fn validate_erasure_subject_id(subject_id: &str) -> Result<(), AmError> {
    if has_bank_slot_prefix(subject_id) {
        return Ok(());
    }
    validate_subject_id(subject_id)
}

#[cfg(test)]
#[path = "subject_tests.rs"]
mod subject_tests;
