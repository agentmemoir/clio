// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the one rule a data-subject id must meet
//! before anything is written or erased under it.
//!
//! ## Owns
//! - `validate_subject_id` and the reserved key-slot prefix it refuses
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

/// The prefix the key store keeps for its own key slots, such as the lexical
/// blind-index key. A subject id never starts with it, so creating or erasing
/// a subject can never reach one of those slots.
pub const RESERVED_SUBJECT_PREFIX: &str = "__clio_";

/// Refuse a subject id that no erasure could later address, or that names a
/// reserved key slot.
///
/// The same rule holds on every write and every erasure: an id that is empty
/// or only whitespace, which an erasure request refuses, is refused when data
/// is written under it too, so nothing is stored that cannot be erased.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] when the id is empty, only whitespace, or
/// starts with [`RESERVED_SUBJECT_PREFIX`].
pub fn validate_subject_id(subject_id: &str) -> Result<(), AmError> {
    if subject_id.trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "subject_id is required",
        ));
    }
    if subject_id.starts_with(RESERVED_SUBJECT_PREFIX) {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!(
                "subject_id must not start with the reserved prefix `{RESERVED_SUBJECT_PREFIX}`"
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "subject_tests.rs"]
mod subject_tests;
