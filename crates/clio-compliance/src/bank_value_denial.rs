// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what the erasure journal records about the
//! persona rows and attribute values of a bank, which name no subject.
//!
//! ## Owns
//! - The marker of a bank whose rows an erasure takes, which a restore compares
//! - The markers of what one request does with the rows of its bank when the
//!   subject owns nothing there, which a retry follows
//!
//! ## Does not own
//! - The append to the journal (`erasure_journal_record`)
//! - Which banks an erasure takes the rows of (`clio_store::FoundContent`)
//! - Which archive members hold such rows (the restore caller)
//!
//! ## Boundary
//!
//! Changes to what these markers stand for should normally require changes here.
//! Changes to how the rows are deleted should not.
//!
//! Keep this module focused on the markers.
//!
//! A marker is an ordinary entry of the journal under a reserved name, so its shape
//! and its version stay as they are. It names no bank, so it denies no key slot and
//! refuses no archive on its own.

use crate::erase::EraseArgs;
use crate::erasure_journal::{JournalState, load_journal, record_markers};
use clio_store::{FoundContent, sha256_hex};
use clio_types::AmError;

/// The hash of the marker of `bank`. An erasure records it before it deletes the
/// persona rows and attribute values of the bank.
#[must_use]
pub fn erased_bank_values_hash(salt: &[u8], bank: &str) -> String {
    sha256_hex(salt, &format!("clio:erased-bank-values:{bank}"))
}

/// The hash of the marker for what the request of `args` does with the rows of its
/// bank: it takes them, or it keeps them.
fn request_hash(args: &EraseArgs<'_>, takes: bool) -> String {
    let choice = if takes { "taken" } else { "kept" };
    let names = [args.ctx.bank.as_str(), args.subject_id, args.request_id];
    sha256_hex(args.salt, &format!("clio:bank-values-{choice}:{names:?}"))
}

/// What an earlier run of the request of `args` recorded: `true` takes the rows of
/// the bank of an unknown subject, `false` keeps them, and `None` is no record.
pub(crate) fn recorded_choice(args: &EraseArgs<'_>) -> Option<bool> {
    let JournalState::Current(journal) = load_journal(args.journal_path) else {
        // The denial that follows refuses a journal it cannot read.
        return None;
    };
    [true, false]
        .into_iter()
        .find(|takes| journal.denied(&request_hash(args, *takes)).is_some())
}

/// Record what this run does with the rows of the bank of `args`, unless `earlier`
/// holds the choice already. A retry then does the same, with or without the flag.
///
/// # Errors
/// A journal failure.
pub(crate) fn record_choice(
    args: &EraseArgs<'_>,
    earlier: Option<bool>,
    values_kept: bool,
) -> Result<(), AmError> {
    if earlier.is_some() || !(values_kept || args.allow_unknown_subject) {
        return Ok(());
    }
    record_markers(args.journal_path, vec![request_hash(args, !values_kept)])
}

/// Record the markers of `banks`, whose rows the erasure of `args` takes next. Every
/// run records them anew, so they are newer than an archive taken in between.
///
/// # Errors
/// A journal failure.
pub(crate) fn deny_bank_values(args: &EraseArgs<'_>, banks: &[String]) -> Result<(), AmError> {
    let hash = |bank: &String| erased_bank_values_hash(args.salt, bank);
    record_markers(args.journal_path, banks.iter().map(hash).collect())
}

/// Whether an erasure of the subject of `args` would keep the rows of its bank.
///
/// # Errors
/// A key-store or storage failure.
pub(crate) fn keeps_values(args: &EraseArgs<'_>) -> Result<bool, AmError> {
    let bank = args.ctx.bank.as_str();
    let found: FoundContent = args.store.check_found(bank, args.subject_id, bank, false)?;
    Ok(found.values_kept)
}

#[cfg(test)]
#[path = "bank_value_denial_tests.rs"]
mod bank_value_denial_tests;
