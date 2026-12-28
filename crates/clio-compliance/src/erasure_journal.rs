// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the durable erasure journal: the owner-only
//! authority that records a denied subject key before its key material is
//! lost.
//!
//! ## Owns
//! - The journal model: schema version, deployment identity, generation,
//!   subject-salt fingerprint, and denials
//! - The journal-state load and the denial, init, and handoff operations
//!
//! ## Does not own
//! - Where the journal lives (`clio-config::resolve_journal_path`) or minting
//!   deployment identities (`clio-config::new_deployment_id`)
//! - The owner-only file mechanics and atomic write (`erasure_journal_file`)
//! - The archive authority check a restore runs (`archive_authority` owns that)
//! - Archive member scanning or restore orchestration (callers own those)
//!
//! ## Boundary
//!
//! Changes to the journal's shape or its deny-or-accept operations should
//! normally require changes here. Changes to where the journal lives or to how
//! a restore is orchestrated should not.
//!
//! Keep this module focused on the durable erasure authority.
//!
//! # Placement and authority limits
//!
//! The caller chooses the journal path; it must sit outside every path a
//! supported restore replaces and outside the managed export staging and
//! cleanup locations. A denial binds the subject key's deployment-wide
//! identity, the key slot it denies, and the confirmed bank scope; it creates
//! no bank-specific key.
//! The generation guard is a guard, not tamper-proofing: an owner-only file
//! cannot detect a same-owner rollback, so an older copy is refused by
//! generation comparison, and the owner-only mode check is a no-op on
//! non-Unix platforms, where no mode bits exist. The journal records the
//! fingerprint of the deployment tombstone salt it was written under; the
//! archive authority check refuses an archive whose fingerprint is absent or
//! differs from it, and a denial is refused under a salt the journal was not
//! recorded under, because a hash written under another salt would not be
//! comparable with the denials already held.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use clio_types::{AmError, ErrorCode};
use serde::{Deserialize, Serialize};

use crate::erasure_journal_file::{ExpectedBody, ReadBody, read_body, write_body};
use crate::export_custody::export_custody_files::io_error;

/// The journal schema version this build writes.
pub const SCHEMA_VERSION: u32 = 2;

/// The earlier schema version, whose denials name no bank. It loads as
/// [`SCHEMA_VERSION`], so the next write stores the new version.
const BANKLESS_SCHEMA_VERSION: u32 = 1;

/// One denied key slot: the deployment-wide subject key hash, the bank of the
/// slot, and the confirmed bank scope the denial was recorded for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DenialRecord {
    /// The denied subject key's deployment-wide identity.
    pub subject_hash: String,
    /// The bank whose own slot of the subject is denied. `None` denies the
    /// shared slot of the subject, in every bank that uses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank: Option<String>,
    /// The confirmed bank scope, sorted and deduplicated; it never creates a bank key.
    pub banks: Vec<String>,
}

/// The durable erasure authority of one deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErasureJournal {
    /// Journal schema version; a loaded journal always carries [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// The deployment-wide identity this journal belongs to.
    pub deployment_id: String,
    /// Denial generation; it moves by one for every recorded denial.
    pub generation: u64,
    /// The fingerprint of the deployment tombstone salt this journal was written
    /// under, so a restore can refuse an archive whose subject ids were hashed
    /// under a different salt. `None` for a journal written before the field
    /// existed; a reader treats that as unverifiable and fails closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub salt_fingerprint: Option<String>,
    /// The denials in the order they were recorded.
    pub denials: Vec<DenialRecord>,
}

impl DenialRecord {
    /// Whether the denial reaches content of `bank`: it denies the slot of the
    /// bank, or it denies the shared slot and was confirmed for the bank.
    pub(crate) fn covers(&self, bank: Option<&str>) -> bool {
        self.bank.as_deref() == bank
            || (self.bank.is_none() && self.banks.iter().any(|b| Some(b.as_str()) == bank))
    }
}

impl ErasureJournal {
    /// The denials recorded after `generation`. Each one moved the generation
    /// by one.
    pub(crate) fn denials_after(&self, generation: u64) -> &[DenialRecord] {
        let newer = self.generation.saturating_sub(generation);
        let newer = usize::try_from(newer).unwrap_or(usize::MAX);
        &self.denials[self.denials.len().saturating_sub(newer)..]
    }

    /// The first denial recorded for any key slot of `subject_hash`, if any.
    #[must_use]
    pub fn denied(&self, subject_hash: &str) -> Option<&DenialRecord> {
        self.denials
            .iter()
            .find(|record| record.subject_hash == subject_hash)
    }

    /// Whether this journal denies one key slot of `subject_hash`: the slot of
    /// `bank`, or the shared slot when `bank` is `None`.
    #[must_use]
    pub fn denies_slot(&self, subject_hash: &str, bank: Option<&str>) -> bool {
        self.denials
            .iter()
            .any(|record| record.subject_hash == subject_hash && record.bank.as_deref() == bank)
    }

    /// Whether this journal denies `subject_hash` for content of `bank`: the slot
    /// of the bank is denied, or a denial of the shared slot covered the bank, so
    /// a slot the bank got later does not clear it.
    #[must_use]
    pub fn denies_bank(&self, subject_hash: &str, bank: Option<&str>) -> bool {
        self.denials
            .iter()
            .any(|record| record.subject_hash == subject_hash && record.covers(bank))
    }
}

/// The classification of the owner-only journal path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalState {
    /// No file exists at the path.
    Missing,
    /// The path holds something this build will not trust: unparseable,
    /// truncated, unknown schema version, oversized, empty, widened mode,
    /// non-UTF8, or trailing bytes.
    Damaged,
    /// The file system failed before the journal was read.
    Unreadable(ErrorKind),
    /// A journal this build accepts.
    Current(ErasureJournal),
}

/// Load and classify the journal at `path`.
///
/// A failed file-system call classifies as [`JournalState::Unreadable`] and every
/// other failure than "file absent" as [`JournalState::Damaged`]; neither is ever
/// reported as current or missing.
#[must_use]
pub fn load_journal(path: &Path) -> JournalState {
    match read_body(path) {
        ReadBody::Absent => JournalState::Missing,
        ReadBody::Damaged => JournalState::Damaged,
        ReadBody::Unreadable(kind) => JournalState::Unreadable(kind),
        ReadBody::Bytes(bytes) => match parse(&bytes) {
            Some(journal) => JournalState::Current(journal),
            None => JournalState::Damaged,
        },
    }
}

/// Parse a journal body with an explicit schema-version check and no trailing
/// bytes allowed.
///
/// A body of the earlier version loads as the current one. That version has no
/// bank in a denial, so a body of it that names one is refused.
fn parse(bytes: &[u8]) -> Option<ErasureJournal> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let mut journal = ErasureJournal::deserialize(&mut deserializer).ok()?;
    deserializer.end().ok()?;
    match journal.schema_version {
        SCHEMA_VERSION => {}
        BANKLESS_SCHEMA_VERSION if journal.denials.iter().all(|record| record.bank.is_none()) => {
            journal.schema_version = SCHEMA_VERSION;
        }
        _ => return None,
    }
    Some(journal)
}

/// Encode and durably write `journal` to `path`, refusing when `path` no
/// longer holds the `expected` pre-image (see `write_body`).
fn write_journal(
    path: &Path,
    expected: &ExpectedBody<'_>,
    journal: &ErasureJournal,
) -> Result<(), AmError> {
    let bytes = serde_json::to_vec(journal).map_err(|err| {
        AmError::new(
            ErrorCode::Internal,
            format!("cannot encode the journal: {err}"),
        )
    })?;
    write_body(path, expected, &bytes)
}

/// A fresh empty journal for a new empty deployment at `path`.
fn empty_journal(path: &Path) -> Result<ErasureJournal, AmError> {
    Ok(ErasureJournal {
        schema_version: SCHEMA_VERSION,
        deployment_id: clio_config::new_deployment_id(),
        generation: 0,
        salt_fingerprint: Some(crate::salt::tombstone_salt_fingerprint_at(path)?),
        denials: Vec::new(),
    })
}

/// The refusal for a journal this build will not trust at `path`.
fn damaged_journal(path: &Path, action: &str) -> AmError {
    AmError::new(
        ErrorCode::ConfigCorrupt,
        format!("damaged journal at {}; {action}", path.display()),
    )
}

/// The refusal for a journal recorded under a deployment salt other than the
/// one this process resolves.
fn divergent_salt(path: &Path, recorded: bool) -> AmError {
    let recorded = if recorded {
        "its recorded salt fingerprint"
    } else {
        "its absent salt fingerprint, which no salt can be verified against"
    };
    AmError::new(
        ErrorCode::ConfigCorrupt,
        format!(
            "the erasure journal at {} was recorded under a different deployment salt: {recorded} \
             does not match the fingerprint of the salt this deployment resolves, so a subject \
             hashed here would not be comparable with the denials already recorded. Nothing was \
             written. Set CLIO_COMPLIANCE_SALT to the salt this journal was recorded under when \
             that salt holds at least 32 bytes, or accept that the denials it already holds \
             cannot be verified. A journal recorded under a shorter salt cannot be re-signed with \
             it, so that journal stays unverifiable",
            path.display()
        ),
    )
}

/// Refuse when `journal` was not recorded under `live_fingerprint`, the
/// fingerprint of the deployment salt this process resolves at `path`.
///
/// The caller passes the fingerprint it resolved rather than letting this
/// resolve one, so the value compared against is exactly the value the caller
/// hashes and records with. A journal whose recorded fingerprint is absent
/// cannot be verified against any salt, so it is refused the same way.
///
/// # Errors
/// [`ErrorCode::ConfigCorrupt`] naming the salt-fingerprint divergence when the
/// recorded fingerprint is absent or differs.
pub fn check_recorded_salt(
    path: &Path,
    journal: &ErasureJournal,
    live_fingerprint: &str,
) -> Result<(), AmError> {
    if journal.salt_fingerprint.as_deref() == Some(live_fingerprint) {
        return Ok(());
    }
    Err(divergent_salt(path, journal.salt_fingerprint.is_some()))
}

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
    if journal.denies_slot(subject_hash, bank) {
        return Ok(journal.generation);
    }
    let mut record = DenialRecord {
        subject_hash: subject_hash.to_owned(),
        bank: bank.map(str::to_owned),
        banks: banks.to_vec(),
    };
    // The recorded bank scope is sorted and deduplicated.
    record.banks.sort();
    record.banks.dedup();
    journal.denials.push(record);
    journal.generation = journal.generation.checked_add(1).ok_or_else(|| {
        AmError::new(
            ErrorCode::OutOfRange,
            "the erasure journal generation is exhausted",
        )
    })?;
    write_journal(path, &expected, &journal)?;
    Ok(journal.generation)
}

/// Create a new empty deployment journal at `path`.
///
/// Refuses when anything already exists at the path — current or damaged —
/// because a new empty journal is valid only for a new empty deployment, and
/// replacing an existing authority would drop its denials. The write refuses
/// when the path appears after that check, so a racing writer is not
/// clobbered. The returned journal carries the base generation, so it
/// certifies no restore by itself.
///
/// # Errors
/// [`ErrorCode::Forbidden`] when the path is occupied;
/// [`ErrorCode::ConfigCorrupt`] when the deployment salt beside the path cannot
/// be resolved; [`ErrorCode::Internal`] when the write fails or refuses a path
/// that appeared under it.
pub fn initialize_new_empty(path: &Path) -> Result<ErasureJournal, AmError> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            let why = format!("journal already exists at {}", path.display());
            return Err(AmError::new(ErrorCode::Forbidden, why));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(io_error("inspect", path, &err)),
    }
    let journal = empty_journal(path)?;
    write_journal(path, &ExpectedBody::Absent, &journal)?;
    Ok(journal)
}

/// Hand the journal at `source` to `destination` for a new-host restore.
///
/// The source must be current; missing or damaged refuses. A missing
/// destination receives an owner-only copy, which refuses if the destination
/// appeared under it. A destination that is already the same deployment at
/// the same generation is idempotent; anything else at the destination
/// refuses, because another deployment's authority is never overwritten. The
/// destination is re-loaded and its deployment id, generation, and denials
/// are verified before this returns. A trusted operator runs this for a
/// new-host restore; nothing discovers a source.
///
/// # Errors
/// [`ErrorCode::NotFound`] when the source is missing; [`ErrorCode::ConfigCorrupt`]
/// when the source or destination is damaged or the copy fails its reload
/// verification; [`ErrorCode::Forbidden`] when the destination holds another
/// deployment; [`ErrorCode::Internal`] when a read or a write fails, or a write
/// refuses a change under it.
pub fn handoff(source: &Path, destination: &Path) -> Result<ErasureJournal, AmError> {
    let source_journal = match load_journal(source) {
        JournalState::Current(journal) => journal,
        JournalState::Missing => {
            let why = format!("no journal at {} to hand off", source.display());
            return Err(AmError::new(ErrorCode::NotFound, why));
        }
        JournalState::Damaged => return Err(damaged_journal(source, "not handed off")),
        JournalState::Unreadable(kind) => return Err(io_error("read", source, &kind.into())),
    };
    match load_journal(destination) {
        JournalState::Missing => {
            write_journal(destination, &ExpectedBody::Absent, &source_journal)?;
        }
        JournalState::Damaged => return Err(damaged_journal(destination, "refusing")),
        JournalState::Unreadable(kind) => return Err(io_error("read", destination, &kind.into())),
        JournalState::Current(existing) => {
            let conflict = if existing.deployment_id != source_journal.deployment_id {
                Some((ErrorCode::Forbidden, "another deployment's authority"))
            } else if existing.generation != source_journal.generation {
                Some((ErrorCode::Forbidden, "a different generation"))
            } else if existing.denials != source_journal.denials {
                Some((ErrorCode::ConfigCorrupt, "different denials"))
            } else {
                None
            };
            if let Some((code, held)) = conflict {
                let why = format!("the destination {} holds {held}", destination.display());
                return Err(AmError::new(code, why));
            }
        }
    }
    match load_journal(destination) {
        JournalState::Current(loaded) if loaded == source_journal => Ok(loaded),
        JournalState::Unreadable(kind) => Err(io_error("read", destination, &kind.into())),
        _ => Err(AmError::new(
            ErrorCode::ConfigCorrupt,
            format!("handoff at {} incomplete", destination.display()),
        )),
    }
}

/// The archive authority check: what an archive claims, what its members show,
/// and the refuse-or-pass rule. It lives in its own module so this one stays
/// focused on the journal.
#[path = "archive_authority.rs"]
mod archive_authority;

pub use archive_authority::{ArchiveClaim, AuthorityRefusal, MemberFacts, check_archive_authority};

#[cfg(test)]
#[path = "erasure_journal_tests.rs"]
mod erasure_journal_tests;

#[cfg(test)]
#[path = "erasure_journal_slot_tests.rs"]
mod erasure_journal_slot_tests;

#[cfg(all(test, unix))]
#[path = "erasure_journal_unreadable_tests.rs"]
mod erasure_journal_unreadable_tests;
