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
//! - `subject_bank_key_slot`, the key-slot name of a bank's key for a subject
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

/// Prefix of the key-slot name of one bank's key for one subject. Only the full
/// shape of such a name is reserved: released stores may hold subjects that
/// merely start with this prefix, and those stay writable and erasable.
pub const SUBJECT_BANK_KEY_SLOT_PREFIX: &str = "__clio_subject_bank_key_v1:";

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
    starts_with_ignore_case(id, &bank_key_slot(tag, ""))
}

/// The key-slot name of `bank_id`'s own key for `subject_id` in a key store
/// whose bank-slot tag is `tag`.
///
/// The bank id carries its length in bytes, so two different pairs never give
/// one name, whatever characters the two ids hold.
#[must_use]
pub fn subject_bank_key_slot(tag: &str, bank_id: &str, subject_id: &str) -> String {
    let length = bank_id.len();
    format!("{SUBJECT_BANK_KEY_SLOT_PREFIX}{tag}:{length}:{bank_id}:{subject_id}")
}

/// True when `id` names a slot of a bank and subject in the key store whose tag
/// is `tag`, in any letter case. [`validate_subject_id`] refuses every such id,
/// so an erasure that refuses them leaves no writable id behind.
#[must_use]
pub fn names_subject_bank_slot(tag: &str, id: &str) -> bool {
    let head = format!("{SUBJECT_BANK_KEY_SLOT_PREFIX}{tag}:");
    starts_with_ignore_case(id, &head) && is_pair(&id[head.len()..])
}

/// True when `id` has the shape of a slot name of a bank and subject in any
/// key store, its prefix in any letter case.
///
/// Unlike [`names_subject_bank_slot`] it takes no tag, so it matches a name
/// under any store's tag. The archive classifier uses it to refuse a key-store
/// slot of a store whose writes refuse every id of this shape: such a store
/// cannot have recorded the name as a subject, so only a slot of a bank and
/// subject carries it.
#[must_use]
pub fn names_any_subject_bank_slot(id: &str) -> bool {
    is_pair_slot_name(id)
}

/// True when `id` starts with `head` in any letter case, so no subject id
/// differs from a slot name by letter case alone.
fn starts_with_ignore_case(id: &str, head: &str) -> bool {
    id.get(..head.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(head))
}

/// True when `rest`, the part of a name after the tag, is what
/// [`subject_bank_key_slot`] writes there: the byte length of the bank id as
/// that function prints it, the bank id, and the subject id. The bank id may be
/// blank, because a write takes a bank id of spaces. The subject id may not,
/// because no write takes one.
fn is_pair(rest: &str) -> bool {
    let subject_id = rest.split_once(':').and_then(|(digits, rest)| {
        let length: usize = digits.parse().ok()?;
        let (_, rest) = rest.split_at_checked(length)?;
        rest.strip_prefix(':')
            .filter(|_| length.to_string() == digits)
    });
    subject_id.is_some_and(|id| !id.trim().is_empty())
}

/// True when `rest`, the part of a name after [`SUBJECT_BANK_KEY_SLOT_PREFIX`],
/// is a tag that is not blank and a pair.
fn is_pair_slot_body(rest: &str) -> bool {
    rest.split_once(':')
        .is_some_and(|(tag, pair)| !tag.trim().is_empty() && is_pair(pair))
}

/// True when `id` has the shape of a slot name of a bank and subject in any
/// key store, its prefix in any letter case.
fn is_pair_slot_name(id: &str) -> bool {
    starts_with_ignore_case(id, SUBJECT_BANK_KEY_SLOT_PREFIX)
        && is_pair_slot_body(&id[SUBJECT_BANK_KEY_SLOT_PREFIX.len()..])
}

/// Refuse a key-slot name that is neither a valid subject id, nor a bank slot,
/// nor a slot of a bank and subject.
///
/// A bank slot is the prefix, a tag that is not empty, `:`, and a bank id that
/// is not blank. A slot of a bank and subject is what
/// [`subject_bank_key_slot`] builds. Every other name must pass
/// [`validate_subject_id`].
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] when the name is none of them.
pub fn validate_key_slot(slot: &str) -> Result<(), AmError> {
    if slot
        .strip_prefix(SUBJECT_BANK_KEY_SLOT_PREFIX)
        .is_some_and(is_pair_slot_body)
    {
        return Ok(());
    }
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
/// [`BLIND_INDEX_KEY_SUBJECT`], starts with [`BANK_KEY_SLOT_PREFIX`], or has
/// the shape of a slot name of a bank and subject.
pub fn validate_subject_id(subject_id: &str) -> Result<(), AmError> {
    if subject_id.trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "subject_id is required",
        ));
    }
    if subject_id == BLIND_INDEX_KEY_SUBJECT
        || starts_with_ignore_case(subject_id, BANK_KEY_SLOT_PREFIX)
        || is_pair_slot_name(subject_id)
    {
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
/// that starts with [`BANK_KEY_SLOT_PREFIX`] or has the shape of a slot name
/// of a bank and subject: an earlier build could store such ids, and they must
/// stay erasable. A slot carries its key store's random tag, so such an id
/// names no slot; the store refuses an id that names one of its own slots.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] when the id is empty, only whitespace, or
/// is [`BLIND_INDEX_KEY_SUBJECT`].
pub fn validate_erasure_subject_id(subject_id: &str) -> Result<(), AmError> {
    if starts_with_ignore_case(subject_id, BANK_KEY_SLOT_PREFIX) || is_pair_slot_name(subject_id) {
        return Ok(());
    }
    validate_subject_id(subject_id)
}

#[cfg(test)]
#[path = "subject_tests.rs"]
mod subject_tests;
