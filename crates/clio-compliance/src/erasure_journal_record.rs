// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the writes that add a denial to the erasure
//! journal.
//!
//! ## Owns
//! - The denial of one key slot, recorded once
//! - A marker, recorded anew by every run
//! - The checks before an append, and the generation it leaves
//!
//! ## Does not own
//! - The journal model and its load (`erasure_journal`)
//! - What a marker stands for (`bank_value_denial`)
//!
//! ## Boundary
//!
//! Changes to how an entry is appended should normally require changes here.
//! Changes to the shape of the journal should not.
//!
//! Keep this module focused on the append.

use super::{
    DenialRecord, ErasureJournal, check_recorded_salt, damaged_journal, empty_journal, parse,
    write_journal,
};
use crate::erasure_journal_file::{ExpectedBody, ReadBody, read_body};
use crate::export_custody::export_custody_files::io_error;
use clio_types::{AmError, ErrorCode};
use std::path::Path;

/// Record a durable denial of one key slot of `subject_hash` before any key
/// loss, returning the generation the journal carries after the call. The slot
/// is the one of `bank`, or the shared slot when `bank` is `None`.
///
/// A missing journal starts a new deployment: a fresh deployment id,
/// generation 0, then this denial, which makes generation 1. A damaged
/// journal refuses; it is never overwritten, because that would drop recorded
/// denials. A current journal that already denies the slot makes no change
/// and returns the current generation, so a recorded scope is never widened. A
/// current journal recorded under a different deployment salt than the one this
/// process resolves refuses and writes nothing: a denial hashed under this salt
/// would not be comparable with the denials the journal already holds.
///
/// # Errors
/// [`ErrorCode::ConfigCorrupt`] when the journal is damaged, was recorded under
/// a different deployment salt (or records no fingerprint to verify), or the
/// deployment salt beside a missing journal cannot be resolved;
/// [`ErrorCode::OutOfRange`] when the generation is exhausted;
/// [`ErrorCode::Internal`] when the journal cannot be read, when the write fails,
/// or when the journal changed under the write, which is refused rather than clobbered. The write is
/// durable before this returns.
pub fn record_denial(
    path: &Path,
    subject_hash: &str,
    bank: Option<&str>,
    banks: &[String],
) -> Result<u64, AmError> {
    let mut record = DenialRecord {
        subject_hash: subject_hash.to_owned(),
        bank: bank.map(str::to_owned),
        banks: banks.to_vec(),
    };
    // The recorded bank scope is sorted and deduplicated.
    record.banks.sort();
    record.banks.dedup();
    append(path, vec![record], |journal| {
        journal.denies_slot(subject_hash, bank)
    })
}

/// Record an entry for each of `hashes`, also when the journal holds it already, so
/// the entry is newer than every archive taken before this call. It names no bank,
/// because it denies no key slot. Nothing is written for no hashes.
///
/// # Errors
/// As [`record_denial`].
pub(crate) fn record_markers(path: &Path, hashes: Vec<String>) -> Result<(), AmError> {
    let marker = |subject_hash| DenialRecord {
        subject_hash,
        bank: None,
        banks: Vec::new(),
    };
    if hashes.is_empty() {
        return Ok(());
    }
    append(path, hashes.into_iter().map(marker).collect(), |_| false).map(drop)
}

/// Add `records` to the journal at `path` in one durable write, unless `recorded`
/// finds them there. Returns the generation the journal carries after the call.
fn append(
    path: &Path,
    records: Vec<DenialRecord>,
    recorded: impl FnOnce(&ErasureJournal) -> bool,
) -> Result<u64, AmError> {
    let loaded = read_body(path);
    let (expected, parsed) = match &loaded {
        ReadBody::Bytes(bytes) => (ExpectedBody::Bytes(bytes), parse(bytes)),
        _ => (ExpectedBody::Absent, None),
    };
    let mut journal = match parsed {
        Some(journal) => {
            let live = crate::salt::tombstone_salt_fingerprint_at(path)?;
            check_recorded_salt(path, &journal, &live)?;
            journal
        }
        None => match loaded {
            ReadBody::Absent => empty_journal(path)?,
            ReadBody::Unreadable(kind) => return Err(io_error("read", path, &kind.into())),
            _ => return Err(damaged_journal(path, "refusing")),
        },
    };
    if recorded(&journal) {
        return Ok(journal.generation);
    }
    for record in records {
        journal.denials.push(record);
        journal.generation = journal.generation.checked_add(1).ok_or_else(|| {
            AmError::new(
                ErrorCode::OutOfRange,
                "the erasure journal generation is exhausted",
            )
        })?;
    }
    write_journal(path, &expected, &journal)?;
    Ok(journal.generation)
}

#[cfg(test)]
#[path = "erasure_journal_record_tests.rs"]
mod erasure_journal_record_tests;
