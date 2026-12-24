// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the denial check a store runs before a new
//! subject gets a key, over the erasure journal of this deployment.
//!
//! ## Owns
//! - `deployment_denial_check`, the check over the resolved journal path
//!
//! ## Does not own
//! - The verdict of a journal that holds denials (`journal_denial`)
//! - The journal path rule (`clio-config`) and the journal file
//!   (`erasure_journal`)
//!
//! ## Boundary
//!
//! Changes to which journal a write consults should normally require changes
//! here. Changes to what a write does with the verdict should not.
//!
//! Keep this module focused on the check of a write.

use crate::erasure_journal::{JournalState, load_journal};
use crate::journal_denial::JournalDenialProbe;
use clio_store::{DenialCheck, DenialVerdict, ErasureDenial};
use std::path::PathBuf;
use std::sync::Arc;

/// The check of the journal this deployment uses, read again at each call.
///
/// `document` is the journal a host-supplied document named, when there is one;
/// `None` takes the path the environment behind `get` resolves. The check
/// creates nothing: a deployment that never erased has no journal and gets no
/// salt from a write. A journal without a denial is clear whatever its salt. An
/// environment that names no journal path is clear too, because an erasure
/// cannot run there; the key store still refuses every subject it erased.
#[must_use]
pub fn deployment_denial_check(
    document: Option<PathBuf>,
    get: &dyn Fn(&str) -> Option<String>,
) -> DenialCheck {
    let path = document.or_else(|| clio_config::resolve_journal_path(&get).ok());
    Arc::new(move |subject_id, bank| match &path {
        Some(path) => match load_journal(path) {
            JournalState::Missing => DenialVerdict::Clear,
            JournalState::Current(journal) if journal.denials.is_empty() => DenialVerdict::Clear,
            _ => JournalDenialProbe::new(path.clone()).verdict(subject_id, bank),
        },
        None => DenialVerdict::Clear,
    })
}

#[cfg(test)]
#[path = "denial_check_tests.rs"]
mod denial_check_tests;
