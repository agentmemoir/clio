// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for telling `clio backup verify` whether the
//! restore guard of this deployment accepts what an archive carries.
//!
//! ## Owns
//! - The three results: the guard passes the archive, refuses it, or could not
//!   compare it here
//! - Both views of that result, with the time limit of its answer
//!
//! ## Does not own
//! - Classifying the members (see `restore_authority`)
//! - The authority rules and their refusals (see `clio-compliance`)
//! - The digest and payload checks (see `clio-backup`'s `verify`)
//!
//! ## Boundary
//!
//! Changes to what `verify` says about a restore should normally require
//! changes here. Changes to what a restore refuses should not.
//!
//! Keep this module focused on the restore guard's answer for one archive.

use crate::restore_authority::{ClassifyRefusal, classify_archive};
use clio_compliance::{
    AuthorityRefusal, JournalHold, JournalState, check_archive_authority,
    existing_tombstone_salt_at, load_journal,
};
use clio_types::ErrorCode;
use serde_json::{Value, json};
use std::path::Path;

/// What the answer depends on, stated with every compared archive.
const DENIALS: &str = "the denials are those the erasure journal holds now; a later erasure can \
                       change this result";

/// The restore guard's answer for one archive.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RestoreGuardCheck {
    /// The guard accepts every member.
    Pass,
    /// The guard refuses the archive for what a member carries.
    Refused(String),
    /// The members were not compared, for the reason given.
    NotChecked(String),
}

impl RestoreGuardCheck {
    /// Whether the archive itself is refused.
    pub(crate) fn is_refused(&self) -> bool {
        matches!(self, Self::Refused(_))
    }

    /// The JSON view.
    pub(crate) fn payload(&self) -> Value {
        let (result, reason) = match self {
            Self::Pass => ("pass", None),
            Self::Refused(reason) => ("refused", Some(reason)),
            Self::NotChecked(reason) => ("not_checked", Some(reason)),
        };
        let denials = (!matches!(self, Self::NotChecked(_))).then_some(DENIALS);
        json!({ "result": result, "reason": reason, "denials": denials })
    }

    /// The text line.
    pub(crate) fn render(&self) -> String {
        match self {
            Self::Pass => format!("  pass restore guard · {DENIALS}"),
            Self::Refused(reason) => format!("  FAIL restore guard · {reason} · {DENIALS}"),
            Self::NotChecked(reason) => format!("  restore guard not checked · {reason}"),
        }
    }
}

impl From<AuthorityRefusal> for RestoreGuardCheck {
    fn from(refusal: AuthorityRefusal) -> Self {
        let reason = refusal.to_string();
        match refusal {
            AuthorityRefusal::UnknownMember
            | AuthorityRefusal::DeniedSubject
            | AuthorityRefusal::UnprovenReference => Self::Refused(reason),
            // The rest compare the two authorities and stop before any member.
            _ => Self::NotChecked(reason),
        }
    }
}

impl From<ClassifyRefusal> for RestoreGuardCheck {
    fn from(refusal: ClassifyRefusal) -> Self {
        let reason = refusal.to_string();
        match refusal.code() {
            // What the archive carries cannot be read or classified.
            ErrorCode::ConfigCorrupt | ErrorCode::ArchiveCorrupt => Self::Refused(reason),
            _ => Self::NotChecked(reason),
        }
    }
}

/// Run the restore's own classification and authority check on `archive`.
///
/// Verify only reads, so a deployment without a journal or a salt is reported
/// and neither is created.
pub(crate) fn check(env: &dyn Fn(&str) -> Option<String>, archive: &Path) -> RestoreGuardCheck {
    compare(env, archive).unwrap_or_else(|stopped| stopped)
}

/// [`check`], with every early stop as the error.
fn compare(
    env: &dyn Fn(&str) -> Option<String>,
    archive: &Path,
) -> Result<RestoreGuardCheck, RestoreGuardCheck> {
    let not_checked = |error: clio_types::AmError| RestoreGuardCheck::NotChecked(error.message);
    let journal_path = JournalHold::resolve_journal_path(None, env).map_err(not_checked)?;
    let state = load_journal(&journal_path);
    match state {
        JournalState::Missing => return Err(AuthorityRefusal::CurrentMissing.into()),
        JournalState::Damaged => return Err(AuthorityRefusal::CurrentDamaged.into()),
        JournalState::Unreadable(kind) => {
            return Err(AuthorityRefusal::JournalUnreadable(kind).into());
        }
        JournalState::Current(_) => {}
    }
    let salt = existing_tombstone_salt_at(&journal_path)
        .map_err(not_checked)?
        .ok_or_else(|| {
            RestoreGuardCheck::NotChecked("the erasure journal has no salt file".to_owned())
        })?;
    let manifest = clio_backup::read_manifest(archive).map_err(not_checked)?;
    let classified = classify_archive(&salt, archive, &manifest)?;
    check_archive_authority(&state, Some(&state), &classified.claim, &classified.members)?;
    Ok(RestoreGuardCheck::Pass)
}

#[cfg(test)]
#[path = "backup_verify_restore_guard_tests.rs"]
mod tests;
