// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for naming a bank's key slots in one key store,
//! and for keeping an erasure away from those slots.
//!
//! ## Owns
//! - `bank_slot` and `existing_bank_slot`, the slot name with the store's tag
//! - `subject_bank_slot`, the name of a bank's slot for one subject
//! - `subject_key_destroyed`, whether the store marks a key a bank could seal a
//!   subject under as destroyed
//! - `refuse_bank_slot`, the erasure check against this store's bank slots
//!
//! ## Does not own
//! - The slot-name shape and the subject-id rules (`clio_types::subject`)
//! - Where the tag is kept (the key store, see `local_kms_schema`)
//!
//! ## Boundary
//!
//! Changes to how a bank slot is resolved in a store should normally require
//! changes here. Changes to the key store's tables should not.
//!
//! Keep this module focused on bank slot names.
//!
//! A bank slot name holds a tag that is random per key store. An earlier build
//! accepted subject ids that start with the bank-slot prefix, so the tag keeps
//! those ids from naming a bank slot, and their erasure never reaches a bank's
//! key.

use crate::dek::DekProvider;
use clio_types::{
    AmError, ErrorCode, bank_key_slot, names_bank_slot, names_subject_bank_slot,
    subject_bank_key_slot,
};

/// The key slot of `bank_id`'s own key, creating the key store's bank-slot tag
/// when it has none. This is the write-path half.
///
/// # Errors
/// The key store cannot be created, written, or read.
pub fn bank_slot(kms: &dyn DekProvider, bank_id: &str) -> Result<String, AmError> {
    Ok(bank_key_slot(&kms.ensure_bank_slot_tag()?, bank_id))
}

/// The key slot of `bank_id`'s own key, or `None` when the key store has no
/// tag yet, so no value is sealed under any bank slot. Creates nothing.
///
/// # Errors
/// The key store cannot be read.
pub(crate) fn existing_bank_slot(
    kms: &dyn DekProvider,
    bank_id: &str,
) -> Result<Option<String>, AmError> {
    Ok(kms.bank_slot_tag()?.map(|tag| bank_key_slot(&tag, bank_id)))
}

/// The key slot of `bank_id`'s own key for `subject_id`, creating the key
/// store's bank-slot tag when it has none. This is the write-path half.
///
/// # Errors
/// The key store cannot be created, written, or read.
pub fn subject_bank_slot(
    kms: &dyn DekProvider,
    bank_id: &str,
    subject_id: &str,
) -> Result<String, AmError> {
    let tag = kms.ensure_bank_slot_tag()?;
    Ok(subject_bank_key_slot(&tag, bank_id, subject_id))
}

/// Whether the key store marks a key destroyed that `bank_id` could seal
/// `subject_id` under: the shared slot, or the slot of the pair. It answers for
/// a subject no key row names. Creates nothing.
///
/// # Errors
/// The key store cannot be read.
pub(crate) fn subject_key_destroyed(
    kms: &dyn DekProvider,
    bank_id: &str,
    subject_id: &str,
) -> Result<bool, AmError> {
    if subject_id.is_empty() {
        return Ok(false);
    }
    if kms.dek_destroyed(subject_id)? {
        return Ok(true);
    }
    match kms.bank_slot_tag()? {
        Some(tag) => kms.dek_destroyed(&subject_bank_key_slot(&tag, bank_id, subject_id)),
        None => Ok(false),
    }
}

/// Refuse an erasure of `subject_id` when it names one of this key store's
/// slots of a bank, or of a bank and subject, in any letter case.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] for such an id, or a key store that cannot
/// be read.
pub(crate) fn refuse_bank_slot(kms: &dyn DekProvider, subject_id: &str) -> Result<(), AmError> {
    match kms.bank_slot_tag()? {
        Some(tag)
            if names_bank_slot(&tag, subject_id) || names_subject_bank_slot(&tag, subject_id) =>
        {
            Err(AmError::new(
                ErrorCode::InvalidArgument,
                "subject_id names a reserved key slot",
            ))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
#[path = "bank_slot_tests.rs"]
mod bank_slot_tests;
