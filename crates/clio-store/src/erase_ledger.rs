// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the row ids of the erasure ledger: the
//! tombstones and the audit row one request leaves in one bank.
//!
//! ## Owns
//! - The id of a tombstone and of an erasure audit row, new and from earlier builds
//!
//! ## Does not own
//! - The inserts, and the match that keeps a repeat from adding rows (each backend)
//! - The one-way hashes in the ids (`erase_hash`)
//!
//! ## Boundary
//!
//! Changes to how a ledger row is named should normally require changes here.
//! Changes to its columns should not.
//!
//! Keep this module focused on ledger row ids.

/// The part of an id that tells banks and requests apart. The length goes first,
/// so no other bank and request give the same text.
fn scope(bank_id: &str, request_id: &str) -> String {
    format!("{}:{bank_id}:{request_id}", bank_id.len())
}

/// The id of the tombstone of one item, or of the subject when `item_hash` is
/// `None`.
pub(crate) fn tombstone_id(
    bank_id: &str,
    request_id: &str,
    subject_hash: &str,
    item_hash: Option<&str>,
) -> String {
    let (kind, hash) = item_hash.map_or(("subject", subject_hash), |hash| ("item", hash));
    format!("ct-{}:{kind}:{hash}", scope(bank_id, request_id))
}

/// The id of the audit row of one erasure.
pub(crate) fn audit_id(bank_id: &str, request_id: &str, subject_hash: &str) -> String {
    format!("ct-audit-{}:{subject_hash}", scope(bank_id, request_id))
}

/// The id an earlier build gave the same audit row, without its bank.
pub(crate) fn old_audit_id(request_id: &str, subject_hash: &str) -> String {
    format!("ct-audit-{request_id}-{subject_hash}")
}

#[cfg(test)]
#[path = "erase_ledger_tests.rs"]
pub(crate) mod erase_ledger_tests;
