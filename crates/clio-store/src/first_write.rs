// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the choice of the key slot a bank gets at its
//! first write of a subject.
//!
//! ## Owns
//! - `first_slot`, the choice between the shared slot and a slot of the pair
//! - The refusals that keep a new key away from an erased or denied subject
//!
//! ## Does not own
//! - The key rows and the locks around them (`subject_slot` and its Postgres
//!   twin call this inside their write transaction)
//! - The slot names (`bank_slot`) and the erasure journal (`erasure_denial`)
//!
//! ## Boundary
//!
//! Changes to which slot a new pair of bank and subject starts with should
//! normally require changes here. Changes to a pair that has a key row should
//! not.
//!
//! Keep this module focused on the first write of a pair.
//!
//! A pair keeps its first slot for good, so no bank ever holds one subject
//! under two keys: a bank that already holds content under the shared slot stays
//! there, and only a bank that holds none gets a slot of its own.

use crate::bank_slot::{subject_bank_slot, subject_key_destroyed};
use crate::dek::DekProvider;
use crate::erasure_denial::{DenialCheck, DenialVerdict};
use crate::item_persist::shredded_subject_err;
use clio_types::{AmError, ErrorCode, validate_subject_id};

/// The slot `bank_id` starts with for `subject_id`, for a pair with no key row.
///
/// `shared_row` is the erased marker of the `subject_keys` row, when there is
/// one. `holds_shared` tells whether the bank already holds content of the
/// subject under the shared slot; it runs only when that slot was ever used.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] for an id no subject may have,
/// [`ErrorCode::ErasedSubject`] when the shared key or the key of the pair is
/// destroyed or the journal denies the subject, [`ErrorCode::ConfigCorrupt`]
/// when the journal cannot be read, or storage and key-store failures.
pub(crate) fn first_slot(
    kms: &dyn DekProvider,
    denial: Option<&DenialCheck>,
    bank_id: &str,
    subject_id: &str,
    shared_row: Option<bool>,
    holds_shared: impl FnOnce() -> Result<bool, AmError>,
) -> Result<String, AmError> {
    // The name of a pair's slot would hide an id that no erasure can address.
    validate_subject_id(subject_id)?;
    if shared_row == Some(true) || subject_key_destroyed(kms, bank_id, subject_id)? {
        return Err(shredded_subject_err(subject_id));
    }
    if (shared_row.is_some() || kms.dek_held(subject_id)?) && holds_shared()? {
        return Ok(subject_id.to_owned());
    }
    if let Some(denial) = denial {
        refuse_denied(denial, bank_id, subject_id)?;
    }
    subject_bank_slot(kms, bank_id, subject_id)
}

/// Refuse a subject the journal denies for the shared slot or for the bank. A
/// new key for it would make every later backup of this store unrestorable.
fn refuse_denied(denial: &DenialCheck, bank_id: &str, subject_id: &str) -> Result<(), AmError> {
    for bank in [None, Some(bank_id)] {
        match denial(subject_id, bank) {
            DenialVerdict::Clear => {}
            DenialVerdict::Denied => {
                return Err(AmError::new(
                    ErrorCode::ErasedSubject,
                    format!(
                        "the erasure journal of this deployment records an erasure of subject \
                         `{subject_id}`, so no key is created for it; every store that uses \
                         this journal refuses the subject"
                    ),
                ));
            }
            DenialVerdict::AuthorityUnavailable => {
                return Err(AmError::new(
                    ErrorCode::ConfigCorrupt,
                    "the erasure journal of this deployment cannot be read, so no key is \
                     created for a new subject; restore the journal file and its salt, then \
                     write again",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "first_write_tests.rs"]
mod first_write_tests;
